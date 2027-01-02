//! PR66: runs an `IO` value that `let!`, `do!`, `return!` or `match!` makes and runs at once
//! without making it.
//!
//! `IO.run (f a b)`, where the body of `f` is exactly `IO.thunk` of a closure over parameters of
//! `f`, becomes a direct call of the closure's lifted body with `a` and `b` in place of the
//! captures. No environment is allocated, cloned or dropped, and nothing is called through a
//! descriptor. Where the call ends the lifted body itself (`return! f ...` in `f`), it is then a
//! self tail call like any other, which the emitter turns into a jump to the body's loop (PM09).
//! `f` stays for every other use of its value, and shares the lifted body with the direct calls.
//!
//! The rewrite runs on the checked module, after the ownership and capture checks, and only where
//! no program can see the difference. `IO.run` keeps the captured values until the body has
//! returned, and the body works on copies of those that it consumes. A direct call moves them
//! into the body instead, and a jump drops what the body still owns before the next round runs.
//! Only a reference count, a `Drop` instance or the release of a foreign object shows that, so a
//! call that could change the time of one of these is left as it is.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    CheckedFunction, CheckedModule, FunctionRef, Local, ModuleOrigin, PatternStep, Type,
    TypeContext, TypedExpr, TypedExprKind, TypedMatch,
};
use crate::syntax::{BinaryOp, Visibility};

/// A function whose body is exactly `IO.thunk` of a closure over its own parameters.
pub(super) struct DirectIo {
    /// The lifted body of the closure, which takes the captures and then the unit argument.
    pub(super) lambda: usize,
    pub(super) callee: Type,
    pub(super) arity: usize,
    /// The parameter of the function that each capture reads, in increasing order.
    pub(super) sources: Vec<usize>,
    /// The captures as the lifted body declares them.
    pub(super) captures: Vec<Local>,
}

struct LambdaInfo {
    callee: Type,
    captures: Vec<Local>,
}

struct Plan {
    runs: BTreeSet<usize>,
    thunks: BTreeSet<usize>,
    /// `std::IO.pure` and `std::IO.Return`: `IO.run (IO.pure x)` lowers directly to `x`.
    pures: BTreeSet<usize>,
    /// `std::IO.ReturnFrom`: `IO.run (IO.ReturnFrom a)` lowers directly to `IO.run a`.
    return_froms: BTreeSet<usize>,
    /// `std::IO.Zero`: `IO.run (IO.Zero)` lowers directly to `()`.
    zeros: BTreeSet<usize>,
    /// Record ID of `std::IO<'a>`, used to recognize `IO { work: ... }` record literals.
    io_record: Option<usize>,
    direct: BTreeMap<usize, DirectIo>,
    /// `$lambda` functions eligible as the work closure of a direct `IO.run (IO.thunk work)`.
    thunk_lambdas: BTreeMap<usize, LambdaInfo>,
    /// PS19 (FP-K16): `IO` producer functions with non-drop `let` preludes / `if` / `match` /
    /// `IO.pure` tails mapped to their synthesized direct `$io_direct` sibling
    /// `(id, callee_ty, arity)`.
    direct_wrappers: BTreeMap<usize, (usize, Type, usize)>,
    /// Whether the program has a value whose drop or reference count it can see (`watched`).
    watches: bool,
}

pub(super) fn run_direct_io(module: Cow<'_, CheckedModule>) -> Cow<'_, CheckedModule> {
    let Some(mut plan) = Plan::of(&module) else {
        return module;
    };
    let mut module = module.into_owned();
    let orig_len = module.functions.len();
    let used_producers = {
        let types = module.types();
        let candidates = plan.eligible_producers(&module, &types);
        if candidates.is_empty() {
            Vec::new()
        } else {
            plan.used_producers(&module, &candidates, &types)
        }
    };
    let mut wrapper_ids = Vec::with_capacity(used_producers.len());
    for orig_id in used_producers {
        let orig = module.functions[orig_id].clone();
        let Some(inner_result) = plan.io_inner_type(&orig.signature.result) else {
            continue;
        };
        let direct_id = module.functions.len();
        let mut direct_fn = orig;
        direct_fn.name = format!("{}.$io_direct.{orig_id}", direct_fn.name);
        direct_fn.visibility = Visibility::Private;
        direct_fn.exported = false;
        direct_fn.precompiled = None;
        direct_fn.tzapi_instance_key = None;
        direct_fn.signature.result = inner_result;
        let arity = direct_fn.parameters.len();
        let callee_ty = direct_fn.signature.as_type();
        module.functions.push(direct_fn);
        plan.direct_wrappers
            .insert(orig_id, (direct_id, callee_ty, arity));
        wrapper_ids.push(direct_id);
    }

    let CheckedModule {
        records,
        unions,
        functions,
        must_consume_handles,
        ..
    } = &mut module;
    let types = TypeContext {
        records,
        unions,
        must_consume_handles,
    };
    for (id, function) in functions.iter_mut().enumerate().take(orig_len) {
        let jumps = !plan.watches
            || !plan.ends_in_run(&function.body, &types)
            || drops_unseen(function, &types, &|expression| {
                plan.unmade(expression, &types)
            });
        plan.rewrite(&mut function.body, id, true, jumps, &types);
    }
    for id in wrapper_ids {
        let function = &mut functions[id];
        let result_ty = function.signature.result.clone();
        // `eligible_producers` already verified that every wrapper has no `seen_to_drop` params,
        // result, or non-IO body values when `plan.watches` is set.
        let lowered =
            plan.lower_io_action(&mut function.body, id, true, true, &result_ty, None, &types);
        debug_assert!(
            lowered,
            "direct IO wrapper {} must lower its producer body",
            function.name
        );
    }
    Cow::Owned(module)
}

impl Plan {
    fn of(module: &CheckedModule) -> Option<Self> {
        let runs = io_operation(module, "run");
        if runs.is_empty() {
            return None;
        }
        let thunks = io_operation(module, "thunk");
        let mut pures = io_operation(module, "pure");
        pures.extend(io_operation(module, "Return"));
        let return_froms = io_operation(module, "ReturnFrom");
        let zeros = io_operation(module, "Zero");
        let io_record = runs.iter().find_map(|&id| {
            let param_ty = module.functions.get(id)?.signature.parameters.first()?;
            match param_ty {
                Type::Record(record_id, _) => Some(*record_id),
                _ => None,
            }
        });
        let direct: BTreeMap<_, _> = module
            .functions
            .iter()
            .enumerate()
            .filter_map(|(id, function)| Some((id, direct(function, &thunks, module)?)))
            .collect();
        let thunk_lambdas: BTreeMap<_, _> = module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, body)| {
                body.module == "$lambda"
                    && !body.is_once
                    && !body.owned_captures
                    && body.parameters.len() == body.capture_count + 1
                    && body.parameters[body.capture_count].ty == Type::Unit
            })
            .map(|(id, body)| {
                (
                    id,
                    LambdaInfo {
                        callee: body.signature.as_type(),
                        captures: body.parameters[..body.capture_count].to_vec(),
                    },
                )
            })
            .collect();
        let mut plan = Self {
            runs,
            thunks,
            pures,
            return_froms,
            zeros,
            io_record,
            direct,
            thunk_lambdas,
            direct_wrappers: BTreeMap::new(),
            watches: false,
        };
        let types = module.types();
        plan.watches = watches(module);
        if plan.watches {
            plan.direct.retain(|_, direct| {
                !direct
                    .captures
                    .iter()
                    .any(|capture| seen_to_drop(&capture.ty, &types))
            });
            plan.thunk_lambdas.retain(|_, info| {
                !info
                    .captures
                    .iter()
                    .any(|capture| seen_to_drop(&capture.ty, &types))
            });
        }
        let has_any_run = module
            .functions
            .iter()
            .any(|function| plan.has_any_io_run(&function.body));
        has_any_run.then_some(plan)
    }

    fn io_inner_type(&self, ty: &Type) -> Option<Type> {
        let io_record = self.io_record?;
        match ty {
            Type::Record(id, args) if *id == io_record => args.first().cloned(),
            _ => None,
        }
    }

    fn has_any_io_run(&self, expression: &TypedExpr) -> bool {
        if let Some((run, [_])) = user_call(expression)
            && self.runs.contains(&run)
        {
            return true;
        }
        expression
            .children()
            .into_iter()
            .any(|child| self.has_any_io_run(child))
    }

    /// Fixed-point discovery of `IO` producer functions whose bodies have non-drop `let` preludes,
    /// `if`/`match` branches, `IO.thunk`, `IO.pure`, or calls to other direct producers in all
    /// value tails.
    fn eligible_producers(
        &self,
        module: &CheckedModule,
        types: &TypeContext<'_>,
    ) -> BTreeSet<usize> {
        let mut eligible = BTreeSet::new();
        let mut candidates = Vec::new();
        for (id, func) in module.functions.iter().enumerate() {
            if self.direct.contains_key(&id)
                || (func.origin.module == ModuleOrigin::Std && func.module == "IO")
                || func.module.starts_with('$')
                || func.is_once
                || func.owned_captures
                || func.precompiled.is_some()
                || !func.contracts.is_empty()
                || func.region_sources.is_some()
                || func.region_slots.is_some()
                || !func.callback_contracts.is_empty()
                || self.io_inner_type(&func.signature.result).is_none()
                || crate::ranges::body_has_early_return(&func.body)
            {
                continue;
            }
            if self.watches {
                let Some(inner_result) = self.io_inner_type(&func.signature.result) else {
                    continue;
                };
                if func.parameters.iter().any(|p| seen_to_drop(&p.ty, types))
                    || seen_to_drop(&inner_result, types)
                    || !self.producer_body_drops_unseen(&func.body, &func.signature.result, types)
                {
                    continue;
                }
            }
            eligible.insert(id);
            candidates.push(id);
        }
        loop {
            let mut changed = false;
            for &id in &candidates {
                if !eligible.contains(&id) {
                    continue;
                }
                let func = &module.functions[id];
                let mut has_base = false;
                if !self.is_producer_tail(
                    module,
                    &func.body,
                    &func.signature.result,
                    &eligible,
                    types,
                    &mut has_base,
                ) || !has_base
                {
                    eligible.remove(&id);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        eligible
    }

    /// Checks that an `IO` producer body contains no `seen_to_drop` values outside the `IO<T>`
    /// actions that `$io_direct` unmakes (so `watches == true` programs like those using `Arc` or
    /// `Drop` elsewhere still direct-lower pure-`i64` `IO` producers without altering drop order).
    fn producer_body_drops_unseen(
        &self,
        expr: &TypedExpr,
        io_ty: &Type,
        types: &TypeContext<'_>,
    ) -> bool {
        let expr = made(expr);
        if expr.ty != *io_ty {
            return unseen(expr, types, &|e| self.unmade(e, types));
        }
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                bindings.iter().all(|(l, init)| {
                    !seen_to_drop(&l.ty, types) && unseen(init, types, &|e| self.unmade(e, types))
                }) && self.producer_body_drops_unseen(result, io_ty, types)
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                unseen(condition, types, &|e| self.unmade(e, types))
                    && self.producer_body_drops_unseen(then_branch, io_ty, types)
                    && self.producer_body_drops_unseen(else_branch, io_ty, types)
            }
            TypedExprKind::Match(m) => {
                !seen_to_drop(&m.value.ty, types)
                    && unseen(&m.value, types, &|e| self.unmade(e, types))
                    && m.arms.iter().all(|arm| {
                        arm.alternatives.iter().all(|alt| {
                            alt.bindings
                                .iter()
                                .all(|(b, _)| !seen_to_drop(&b.ty, types))
                        }) && arm
                            .guard
                            .as_ref()
                            .is_none_or(|g| unseen(g, types, &|e| self.unmade(e, types)))
                            && self.producer_body_drops_unseen(&arm.body, io_ty, types)
                    })
            }
            TypedExprKind::Record(fields)
                if self.io_record.is_some()
                    && matches!(&expr.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
                    && fields.len() == 1
                    && fields[0].0 == 0 =>
            {
                unseen(&fields[0].1, types, &|e| self.unmade(e, types))
            }
            TypedExprKind::Function(FunctionRef::User(id)) if self.zeros.contains(id) => true,
            _ => {
                let Some((callee_id, args)) = user_call(expr) else {
                    return false;
                };
                if self.return_froms.contains(&callee_id) && args.len() == 1 {
                    return self.producer_body_drops_unseen(&args[0], io_ty, types);
                }
                args.iter()
                    .all(|a| unseen(a, types, &|e| self.unmade(e, types)))
            }
        }
    }

    fn is_producer_tail(
        &self,
        module: &CheckedModule,
        expr: &TypedExpr,
        io_ty: &Type,
        eligible: &BTreeSet<usize>,
        types: &TypeContext<'_>,
        has_base: &mut bool,
    ) -> bool {
        let expr = made(expr);
        if expr.ty != *io_ty {
            // Diverging branch (`break` / trap / etc.) never constructs an `IO` value.
            return true;
        }
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                bindings.iter().all(|(l, _)| !l.ty.needs_drop(types))
                    && self.is_producer_tail(module, result, io_ty, eligible, types, has_base)
            }
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.is_producer_tail(module, then_branch, io_ty, eligible, types, has_base)
                    && self.is_producer_tail(module, else_branch, io_ty, eligible, types, has_base)
            }
            TypedExprKind::Match(m) => {
                !m.value.ty.needs_drop(types)
                    && m.arms.iter().all(|arm| {
                        arm.alternatives
                            .iter()
                            .all(|alt| alt.bindings.iter().all(|(b, _)| !b.ty.needs_drop(types)))
                            && self.is_producer_tail(
                                module, &arm.body, io_ty, eligible, types, has_base,
                            )
                    })
            }
            TypedExprKind::Record(fields)
                if self.io_record.is_some()
                    && matches!(&expr.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
                    && fields.len() == 1
                    && fields[0].0 == 0 =>
            {
                if self.thunk_work(&fields[0].1).is_some() {
                    *has_base = true;
                    true
                } else {
                    false
                }
            }
            TypedExprKind::Function(FunctionRef::User(id)) if self.zeros.contains(id) => {
                *has_base = true;
                true
            }
            _ => {
                let Some((callee_id, args)) = user_call(expr) else {
                    return false;
                };
                if self.pures.contains(&callee_id) && args.len() == 1 {
                    *has_base = true;
                    return true;
                }
                if self.zeros.contains(&callee_id) && args.is_empty() {
                    *has_base = true;
                    return true;
                }
                if self.return_froms.contains(&callee_id) && args.len() == 1 {
                    return self
                        .is_producer_tail(module, &args[0], io_ty, eligible, types, has_base);
                }
                if self.thunks.contains(&callee_id)
                    && let [work] = args
                    && self.thunk_work(work).is_some()
                {
                    *has_base = true;
                    return true;
                }
                if let Some(direct) = self.direct.get(&callee_id)
                    && args.len() == direct.arity
                    && args
                        .iter()
                        .enumerate()
                        .all(|(i, a)| direct.sources.contains(&i) || is_idle(a, types))
                {
                    *has_base = true;
                    return true;
                }
                if eligible.contains(&callee_id)
                    && args.len() == module.functions[callee_id].parameters.len()
                {
                    *has_base = true;
                    return true;
                }
                false
            }
        }
    }

    fn used_producers(
        &self,
        module: &CheckedModule,
        candidates: &BTreeSet<usize>,
        types: &TypeContext<'_>,
    ) -> Vec<usize> {
        let mut used = BTreeSet::new();
        let mut queue = Vec::new();
        let mut collect_action_calls =
            |action: &TypedExpr, used: &mut BTreeSet<usize>, queue: &mut Vec<usize>| {
                fn walk_action(
                    plan: &Plan,
                    expr: &TypedExpr,
                    candidates: &BTreeSet<usize>,
                    types: &TypeContext<'_>,
                    used: &mut BTreeSet<usize>,
                    queue: &mut Vec<usize>,
                ) {
                    let expr = made(expr);
                    match &expr.kind {
                        TypedExprKind::Block { bindings, result }
                            if bindings.iter().all(|(l, _)| !l.ty.needs_drop(types)) =>
                        {
                            walk_action(plan, result, candidates, types, used, queue);
                        }
                        TypedExprKind::If {
                            then_branch,
                            else_branch,
                            ..
                        } => {
                            walk_action(plan, then_branch, candidates, types, used, queue);
                            walk_action(plan, else_branch, candidates, types, used, queue);
                        }
                        TypedExprKind::Match(m) => {
                            for arm in &m.arms {
                                walk_action(plan, &arm.body, candidates, types, used, queue);
                            }
                        }
                        _ => {
                            if let Some((callee_id, args)) = user_call(expr) {
                                if plan.return_froms.contains(&callee_id) && args.len() == 1 {
                                    walk_action(plan, &args[0], candidates, types, used, queue);
                                } else if candidates.contains(&callee_id) && used.insert(callee_id)
                                {
                                    queue.push(callee_id);
                                }
                            }
                        }
                    }
                }
                walk_action(self, action, candidates, types, used, queue);
            };
        fn walk_expr(
            plan: &Plan,
            expr: &TypedExpr,
            used: &mut BTreeSet<usize>,
            queue: &mut Vec<usize>,
            collect_action_calls: &mut impl FnMut(&TypedExpr, &mut BTreeSet<usize>, &mut Vec<usize>),
        ) {
            if let TypedExprKind::Block { bindings, result } = &expr.kind {
                for i in 0..bindings.len() {
                    let next_is_run_of_i = if i + 1 < bindings.len() {
                        plan.is_run_of_local(&bindings[i + 1].1, bindings[i].0.id)
                    } else {
                        plan.is_run_of_local(result, bindings[i].0.id)
                    };
                    if !bindings[i].0.mutable && next_is_run_of_i {
                        collect_action_calls(&bindings[i].1, used, queue);
                    }
                }
            }
            if let Some((run, [action])) = user_call(expr)
                && plan.runs.contains(&run)
            {
                collect_action_calls(action, used, queue);
            }
            for child in expr.children() {
                walk_expr(plan, child, used, queue, collect_action_calls);
            }
        }
        for func in &module.functions {
            walk_expr(
                self,
                &func.body,
                &mut used,
                &mut queue,
                &mut collect_action_calls,
            );
        }
        while let Some(id) = queue.pop() {
            collect_action_calls(&module.functions[id].body, &mut used, &mut queue);
        }
        used.into_iter().collect()
    }

    fn is_run_of_local(&self, expr: &TypedExpr, local_id: usize) -> bool {
        let Some((run, [action])) = user_call(expr) else {
            return false;
        };
        self.runs.contains(&run)
            && matches!(made(action).kind, TypedExprKind::Local(id) if id == local_id)
    }

    fn thunk_work(&self, work: &TypedExpr) -> Option<(usize, &LambdaInfo)> {
        let (lambda, capture_len) = match &work.kind {
            TypedExprKind::Closure(id, captured) => (*id, captured.len()),
            TypedExprKind::Function(FunctionRef::User(id)) => (*id, 0),
            _ => return None,
        };
        let info = self.thunk_lambdas.get(&lambda)?;
        (info.captures.len() == capture_len).then_some((lambda, info))
    }

    /// Whether `action` (an `IO<T>` expression) can be directly lowered without constructing an
    /// `IO` closure thunk, or pushed into branches/blocks containing at least one direct leaf.
    fn can_direct_action(&self, action: &TypedExpr, types: &TypeContext<'_>) -> bool {
        let action = made(action);
        match &action.kind {
            TypedExprKind::Block { bindings, result } => {
                bindings.iter().all(|(l, _)| !l.ty.needs_drop(types))
                    && self.can_direct_action(result, types)
            }
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                (then_branch.ty == action.ty && self.can_direct_action(then_branch, types))
                    || (else_branch.ty == action.ty && self.can_direct_action(else_branch, types))
            }
            TypedExprKind::Match(m) => {
                let drop_ok = if self.watches {
                    !m.value.ty.needs_drop(types)
                        && m.arms.iter().all(|arm| {
                            arm.alternatives.iter().all(|alt| {
                                alt.bindings.iter().all(|(b, _)| !b.ty.needs_drop(types))
                            })
                        })
                } else {
                    !m.value.ty.has_user_drop(types)
                        && m.arms.iter().all(|arm| {
                            arm.alternatives.iter().all(|alt| {
                                alt.bindings.iter().all(|(b, _)| !b.ty.has_user_drop(types))
                            })
                        })
                };
                drop_ok
                    && m.arms.iter().any(|arm| {
                        arm.body.ty == action.ty && self.can_direct_action(&arm.body, types)
                    })
            }
            TypedExprKind::Record(fields)
                if self.io_record.is_some()
                    && matches!(&action.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
                    && fields.len() == 1
                    && fields[0].0 == 0 =>
            {
                self.thunk_work(&fields[0].1).is_some()
            }
            TypedExprKind::Function(FunctionRef::User(id)) => self.zeros.contains(id),
            _ => {
                let Some((callee_id, args)) = user_call(action) else {
                    return false;
                };
                if (self.pures.contains(&callee_id) && args.len() == 1)
                    || (self.zeros.contains(&callee_id) && args.is_empty())
                {
                    return true;
                }
                if self.return_froms.contains(&callee_id) && args.len() == 1 {
                    return self.can_direct_action(&args[0], types);
                }
                if self.thunks.contains(&callee_id)
                    && let [work] = args
                {
                    return self.thunk_work(work).is_some();
                }
                if let Some((_, _, arity)) = self.direct_wrappers.get(&callee_id) {
                    return args.len() == *arity;
                }
                if let Some(direct) = self.direct.get(&callee_id) {
                    return args.len() == direct.arity
                        && args
                            .iter()
                            .enumerate()
                            .all(|(i, a)| direct.sources.contains(&i) || is_idle(a, types));
                }
                false
            }
        }
    }

    /// The function whose `IO` value `expression` makes and runs, when its body can be called
    /// instead: `IO.run (f a1 ... an)`, where an argument that the closure does not capture can be
    /// left out.
    fn run(&self, expression: &TypedExpr, types: &TypeContext<'_>) -> Option<&DirectIo> {
        let (run, [action]) = user_call(expression)? else {
            return None;
        };
        let (function, arguments) = user_call(made(action))?;
        let direct = self
            .direct
            .get(&function)
            .filter(|_| self.runs.contains(&run))?;
        (arguments.len() == direct.arity
            && arguments.iter().enumerate().all(|(index, argument)| {
                direct.sources.contains(&index) || is_idle(argument, types)
            }))
        .then_some(direct)
    }

    /// Direct `IO.run (IO.thunk work)` or `IO.run (IO { work })` where `work` is an eligible
    /// `$lambda` closure or function.
    fn direct_thunk(&self, expression: &TypedExpr) -> Option<(usize, &LambdaInfo)> {
        let (run, [action]) = user_call(expression)? else {
            return None;
        };
        if !self.runs.contains(&run) {
            return None;
        }
        let inner = made(action);
        if let Some((thunk, [work])) = user_call(inner)
            && self.thunks.contains(&thunk)
        {
            return self.thunk_work(work);
        }
        if let TypedExprKind::Record(fields) = &inner.kind
            && self.io_record.is_some()
            && matches!(&inner.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
            && fields.len() == 1
            && fields[0].0 == 0
        {
            return self.thunk_work(&fields[0].1);
        }
        None
    }

    /// Whether a call that the rewrite makes could be the last thing that a function body does,
    /// where the emitter may jump to it or make it a guaranteed tail call (`FunctionEmitter::tail`).
    fn ends_in_run(&self, expression: &TypedExpr, types: &TypeContext<'_>) -> bool {
        match &expression.kind {
            TypedExprKind::Block { bindings, result } => {
                if self.ends_in_run(result, types) {
                    return true;
                }
                if let Some((last_local, last_init)) = bindings.last()
                    && !last_local.mutable
                    && self.is_run_of_local(result, last_local.id)
                    && self.can_direct_action(last_init, types)
                {
                    return true;
                }
                false
            }
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => self.ends_in_run(then_branch, types) || self.ends_in_run(else_branch, types),
            TypedExprKind::Match(m) => m.arms.iter().any(|arm| self.ends_in_run(&arm.body, types)),
            _ => {
                if let Some((run, [action])) = user_call(expression)
                    && self.runs.contains(&run)
                    && self.can_direct_action(action, types)
                {
                    return true;
                }
                false
            }
        }
    }

    /// The arguments of `f` in `IO.run (f a1 ... an)`, a call that `run` replaces: the `IO` value
    /// that the rewrite does not make is no value of the function that runs it.
    fn unmade<'a>(
        &self,
        expression: &'a TypedExpr,
        types: &TypeContext<'_>,
    ) -> Option<&'a [TypedExpr]> {
        if self.run(expression, types).is_some() {
            let (_, [action]) = user_call(expression)? else {
                return None;
            };
            return Some(user_call(made(action))?.1);
        }
        if self.direct_thunk(expression).is_some() {
            let (_, [action]) = user_call(expression)? else {
                return None;
            };
            let inner = made(action);
            let work = if let Some((_, [work])) = user_call(inner) {
                work
            } else if let TypedExprKind::Record(fields) = &inner.kind {
                &fields[0].1
            } else {
                return None;
            };
            return match &work.kind {
                TypedExprKind::Closure(_, captured) => Some(captured.as_slice()),
                TypedExprKind::Function(FunctionRef::User(_)) => Some(&[]),
                _ => None,
            };
        }
        let (run, [action]) = user_call(expression)? else {
            return None;
        };
        if !self.runs.contains(&run) {
            return None;
        }
        let (callee, args) = user_call(made(action))?;
        if self.pures.contains(&callee)
            || self.zeros.contains(&callee)
            || self.direct_wrappers.contains_key(&callee)
        {
            return Some(args);
        }
        None
    }

    /// Lowers an `IO<T>` expression `action` directly into an expression of type `result_ty`
    /// (`T`), representing `IO.run(action)`. Returns `true` if `action` was rewritten in place;
    /// when `fallback_run` is `Some(callee)`, non-reducible branches inside `If`/`Match` are
    /// wrapped in `IO.run` so sibling branches can still be lowered directly.
    #[allow(clippy::too_many_arguments)]
    fn lower_io_action(
        &self,
        action: &mut TypedExpr,
        function: usize,
        tail: bool,
        jumps: bool,
        result_ty: &Type,
        fallback_run: Option<&TypedExpr>,
        types: &TypeContext<'_>,
    ) -> bool {
        if tail && !jumps {
            return false;
        }
        if !self.can_direct_action(action, types) {
            return false;
        }
        let outer_span = action.span;
        let orig_io_ty = action.ty.clone();
        let taken = std::mem::replace(
            action,
            TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: outer_span,
            },
        );
        let mut unwrapped = unwrap_made_owned(taken);
        match unwrapped.kind {
            TypedExprKind::Block {
                mut bindings,
                mut result,
            } if bindings.iter().all(|(l, _)| !l.ty.needs_drop(types)) => {
                self.fold_block_local_runs(&mut bindings, &mut result, false, jumps, types);
                for (_, value) in &mut bindings {
                    self.rewrite(value, function, false, jumps, types);
                }
                let ok = self.lower_io_action(
                    &mut result,
                    function,
                    tail,
                    jumps,
                    result_ty,
                    fallback_run,
                    types,
                );
                debug_assert!(ok, "Block tail was validated by can_direct_action");
                *action = TypedExpr {
                    kind: TypedExprKind::Block { bindings, result },
                    ty: result_ty.clone(),
                    span: outer_span,
                };
                true
            }
            TypedExprKind::If {
                mut condition,
                mut then_branch,
                mut else_branch,
            } => {
                self.rewrite(&mut condition, function, false, jumps, types);
                self.lower_or_wrap_branch(
                    &mut then_branch,
                    &orig_io_ty,
                    function,
                    tail,
                    jumps,
                    result_ty,
                    fallback_run,
                    types,
                );
                self.lower_or_wrap_branch(
                    &mut else_branch,
                    &orig_io_ty,
                    function,
                    tail,
                    jumps,
                    result_ty,
                    fallback_run,
                    types,
                );
                *action = TypedExpr {
                    kind: TypedExprKind::If {
                        condition,
                        then_branch,
                        else_branch,
                    },
                    ty: result_ty.clone(),
                    span: outer_span,
                };
                true
            }
            TypedExprKind::Match(mut m) => {
                self.rewrite(&mut m.value, function, false, jumps, types);
                for arm in &mut m.arms {
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite(guard, function, false, jumps, types);
                    }
                    self.lower_or_wrap_branch(
                        &mut arm.body,
                        &orig_io_ty,
                        function,
                        tail,
                        jumps,
                        result_ty,
                        fallback_run,
                        types,
                    );
                }
                *action = TypedExpr {
                    kind: TypedExprKind::Match(m),
                    ty: result_ty.clone(),
                    span: outer_span,
                };
                true
            }
            TypedExprKind::Function(FunctionRef::User(id)) if self.zeros.contains(&id) => {
                *action = TypedExpr {
                    kind: TypedExprKind::Unit,
                    ty: result_ty.clone(),
                    span: outer_span,
                };
                true
            }
            TypedExprKind::Record(mut fields)
                if self.io_record.is_some()
                    && matches!(&unwrapped.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
                    && fields.len() == 1
                    && fields[0].0 == 0 =>
            {
                let work = fields.pop().unwrap().1;
                *action = self.build_direct_thunk_call(
                    work,
                    unwrapped.span,
                    outer_span,
                    result_ty,
                    function,
                    tail,
                    jumps,
                    types,
                );
                true
            }
            TypedExprKind::Call(callee, mut args) => {
                let TypedExprKind::Function(FunctionRef::User(callee_id)) = callee.kind else {
                    unreachable!("can_direct_action only matches user calls")
                };
                if self.pures.contains(&callee_id) && args.len() == 1 {
                    let mut val = args.pop().unwrap();
                    self.rewrite(&mut val, function, false, jumps, types);
                    *action = val;
                    return true;
                }
                if self.zeros.contains(&callee_id) && args.is_empty() {
                    *action = TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: result_ty.clone(),
                        span: outer_span,
                    };
                    return true;
                }
                if self.return_froms.contains(&callee_id) && args.len() == 1 {
                    let mut inner = args.pop().unwrap();
                    let ok = self.lower_io_action(
                        &mut inner,
                        function,
                        tail,
                        jumps,
                        result_ty,
                        fallback_run,
                        types,
                    );
                    debug_assert!(ok, "ReturnFrom inner was validated by can_direct_action");
                    *action = inner;
                    return true;
                }
                if self.thunks.contains(&callee_id) && args.len() == 1 {
                    let work = args.pop().unwrap();
                    *action = self.build_direct_thunk_call(
                        work,
                        callee.span,
                        outer_span,
                        result_ty,
                        function,
                        tail,
                        jumps,
                        types,
                    );
                    return true;
                }
                if let Some((direct_id, direct_ty, arity)) = self.direct_wrappers.get(&callee_id)
                    && args.len() == *arity
                {
                    for arg in &mut args {
                        self.rewrite(arg, function, false, jumps, types);
                    }
                    *action = TypedExpr {
                        kind: TypedExprKind::Call(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Function(FunctionRef::User(*direct_id)),
                                ty: direct_ty.clone(),
                                span: callee.span,
                            }),
                            args,
                        ),
                        ty: result_ty.clone(),
                        span: outer_span,
                    };
                    return true;
                }
                if let Some(direct) = self.direct.get(&callee_id) {
                    for arg in &mut args {
                        self.rewrite(arg, function, false, jumps, types);
                    }
                    let jumping = tail && direct.lambda == function;
                    let mut arguments: Vec<_> = args.into_iter().map(Some).collect();
                    let mut passed = Vec::with_capacity(direct.captures.len() + 1);
                    for (&source, capture) in direct.sources.iter().zip(&direct.captures) {
                        let mut argument = arguments[source]
                            .take()
                            .expect("each capture reads another parameter");
                        if jumping
                            && crate::self_tail::forwards_shared_borrow(
                                &capture.ty,
                                &argument,
                                capture,
                                types,
                            )
                        {
                            argument = TypedExpr {
                                kind: TypedExprKind::Local(capture.id),
                                ..argument
                            };
                        }
                        passed.push(argument);
                    }
                    passed.push(TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span: outer_span,
                    });
                    *action = TypedExpr {
                        kind: TypedExprKind::Call(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Function(FunctionRef::User(direct.lambda)),
                                ty: direct.callee.clone(),
                                span: callee.span,
                            }),
                            passed,
                        ),
                        ty: result_ty.clone(),
                        span: outer_span,
                    };
                    return true;
                }
                unreachable!("can_direct_action matched call {callee_id}")
            }
            kind => {
                unwrapped.kind = kind;
                *action = unwrapped;
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_or_wrap_branch(
        &self,
        branch: &mut TypedExpr,
        orig_io_ty: &Type,
        function: usize,
        tail: bool,
        jumps: bool,
        result_ty: &Type,
        fallback_run: Option<&TypedExpr>,
        types: &TypeContext<'_>,
    ) {
        if branch.ty != *orig_io_ty {
            self.rewrite(branch, function, tail, jumps, types);
            return;
        }
        if self.lower_io_action(
            branch,
            function,
            tail,
            jumps,
            result_ty,
            fallback_run,
            types,
        ) {
            return;
        }
        self.rewrite(branch, function, false, jumps, types);
        let run_callee = fallback_run
            .expect("direct IO producer branches must all be directly lowerable")
            .clone();
        let branch_span = branch.span;
        let inner = std::mem::replace(
            branch,
            TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: branch_span,
            },
        );
        *branch = TypedExpr {
            kind: TypedExprKind::Call(Box::new(run_callee), vec![inner]),
            ty: result_ty.clone(),
            span: branch_span,
        };
    }

    #[allow(clippy::too_many_arguments)]
    fn build_direct_thunk_call(
        &self,
        work: TypedExpr,
        callee_span: crate::diagnostic::Span,
        call_span: crate::diagnostic::Span,
        result_ty: &Type,
        function: usize,
        tail: bool,
        jumps: bool,
        types: &TypeContext<'_>,
    ) -> TypedExpr {
        let (lambda, info) = self
            .thunk_work(&work)
            .expect("thunk_work validated before lowering");
        let jumping = tail && lambda == function;
        let mut captured = match work.kind {
            TypedExprKind::Closure(_, captured) => captured,
            TypedExprKind::Function(FunctionRef::User(_)) => Vec::new(),
            _ => unreachable!("thunk_work matched closure or user function"),
        };
        for cap in &mut captured {
            self.rewrite(cap, function, false, jumps, types);
        }
        let mut passed = Vec::with_capacity(captured.len() + 1);
        for (mut argument, capture) in captured.into_iter().zip(&info.captures) {
            if jumping
                && crate::self_tail::forwards_shared_borrow(&capture.ty, &argument, capture, types)
            {
                argument = TypedExpr {
                    kind: TypedExprKind::Local(capture.id),
                    ..argument
                };
            }
            passed.push(argument);
        }
        passed.push(TypedExpr {
            kind: TypedExprKind::Unit,
            ty: Type::Unit,
            span: call_span,
        });
        TypedExpr {
            kind: TypedExprKind::Call(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Function(FunctionRef::User(lambda)),
                    ty: info.callee.clone(),
                    span: callee_span,
                }),
                passed,
            ),
            ty: result_ty.clone(),
            span: call_span,
        }
    }

    /// Whether `init` is a bare capture-free `IO.thunk` / `IO { work }` literal (`let a = IO { ... }`).
    /// Leaving a bare capture-free `let a = IO { ... }; do! a` on `IO.run` already allocates 0
    /// heap bytes (static closure descriptor) and preserves explicit general-path `IO.run` oracles
    /// (`tests/io.mjs`).
    fn is_zero_capture_thunk_literal(&self, init: &TypedExpr) -> bool {
        let inner = made(init);
        let work = if let Some((thunk, [work])) = user_call(inner)
            && self.thunks.contains(&thunk)
        {
            work
        } else if let TypedExprKind::Record(fields) = &inner.kind
            && self.io_record.is_some()
            && matches!(&inner.ty, Type::Record(rid, _) if Some(*rid) == self.io_record)
            && fields.len() == 1
            && fields[0].0 == 0
        {
            &fields[0].1
        } else {
            return false;
        };
        match &work.kind {
            TypedExprKind::Closure(_, captured) => captured.is_empty(),
            TypedExprKind::Function(FunctionRef::User(_)) => true,
            _ => false,
        }
    }

    /// PS19 (FP-K16): fuses a single-use immutable local `IO` binding `let act = rhs` directly
    /// into an immediately following `IO.run act` when `rhs` is directly lowerable, preserving
    /// exact evaluation order and lazy semantics for unexecuted or reused `IO` values.
    fn fold_block_local_runs(
        &self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &mut TypedExpr,
        tail: bool,
        jumps: bool,
        types: &TypeContext<'_>,
    ) {
        let mut i = 0;
        while i + 1 < bindings.len() {
            let id = bindings[i].0.id;
            let can_fold = !bindings[i].0.mutable
                && self.is_run_of_local(&bindings[i + 1].1, id)
                && self.can_direct_action(&bindings[i].1, types)
                && !self.is_zero_capture_thunk_literal(&bindings[i].1)
                && !bindings[i + 2..]
                    .iter()
                    .any(|(_, init)| expr_mentions_local(init, id))
                && !expr_mentions_local(result, id);
            if can_fold {
                let (_, action_init) = bindings.remove(i);
                if let TypedExprKind::Call(_, args) = &mut bindings[i].1.kind {
                    args[0] = action_init;
                }
            } else {
                i += 1;
            }
        }
        if let Some((last_local, last_init)) = bindings.last() {
            let id = last_local.id;
            if !last_local.mutable
                && !(tail && !jumps)
                && self.is_run_of_local(result, id)
                && self.can_direct_action(last_init, types)
                && !self.is_zero_capture_thunk_literal(last_init)
            {
                let (_, action_init) = bindings.pop().unwrap();
                if let TypedExprKind::Call(_, args) = &mut result.kind {
                    args[0] = action_init;
                }
            }
        }
    }

    /// Replaces the calls in `expression`, part of the body of `function`. A call at the end of the
    /// body (`tail`) is replaced only where it may jump (`jumps`).
    fn rewrite(
        &self,
        expression: &mut TypedExpr,
        function: usize,
        tail: bool,
        jumps: bool,
        types: &TypeContext<'_>,
    ) {
        if !(tail && !jumps)
            && let Some((run, [action])) = user_call(expression)
            && self.runs.contains(&run)
            && self.can_direct_action(action, types)
        {
            let result_ty = expression.ty.clone();
            let span = expression.span;
            let TypedExprKind::Call(run_callee, mut args) =
                std::mem::replace(&mut expression.kind, TypedExprKind::Unit)
            else {
                unreachable!("user_call matched a Call")
            };
            let mut action = args.pop().expect("IO.run has one argument");
            let lowered = self.lower_io_action(
                &mut action,
                function,
                tail,
                jumps,
                &result_ty,
                Some(&run_callee),
                types,
            );
            debug_assert!(lowered, "can_direct_action guaranteed lowering");
            *expression = TypedExpr {
                span,
                ty: result_ty,
                ..action
            };
            return;
        }
        match &mut expression.kind {
            TypedExprKind::Block { bindings, result } => {
                self.fold_block_local_runs(bindings, result, tail, jumps, types);
                for (_, value) in bindings {
                    self.rewrite(value, function, false, jumps, types);
                }
                self.rewrite(result, function, tail, jumps, types);
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite(condition, function, false, jumps, types);
                self.rewrite(then_branch, function, tail, jumps, types);
                self.rewrite(else_branch, function, tail, jumps, types);
            }
            TypedExprKind::Match(m) => {
                self.rewrite(&mut m.value, function, false, jumps, types);
                // The steps and bindings of a pattern only take the matched value apart.
                for arm in &mut m.arms {
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite(guard, function, false, jumps, types);
                    }
                    self.rewrite(&mut arm.body, function, tail, jumps, types);
                }
            }
            _ => {
                let _ = expression.try_for_each_child_mut(&mut |child| {
                    self.rewrite(child, function, false, jumps, types);
                    Ok(())
                });
            }
        }
    }
}

fn expr_mentions_local(expr: &TypedExpr, target: usize) -> bool {
    matches!(expr.kind, TypedExprKind::Local(id) if id == target)
        || expr
            .children()
            .into_iter()
            .any(|child| expr_mentions_local(child, target))
}

/// Whether the program cannot see when anything that `function` owns is dropped, so that a call
/// which becomes a jump may drop it before the callee runs instead of after the callee has
/// returned. `unmade` gives the arguments of a call whose own value the function never makes.
pub(super) fn drops_unseen<'a>(
    function: &'a CheckedFunction,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
) -> bool {
    drops_unseen_with_plan(function, types, unmade, None)
}

/// PS30: parameter local IDs forwarded unchanged as `ParamPass::FunctionCarrier` across every
/// jumping self-call in `plan` without cloning or shifting drop timing. For owned carriers, the
/// parameter must not be read by any sibling argument evaluated after its own argument position
/// (nor in `wrapped.after`), because recursive execution clones a still-live owned argument while
/// a jumping loop skips evaluating it.
fn forwarded_carriers(
    function: &CheckedFunction,
    plan: &crate::self_tail::Plan,
) -> BTreeSet<usize> {
    let mut owned_candidates = BTreeSet::new();
    let mut carriers = BTreeSet::new();
    for (index, parameter) in function.parameters.iter().enumerate() {
        if !parameter.mutable && plan.forwards_carrier_on_all_jumps(index) {
            carriers.insert(parameter.id);
            if !matches!(parameter.ty, Type::Reference(_, false)) {
                owned_candidates.insert(index);
            }
        }
    }
    if owned_candidates.is_empty() {
        return carriers;
    }
    let mut stack = vec![&function.body];
    while let Some(expression) = stack.pop() {
        if let Some(wrapped) = plan.wrapped(expression) {
            owned_candidates.retain(|&index| {
                let id = function.parameters[index].id;
                let keep = !wrapped.after.iter().any(|op| expr_mentions_local(op, id));
                if !keep {
                    carriers.remove(&id);
                }
                keep
            });
        }
        if plan.is_jump(expression)
            && let Some((args, is_pipe)) = crate::self_tail::call_arguments(expression)
            && args.len() == function.parameters.len()
        {
            let n = args.len();
            let eval_order: Vec<usize> = if is_pipe && n > 1 {
                std::iter::once(n - 1).chain(0..n - 1).collect()
            } else {
                (0..n).collect()
            };
            for (step, &index) in eval_order.iter().enumerate() {
                if owned_candidates.contains(&index) {
                    let id = function.parameters[index].id;
                    let used_later = eval_order[step + 1..]
                        .iter()
                        .any(|&later| expr_mentions_local(args[later], id));
                    if used_later {
                        owned_candidates.remove(&index);
                        carriers.remove(&id);
                    }
                }
            }
        }
        if owned_candidates.is_empty() {
            break;
        }
        stack.extend(expression.children());
    }
    carriers
}

fn drops_unseen_with_plan<'a>(
    function: &'a CheckedFunction,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
    plan: Option<&crate::self_tail::Plan>,
) -> bool {
    let carriers = plan
        .map(|plan| forwarded_carriers(function, plan))
        .unwrap_or_default();
    !function
        .parameters
        .iter()
        .any(|parameter| !carriers.contains(&parameter.id) && seen_to_drop(&parameter.ty, types))
        && unseen_expr(
            &function.body,
            Some(function),
            types,
            unmade,
            plan,
            &carriers,
        )
}

/// PS02: whether the body of `function` lets the self calls whose result one operation takes
/// (`self_tail::plan_wrapped`) become jumps:
/// - a `return` would leave past what the rounds have set aside;
/// - a wrapped self call is no tail call: the function drops what it owns after the call has
///   returned, and a jump drops it before the next round runs. Where the program can see that
///   ([`drops_unseen`]; it cannot with `consuming_calls`, which is `!watches`), a `Drop` instance
///   would run and a reference count would fall at another time.
pub(super) fn may_jump_wrapped(
    function: &CheckedFunction,
    types: &TypeContext<'_>,
    consuming_calls: bool,
) -> bool {
    !crate::ranges::body_has_early_return(&function.body)
        && (consuming_calls || drops_unseen(function, types, &|_| None))
}

/// PS02 + PS30: [`may_jump_wrapped`] refined with the function's wrapped self-tail `plan`,
/// exempting immutable `ParamPass::FunctionCarrier` parameters that are only called in place and
/// forwarded unchanged to every jumping self-call.
pub(crate) fn may_jump_wrapped_plan(
    function: &CheckedFunction,
    types: &TypeContext<'_>,
    consuming_calls: bool,
    plan: &crate::self_tail::Plan,
) -> bool {
    !crate::ranges::body_has_early_return(&function.body)
        && (consuming_calls || drops_unseen_with_plan(function, types, &|_| None, Some(plan)))
}

fn is_carrier_callee(expression: &TypedExpr, carriers: &BTreeSet<usize>) -> bool {
    match &expression.kind {
        TypedExprKind::Local(id) => carriers.contains(id),
        TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner) => {
            matches!(inner.kind, TypedExprKind::Local(id) if carriers.contains(&id))
        }
        _ => false,
    }
}

fn unseen<'a>(
    expression: &'a TypedExpr,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
) -> bool {
    let empty = BTreeSet::new();
    unseen_expr(expression, None, types, unmade, None, &empty)
}

fn unseen_expr<'a>(
    expression: &'a TypedExpr,
    function: Option<&'a CheckedFunction>,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
    plan: Option<&crate::self_tail::Plan>,
    carriers: &BTreeSet<usize>,
) -> bool {
    let seen = |ty: &Type| seen_to_drop(ty, types);
    // What the call gives is a value of the function, also where the function does not name it
    // again.
    if let Some(arguments) = unmade(expression) {
        return !seen(&expression.ty)
            && arguments
                .iter()
                .all(|argument| unseen_expr(argument, function, types, unmade, plan, carriers));
    }
    if !carriers.is_empty() {
        // PS30: forwarded `FunctionCarrier` arguments of a jumping self-call are skipped at the
        // jump (neither cloned nor dropped), so they do not shift observable drop timing.
        if let (Some(function), Some(call)) = (function, plan.and_then(|p| p.call(expression)))
            && call.is_jump()
            && let Some((args, _)) = crate::self_tail::call_arguments(expression)
            && args.len() == function.parameters.len()
        {
            return !seen(&expression.ty)
                && args.into_iter().enumerate().all(|(index, argument)| {
                    (call.pass(index) == crate::self_tail::ParamPass::FunctionCarrier
                        && carriers.contains(&function.parameters[index].id))
                        || unseen_expr(argument, Some(function), types, unmade, plan, carriers)
                });
        }
        // PS30: calling a forwarded carrier directly (`f v`, `f a b`, `v |> f`, `v |> f a`)
        // borrows the carrier and consumes any intermediate partial closure within the call
        // expression itself, provided the call result is not `seen_to_drop`.
        match &expression.kind {
            TypedExprKind::Call(callee, arguments) if is_carrier_callee(callee, carriers) => {
                return !seen(&expression.ty)
                    && arguments.iter().all(|argument| {
                        unseen_expr(argument, function, types, unmade, plan, carriers)
                    });
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                if is_carrier_callee(rhs, carriers) {
                    return !seen(&expression.ty)
                        && unseen_expr(lhs, function, types, unmade, plan, carriers);
                }
                if let TypedExprKind::Call(inner, partial) = &rhs.kind
                    && is_carrier_callee(inner, carriers)
                {
                    return !seen(&expression.ty)
                        && unseen_expr(lhs, function, types, unmade, plan, carriers)
                        && partial.iter().all(|argument| {
                            unseen_expr(argument, function, types, unmade, plan, carriers)
                        });
                }
            }
            _ => {}
        }
    }
    let own = match &expression.kind {
        // A function has no environment, and what a closure captures is a child.
        TypedExprKind::Function(_) | TypedExprKind::Closure(..) => false,
        TypedExprKind::ForEach(each) => {
            seen(&each.local.ty) || seen(&each.owner.ty) || seen(&expression.ty)
        }
        _ => seen(&expression.ty),
    };
    !own && expression
        .children()
        .into_iter()
        .all(|child| unseen_expr(child, function, types, unmade, plan, carriers))
}

/// Whether `function` is an instance of `std::IO.run`.
pub(super) fn is_io_run(function: &CheckedFunction) -> bool {
    is_io_operation(function, "run")
}

/// Whether `function` is an instance of `std::IO.thunk`.
pub(super) fn is_io_thunk(function: &CheckedFunction) -> bool {
    is_io_operation(function, "thunk")
}

fn is_io_operation(function: &CheckedFunction, name: &str) -> bool {
    function.origin.module == ModuleOrigin::Std
        && function.module == "IO"
        && function.name.split(".$mono.").next() == Some(name)
}

/// The instances of `name` in the standard library's `IO`, whatever the program calls `IO`.
fn io_operation(module: &CheckedModule, name: &str) -> BTreeSet<usize> {
    module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, function)| is_io_operation(function, name))
        .map(|(id, _)| id)
        .collect()
}

fn user_call(expression: &TypedExpr) -> Option<(usize, &[TypedExpr])> {
    match &expression.kind {
        TypedExprKind::Call(callee, arguments) => match callee.kind {
            TypedExprKind::Function(FunctionRef::User(id)) => Some((id, arguments)),
            _ => None,
        },
        _ => None,
    }
}

/// What a function body makes: the body without the blocks that bind nothing and the match of `()`
/// that `\() -> ...` turns into.
pub(super) fn made(body: &TypedExpr) -> &TypedExpr {
    match &body.kind {
        TypedExprKind::Block { bindings, result } if bindings.is_empty() => made(result),
        TypedExprKind::Match(m) if is_unit_match(m) => made(&m.arms[0].body),
        _ => body,
    }
}

fn is_unit_match(m: &TypedMatch) -> bool {
    let [arm] = m.arms.as_slice() else {
        return false;
    };
    let [alternative] = arm.alternatives.as_slice() else {
        return false;
    };
    matches!(m.value.kind, TypedExprKind::Local(_) | TypedExprKind::Unit)
        && m.value.ty == Type::Unit
        && arm.guard.is_none()
        && alternative.bindings.is_empty()
        && alternative.steps.iter().all(|step| {
            matches!(step, PatternStep::Test(TypedExpr { kind: TypedExprKind::Binary(BinaryOp::Equal, left, right), .. })
                if matches!(left.kind, TypedExprKind::Local(_)) && matches!(right.kind, TypedExprKind::Unit))
        })
}

/// Analyzes `function` as a direct `IO` producer whose body is `IO.thunk` of a `$lambda` closure
/// over its own parameters (PS06 FP-C23: shared by `llvm_io_direct`, `llvm_simplify`, and
/// `emitter_expr`).
pub(super) fn direct_io_function(
    function: &CheckedFunction,
    module: &CheckedModule,
) -> Option<DirectIo> {
    let (thunk, [work]) = user_call(made(&function.body))? else {
        return None;
    };
    if !is_io_thunk(&module.functions[thunk]) {
        return None;
    }
    direct_from_work(function, work, module)
}

fn direct(
    function: &CheckedFunction,
    thunks: &BTreeSet<usize>,
    module: &CheckedModule,
) -> Option<DirectIo> {
    let (thunk, [work]) = user_call(made(&function.body))? else {
        return None;
    };
    if !thunks.contains(&thunk) {
        return None;
    }
    direct_from_work(function, work, module)
}

fn direct_from_work(
    function: &CheckedFunction,
    work: &TypedExpr,
    module: &CheckedModule,
) -> Option<DirectIo> {
    let (lambda, captured) = match &work.kind {
        TypedExprKind::Closure(id, captured) => (*id, captured.as_slice()),
        TypedExprKind::Function(FunctionRef::User(id)) => (*id, &[][..]),
        _ => return None,
    };
    let body = &module.functions[lambda];
    if body.module != "$lambda"
        || body.is_once
        || body.owned_captures
        || body.capture_count != captured.len()
        || body.parameters.len() != captured.len() + 1
        || body.parameters[captured.len()].ty != Type::Unit
    {
        return None;
    }
    let mut sources = Vec::with_capacity(captured.len());
    for (value, capture) in captured.iter().zip(&body.parameters) {
        let TypedExprKind::Local(id) = value.kind else {
            return None;
        };
        let source = function
            .parameters
            .iter()
            .position(|parameter| parameter.id == id)?;
        // The arguments are evaluated in the order of the captures, which has to be their own.
        if sources.last().is_some_and(|&last| source <= last)
            || function.parameters[source].ty != capture.ty
        {
            return None;
        }
        sources.push(source);
    }
    Some(DirectIo {
        lambda,
        callee: body.signature.as_type(),
        arity: function.parameters.len(),
        sources,
        captures: body.parameters[..captured.len()].to_vec(),
    })
}

fn unwrap_made_owned(mut body: TypedExpr) -> TypedExpr {
    loop {
        body = match body.kind {
            TypedExprKind::Block { bindings, result } if bindings.is_empty() => *result,
            TypedExprKind::Match(m) if is_unit_match(&m) => {
                m.arms.into_iter().next().expect("unit match arm").body
            }
            kind => {
                return TypedExpr {
                    kind,
                    ty: body.ty,
                    span: body.span,
                };
            }
        };
    }
}

/// Whether leaving out the evaluation of `argument` changes nothing: it has no effect, and dropping
/// its value does nothing.
pub(super) fn is_idle(argument: &TypedExpr, types: &TypeContext<'_>) -> bool {
    matches!(
        argument.kind,
        TypedExprKind::Unit
            | TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Local(_)
            | TypedExprKind::Static(_)
    ) && !argument.ty.needs_drop(types)
}

/// Whether the program can see when a value of type `ty` is dropped, or that it is held: a
/// reference count, a user `Drop` instance, or the release of a foreign object.
fn watched(ty: &Type, types: &TypeContext<'_>) -> bool {
    matches!(ty, Type::Shared(..))
        || ty.has_user_drop(types)
        || ty.is_objc_object()
        || ty.is_com_interface()
        || ty.objc_weak_target(types).is_some()
        || ty.is_objc_block(types)
}

/// `watched` for a value of type `ty` and what it owns, in a program that has such a value
/// somewhere: the environment of a function value may hold one.
pub(super) fn seen_to_drop(ty: &Type, types: &TypeContext<'_>) -> bool {
    ty.stores_some(types, |part| {
        watched(part, types) || part.runs_on_drop(types)
    })
}

/// Whether some value of the program is `watched`. Where none is, only the counters of the heap tell
/// when a value is dropped and whether a body works on a copy of it: a call may then consume a
/// function value too (PR65).
pub(crate) fn watches(module: &CheckedModule) -> bool {
    watches_matching(module, |_| true)
}

/// `watches` restricted to the functions accepted by `include`. Used by the knowledge graph on the
/// unpruned checked module so unreachable standard-library declarations do not mark a user program
/// as drop-observing (GE25).
pub(crate) fn watches_matching(
    module: &CheckedModule,
    mut include: impl FnMut(usize) -> bool,
) -> bool {
    fn walk<'a>(
        expression: &'a TypedExpr,
        types: &TypeContext<'_>,
        known: &mut BTreeSet<&'a Type>,
    ) -> bool {
        let stores = |ty: &'a Type, known: &mut BTreeSet<&'a Type>| {
            known.insert(ty) && ty.stores_some(types, |part| watched(part, types))
        };
        stores(&expression.ty, known)
            || matches!(&expression.kind, TypedExprKind::ForEach(each)
                if stores(&each.local.ty, known) || stores(&each.owner.ty, known))
            || expression
                .children()
                .into_iter()
                .any(|child| walk(child, types, known))
    }
    let types = module.types();
    let mut known = BTreeSet::new();
    !module.user_drops.is_empty()
        || module.functions.iter().enumerate().any(|(id, function)| {
            include(id)
                && (function.parameters.iter().any(|parameter| {
                    known.insert(&parameter.ty)
                        && parameter
                            .ty
                            .stores_some(&types, |part| watched(part, &types))
                }) || walk(&function.body, &types, &mut known))
        })
}
