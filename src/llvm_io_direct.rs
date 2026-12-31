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
use crate::syntax::BinaryOp;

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
    direct: BTreeMap<usize, DirectIo>,
    /// `$lambda` functions eligible as the work closure of a direct `IO.run (IO.thunk work)`.
    thunk_lambdas: BTreeMap<usize, LambdaInfo>,
    /// Whether the program has a value whose drop or reference count it can see (`watched`).
    watches: bool,
}

pub(super) fn run_direct_io(module: Cow<'_, CheckedModule>) -> Cow<'_, CheckedModule> {
    let Some(plan) = Plan::of(&module) else {
        return module;
    };
    let mut module = module.into_owned();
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
    for (id, function) in functions.iter_mut().enumerate() {
        let jumps = !plan.watches
            || !plan.ends_in_run(&function.body, &types)
            || drops_unseen(function, &types, &|expression| {
                plan.unmade(expression, &types)
            });
        plan.rewrite(&mut function.body, id, true, jumps, &types);
    }
    Cow::Owned(module)
}

impl Plan {
    fn of(module: &CheckedModule) -> Option<Self> {
        let runs = io_operation(module, "run");
        let thunks = io_operation(module, "thunk");
        if runs.is_empty() || thunks.is_empty() {
            return None;
        }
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
            direct,
            thunk_lambdas,
            watches: false,
        };
        let types = module.types();
        if !module
            .functions
            .iter()
            .any(|function| plan.contains_run(&function.body, &types))
        {
            return None;
        }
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
        let has_any = !plan.direct.is_empty()
            || module
                .functions
                .iter()
                .any(|function| plan.contains_run(&function.body, &types));
        has_any.then_some(plan)
    }

    /// The function whose `IO` value `expression` makes and runs, when its body can be called
    /// instead: `IO.run (f a1 ... an)`, where an argument that the closure does not capture can be
    /// left out.
    fn run(&self, expression: &TypedExpr, types: &TypeContext<'_>) -> Option<&DirectIo> {
        let (run, [action]) = user_call(expression)? else {
            return None;
        };
        let (function, arguments) = user_call(action)?;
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

    /// Direct `IO.run (IO.thunk work)` where `work` is an eligible `$lambda` closure or function.
    fn direct_thunk(&self, expression: &TypedExpr) -> Option<(usize, &LambdaInfo)> {
        let (run, [action]) = user_call(expression)? else {
            return None;
        };
        if !self.runs.contains(&run) {
            return None;
        }
        let (thunk, [work]) = user_call(made(action))? else {
            return None;
        };
        if !self.thunks.contains(&thunk) {
            return None;
        }
        let (lambda, capture_len) = match &work.kind {
            TypedExprKind::Closure(id, captured) => (*id, captured.len()),
            TypedExprKind::Function(FunctionRef::User(id)) => (*id, 0),
            _ => return None,
        };
        let info = self.thunk_lambdas.get(&lambda)?;
        (info.captures.len() == capture_len).then_some((lambda, info))
    }

    fn contains_run(&self, expression: &TypedExpr, types: &TypeContext<'_>) -> bool {
        self.run(expression, types).is_some()
            || self.direct_thunk(expression).is_some()
            || expression
                .children()
                .into_iter()
                .any(|child| self.contains_run(child, types))
    }

    /// Whether a call that the rewrite makes could be the last thing that a function body does,
    /// where the emitter may jump to it or make it a guaranteed tail call (`FunctionEmitter::tail`).
    fn ends_in_run(&self, expression: &TypedExpr, types: &TypeContext<'_>) -> bool {
        match &expression.kind {
            TypedExprKind::Block { result, .. } => self.ends_in_run(result, types),
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => self.ends_in_run(then_branch, types) || self.ends_in_run(else_branch, types),
            TypedExprKind::Match(m) => m.arms.iter().any(|arm| self.ends_in_run(&arm.body, types)),
            _ => self.run(expression, types).is_some() || self.direct_thunk(expression).is_some(),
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
            return Some(user_call(action)?.1);
        }
        self.direct_thunk(expression)?;
        let (_, [action]) = user_call(expression)? else {
            return None;
        };
        let (_, [work]) = user_call(made(action))? else {
            return None;
        };
        match &work.kind {
            TypedExprKind::Closure(_, captured) => Some(captured.as_slice()),
            TypedExprKind::Function(FunctionRef::User(_)) => Some(&[]),
            _ => None,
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
        match &mut expression.kind {
            TypedExprKind::Block { bindings, result } => {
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
        if tail && !jumps {
            return;
        }
        if let Some((lambda, info)) = self.direct_thunk(expression) {
            let jumping = tail && lambda == function;
            let TypedExprKind::Call(_, action) =
                std::mem::replace(&mut expression.kind, TypedExprKind::Unit)
            else {
                unreachable!("`direct_thunk` matched a call")
            };
            let action = action.into_iter().next().expect("IO.run has one argument");
            let action = unwrap_made_owned(action);
            let TypedExprKind::Call(callee, thunk_args) = action.kind else {
                unreachable!("`direct_thunk` matched IO.thunk call")
            };
            let work = thunk_args
                .into_iter()
                .next()
                .expect("IO.thunk has one argument");
            let captured = match work.kind {
                TypedExprKind::Closure(_, captured) => captured,
                TypedExprKind::Function(FunctionRef::User(_)) => Vec::new(),
                _ => unreachable!("`direct_thunk` matched closure or user function"),
            };
            let mut passed = Vec::with_capacity(captured.len() + 1);
            for (mut argument, capture) in captured.into_iter().zip(&info.captures) {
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
                span: expression.span,
            });
            expression.kind = TypedExprKind::Call(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Function(FunctionRef::User(lambda)),
                    ty: info.callee.clone(),
                    span: callee.span,
                }),
                passed,
            );
            return;
        }
        let Some(direct) = self.run(expression, types) else {
            return;
        };
        let jumping = tail && direct.lambda == function;
        let TypedExprKind::Call(_, action) =
            std::mem::replace(&mut expression.kind, TypedExprKind::Unit)
        else {
            unreachable!("`run` matched a call")
        };
        let Some(TypedExpr {
            kind: TypedExprKind::Call(callee, arguments),
            ..
        }) = action.into_iter().next()
        else {
            unreachable!("`run` matched the call of a function")
        };
        let mut arguments: Vec<_> = arguments.into_iter().map(Some).collect();
        let mut passed = Vec::with_capacity(direct.captures.len() + 1);
        for (&source, capture) in direct.sources.iter().zip(&direct.captures) {
            let mut argument = arguments[source]
                .take()
                .expect("each capture reads another parameter");
            // `ref p` of the body's own `ref` capture `p` is `p`, which the jump keeps (`self_tail`).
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
            span: expression.span,
        });
        expression.kind = TypedExprKind::Call(
            Box::new(TypedExpr {
                kind: TypedExprKind::Function(FunctionRef::User(direct.lambda)),
                ty: direct.callee.clone(),
                span: callee.span,
            }),
            passed,
        );
    }
}

/// Whether the program cannot see when anything that `function` owns is dropped, so that a call
/// which becomes a jump may drop it before the callee runs instead of after the callee has
/// returned. `unmade` gives the arguments of a call whose own value the function never makes.
pub(super) fn drops_unseen<'a>(
    function: &'a CheckedFunction,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
) -> bool {
    !function
        .parameters
        .iter()
        .any(|parameter| seen_to_drop(&parameter.ty, types))
        && unseen(&function.body, types, unmade)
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

fn unseen<'a>(
    expression: &'a TypedExpr,
    types: &TypeContext<'_>,
    unmade: &dyn Fn(&'a TypedExpr) -> Option<&'a [TypedExpr]>,
) -> bool {
    let seen = |ty: &Type| seen_to_drop(ty, types);
    // What the call gives is a value of the function, also where the function does not name it
    // again.
    if let Some(arguments) = unmade(expression) {
        return !seen(&expression.ty)
            && arguments
                .iter()
                .all(|argument| unseen(argument, types, unmade));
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
        .all(|child| unseen(child, types, unmade))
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
pub(super) fn watches(module: &CheckedModule) -> bool {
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
        || module.functions.iter().any(|function| {
            function.parameters.iter().any(|parameter| {
                known.insert(&parameter.ty)
                    && parameter
                        .ty
                        .stores_some(&types, |part| watched(part, &types))
            }) || walk(&function.body, &types, &mut known)
        })
}
