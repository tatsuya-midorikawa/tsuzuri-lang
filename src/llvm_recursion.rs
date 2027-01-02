//! PS21 pre-codegen recursion optimizations on the typed module:
//! 1. **FP-E07 (mutual-tail SCC state-machine fusion)**: merges eligible mutually tail-recursive
//!    functions (those carrying invariant shared borrows such as `ref [i64]`, or any eligible
//!    scalar SCC on targets without `musttail` like default Wasm32) into one self-tail worker
//!    dispatched by a `state: i32` `match`, so `self_tail` lowers the whole SCC into a single
//!    constant-stack `%loop`.
//! 2. **FP-E13 (pure linear 2-step integer recurrence DP loop)**: lowers canonical pure
//!    `i64 -> i64` 2-step additive recurrences (`fib`-shaped) into an $O(n)$ constant-stack
//!    `while` loop while preserving exact wrapping arithmetic and negative-input semantics.
//! 3. **FP-E02 / FP-E09 (1-level multi-branch self-call unrolling)**: unrolls 1 level of
//!    remaining non-jump self-calls in small multi-branch recursive functions (`tree_sum`,
//!    `tree_height`, divide-and-conquer `dc`) to skip leaf/base-case calls without inflating
//!    single-branch recursion frames.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::check::{
    CheckedFunction, CheckedModule, FunctionRef, Local, ModuleOrigin, PatternAlternative,
    PatternStep, Type, TypeContext, TypedExpr, TypedExprKind, TypedMatch, TypedMatchArm,
};
use crate::syntax::{BinaryOp, InlineHint, Provenance};

/// Maximum members in a mutually tail-recursive SCC eligible for state-machine fusion.
const MAX_SCC_MEMBERS: usize = 16;
/// Maximum AST nodes in a multi-branch self-recursive body eligible for 1-level unrolling.
const MAX_UNROLL_BODY_NODES: usize = 80;

/// Fuses eligible mutual-tail SCCs into single-worker state-machine loops (FP-E07). Runs even at
/// `-O0` when `!cover && !debug` so shared-borrow state machines and Wasm mutual tail recursion
/// keep constant stack depth across optimization levels.
pub(super) fn fuse_mutual_tail_sccs<'a>(
    module: Cow<'a, CheckedModule>,
    tail_groups: &mut Option<Vec<usize>>,
    tail_calls: bool,
    cover: bool,
    debug: bool,
    multiversion: bool,
) -> Cow<'a, CheckedModule> {
    if cover || debug {
        return module;
    }
    let groups = escape::tail_groups(&module);
    let mut by_group: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (id, &group) in groups.iter().enumerate() {
        by_group.entry(group).or_default().push(id);
    }

    struct Plan {
        members: Vec<usize>,
        mutable_params: Vec<bool>,
    }

    let types = module.types();
    let consuming_calls = !io_direct::watches(&module);
    let mut plans: Vec<Plan> = Vec::new();
    for members in by_group.into_values() {
        if members.len() < 2 || members.len() > MAX_SCC_MEMBERS {
            continue;
        }
        let Some(plan) = check_scc_fusion(
            &module,
            &types,
            &members,
            tail_calls,
            multiversion,
            consuming_calls,
        ) else {
            continue;
        };
        plans.push(Plan {
            members,
            mutable_params: plan,
        });
    }
    if plans.is_empty() {
        return module;
    }

    let mut owned = module.into_owned();
    let mut next_local = ce_inline::max_local_id_in_module(&owned).saturating_add(1);
    let mut mutated_scratch = BTreeSet::new();
    for plan in plans {
        let worker_id = owned.functions.len();
        let first_id = plan.members[0];
        let first = owned.functions[first_id].clone();
        let span = first.span;
        let result_ty = first.signature.result.clone();
        let param_count = first.parameters.len();

        let state_id = next_local;
        next_local += 1;
        let state_param = Local {
            id: state_id,
            ty: Type::I32,
            name: "$state".into(),
            mutable: false,
            span,
            provenance: Provenance::Generated,
        };
        let mut worker_params = Vec::with_capacity(param_count + 1);
        worker_params.push(state_param);
        for (idx, param) in first.parameters.iter().enumerate() {
            let fresh = next_local;
            next_local += 1;
            worker_params.push(Local {
                id: fresh,
                ty: param.ty.clone(),
                name: param.name.clone(),
                mutable: plan.mutable_params[idx],
                span: param.span,
                provenance: Provenance::Generated,
            });
        }

        let state_subj_id = next_local;
        next_local += 1;
        let state_subj = Local {
            id: state_subj_id,
            ty: Type::I32,
            name: "$state_subj".into(),
            mutable: false,
            span,
            provenance: Provenance::Generated,
        };

        let member_state: BTreeMap<usize, usize> = plan
            .members
            .iter()
            .enumerate()
            .map(|(state_idx, &fn_id)| (fn_id, state_idx))
            .collect();

        let mut arms = Vec::with_capacity(plan.members.len());
        for (state_idx, &member_id) in plan.members.iter().enumerate() {
            let member = &owned.functions[member_id];
            let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
            for (param_idx, param) in member.parameters.iter().enumerate() {
                remap.insert(param.id, worker_params[param_idx + 1].id);
            }
            let mut body = member.body.clone();
            ce_inline::remap_expr(&mut body, &mut remap, &mut next_local, &mut mutated_scratch);
            rewrite_tail_calls_to_worker(
                &mut body,
                &member_state,
                worker_id,
                param_count,
                &mut next_local,
                true,
            );
            let steps = if state_idx + 1 < plan.members.len() {
                vec![PatternStep::Test(TypedExpr {
                    kind: TypedExprKind::Binary(
                        BinaryOp::Equal,
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(state_subj_id),
                            ty: Type::I32,
                            span,
                        }),
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Int(state_idx as u128),
                            ty: Type::I32,
                            span,
                        }),
                    ),
                    ty: Type::Bool,
                    span,
                })]
            } else {
                Vec::new()
            };
            arms.push(TypedMatchArm {
                alternatives: vec![PatternAlternative {
                    steps,
                    bindings: Vec::new(),
                    consumes_subject: false,
                }],
                guard: None,
                body,
                borrowed: BTreeSet::new(),
            });
        }

        let worker_body = TypedExpr {
            kind: TypedExprKind::Match(Box::new(TypedMatch {
                local: state_subj,
                value: Box::new(TypedExpr {
                    kind: TypedExprKind::Local(state_id),
                    ty: Type::I32,
                    span,
                }),
                arms,
                from_let: false,
            })),
            ty: result_ty.clone(),
            span,
        };

        let mut worker = first;
        worker.name = format!("$mutual.{}.{worker_id}", worker.name);
        worker.exported = false;
        worker.origin.inline = None;
        worker.contracts = Default::default();
        worker.parameters = worker_params;
        worker.signature.parameters.insert(0, Type::I32);
        worker.read_by_default.insert(0, false);
        worker.body = worker_body;
        let worker_fn_ty = Type::function(
            worker.signature.parameters.clone(),
            worker.signature.result.clone(),
        );
        owned.functions.push(worker);
        if let Some(groups) = tail_groups.as_mut() {
            groups.push(worker_id);
        }

        for (state_idx, &member_id) in plan.members.iter().enumerate() {
            let member = &mut owned.functions[member_id];
            let mspan = member.span;
            let mut call_args = Vec::with_capacity(param_count + 1);
            call_args.push(TypedExpr {
                kind: TypedExprKind::Int(state_idx as u128),
                ty: Type::I32,
                span: mspan,
            });
            for param in &member.parameters {
                call_args.push(TypedExpr {
                    kind: TypedExprKind::Local(param.id),
                    ty: param.ty.clone(),
                    span: mspan,
                });
            }
            member.body = TypedExpr {
                kind: TypedExprKind::Call(
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Function(FunctionRef::User(worker_id)),
                        ty: worker_fn_ty.clone(),
                        span: mspan,
                    }),
                    call_args,
                ),
                ty: result_ty.clone(),
                span: mspan,
            };
        }
    }

    Cow::Owned(owned)
}

fn check_scc_fusion(
    module: &CheckedModule,
    types: &TypeContext<'_>,
    members: &[usize],
    tail_calls: bool,
    multiversion: bool,
    consuming_calls: bool,
) -> Option<Vec<bool>> {
    let first = &module.functions[members[0]];
    let result_ty = &first.signature.result;
    if !escape::guaranteed_result(result_ty) || result_ty.carries_loans(types) {
        return None;
    }
    let param_count = first.parameters.len();
    let mut is_shared_borrow = vec![false; param_count];
    let mut mutable_params = vec![false; param_count];
    let mut has_shared_borrow = false;

    for &id in members {
        let f = &module.functions[id];
        if f.capture_count != 0
            || f.is_once
            || f.owned_captures
            || f.precompiled.is_some()
            || f.origin.module == ModuleOrigin::Std
            || f.origin.inline.is_some()
            || (multiversion && f.origin.cpu != 0)
            || super::is_tzapi_boundary_fn(f)
            || matches!(
                f.body.kind,
                TypedExprKind::HostCall(..) | TypedExprKind::DynDispatch { .. }
            )
            || f.parameters.len() != param_count
            || f.signature.parameters != first.signature.parameters
            || f.signature.result != *result_ty
            || !io_direct::may_jump_wrapped(f, types, consuming_calls)
        {
            return None;
        }
        for (idx, (param, ty)) in f.parameters.iter().zip(&f.signature.parameters).enumerate() {
            if facts::promoted_param(ty, module).is_some() {
                return None;
            }
            if param.mutable {
                mutable_params[idx] = true;
            }
            if ty.carries_loans(types) {
                if param.mutable || !crate::self_tail::is_rule3_type(ty, types) {
                    return None;
                }
                is_shared_borrow[idx] = true;
                has_shared_borrow = true;
            }
        }
    }

    // On native targets with `musttail`, keep non-borrow scalar mutual recursion using `musttail`
    // (preserving PM09 / GA59 / GD04 contracts). Fuse when any parameter is an invariant shared
    // borrow (`st_a`/`st_b`, `&i64`) or when `musttail` is unavailable (default Wasm32).
    if tail_calls && !has_shared_borrow {
        return None;
    }

    let member_set: BTreeSet<usize> = members.iter().copied().collect();
    let mut cross_tail_calls = 0usize;
    for &id in members {
        let f = &module.functions[id];
        let mut ok = true;
        visit_tail_calls(&f.body, true, &mut |expr, tail| {
            let Some((callee_id, args, _)) = extract_user_call(expr) else {
                return;
            };
            if !member_set.contains(&callee_id) {
                return;
            }
            if !tail || args.len() != param_count {
                return;
            }
            for (idx, &arg) in args.iter().enumerate() {
                if is_shared_borrow[idx]
                    && !crate::self_tail::forwards_shared_borrow(
                        &f.signature.parameters[idx],
                        arg,
                        &f.parameters[idx],
                        types,
                    )
                {
                    ok = false;
                }
            }
            if callee_id != id {
                cross_tail_calls += 1;
            }
        });
        if !ok {
            return None;
        }
    }
    (cross_tail_calls > 0).then_some(mutable_params)
}

fn extract_user_call<'a>(expr: &'a TypedExpr) -> Option<(usize, Vec<&'a TypedExpr>, bool)> {
    match &expr.kind {
        TypedExprKind::Call(callee, args) => {
            let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
                return None;
            };
            Some((id, args.iter().collect(), false))
        }
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
            if let TypedExprKind::Function(FunctionRef::User(id)) = rhs.kind {
                return Some((id, vec![lhs.as_ref()], true));
            }
            let mut groups: Vec<&'a [TypedExpr]> = Vec::new();
            let mut current = rhs.as_ref();
            while let TypedExprKind::Call(callee, args) = &current.kind {
                groups.push(args.as_slice());
                current = callee;
            }
            let TypedExprKind::Function(FunctionRef::User(id)) = current.kind else {
                return None;
            };
            let mut args = Vec::new();
            for group in groups.into_iter().rev() {
                args.extend(group.iter());
            }
            args.push(lhs.as_ref());
            Some((id, args, true))
        }
        _ => None,
    }
}

fn visit_tail_calls<'a>(
    expr: &'a TypedExpr,
    tail: bool,
    visitor: &mut impl FnMut(&'a TypedExpr, bool),
) {
    visitor(expr, tail);
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings {
                visit_tail_calls(init, false, visitor);
            }
            visit_tail_calls(result, tail, visitor);
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            visit_tail_calls(condition, false, visitor);
            visit_tail_calls(then_branch, tail, visitor);
            visit_tail_calls(else_branch, tail, visitor);
        }
        TypedExprKind::Match(m) => {
            visit_tail_calls(&m.value, false, visitor);
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    for step in &alt.steps {
                        visit_tail_calls(step.expression(), false, visitor);
                    }
                    for (_, value) in &alt.bindings {
                        visit_tail_calls(value, false, visitor);
                    }
                }
                if let Some(guard) = &arm.guard {
                    visit_tail_calls(guard, false, visitor);
                }
                visit_tail_calls(&arm.body, tail, visitor);
            }
        }
        TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, left, right) => {
            visit_tail_calls(left, false, visitor);
            visit_tail_calls(right, tail, visitor);
        }
        _ => {
            for child in expr.children() {
                visit_tail_calls(child, false, visitor);
            }
        }
    }
}

fn rewrite_tail_calls_to_worker(
    expr: &mut TypedExpr,
    member_state: &BTreeMap<usize, usize>,
    worker_id: usize,
    param_count: usize,
    next_local: &mut usize,
    tail: bool,
) {
    if tail
        && let Some((callee_id, owned_args, is_pipe, result_ty)) =
            take_matching_user_call(expr, member_state, param_count)
    {
        let state_idx = member_state[&callee_id];
        let span = expr.span;
        let mut worker_param_tys = Vec::with_capacity(param_count + 1);
        worker_param_tys.push(Type::I32);
        for arg in &owned_args {
            worker_param_tys.push(arg.ty.clone());
        }
        let worker_fn_ty = Type::function(worker_param_tys, result_ty.clone());
        if is_pipe && owned_args.len() > 1 {
            // Preserve pipe left-first evaluation order: bind `lhs` before evaluating prefix args.
            let mut args = owned_args;
            let lhs = args.pop().expect("pipe has lhs");
            let lhs_id = *next_local;
            *next_local += 1;
            let lhs_ty = lhs.ty.clone();
            let lhs_local = Local {
                id: lhs_id,
                ty: lhs_ty.clone(),
                name: "$pipe_lhs".into(),
                mutable: false,
                span,
                provenance: Provenance::Generated,
            };
            let mut call_args = Vec::with_capacity(param_count + 1);
            call_args.push(TypedExpr {
                kind: TypedExprKind::Int(state_idx as u128),
                ty: Type::I32,
                span,
            });
            call_args.extend(args);
            call_args.push(TypedExpr {
                kind: TypedExprKind::Local(lhs_id),
                ty: lhs_ty,
                span,
            });
            *expr = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(lhs_local, lhs)],
                    result: Box::new(TypedExpr {
                        kind: TypedExprKind::Call(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Function(FunctionRef::User(worker_id)),
                                ty: worker_fn_ty,
                                span,
                            }),
                            call_args,
                        ),
                        ty: result_ty.clone(),
                        span,
                    }),
                },
                ty: result_ty,
                span,
            };
        } else {
            let mut call_args = Vec::with_capacity(param_count + 1);
            call_args.push(TypedExpr {
                kind: TypedExprKind::Int(state_idx as u128),
                ty: Type::I32,
                span,
            });
            call_args.extend(owned_args);
            *expr = TypedExpr {
                kind: TypedExprKind::Call(
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Function(FunctionRef::User(worker_id)),
                        ty: worker_fn_ty,
                        span,
                    }),
                    call_args,
                ),
                ty: result_ty,
                span,
            };
        }
        return;
    }

    match &mut expr.kind {
        TypedExprKind::Block { result, .. } => {
            rewrite_tail_calls_to_worker(
                result,
                member_state,
                worker_id,
                param_count,
                next_local,
                tail,
            );
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            rewrite_tail_calls_to_worker(
                then_branch,
                member_state,
                worker_id,
                param_count,
                next_local,
                tail,
            );
            rewrite_tail_calls_to_worker(
                else_branch,
                member_state,
                worker_id,
                param_count,
                next_local,
                tail,
            );
        }
        TypedExprKind::Match(m) => {
            for arm in &mut m.arms {
                rewrite_tail_calls_to_worker(
                    &mut arm.body,
                    member_state,
                    worker_id,
                    param_count,
                    next_local,
                    tail,
                );
            }
        }
        TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, _, right) => {
            rewrite_tail_calls_to_worker(
                right,
                member_state,
                worker_id,
                param_count,
                next_local,
                tail,
            );
        }
        _ => {}
    }
}

fn take_matching_user_call(
    expr: &mut TypedExpr,
    member_state: &BTreeMap<usize, usize>,
    param_count: usize,
) -> Option<(usize, Vec<TypedExpr>, bool, Type)> {
    let (callee_id, arg_len, is_pipe) = {
        let (id, args, is_pipe) = extract_user_call(expr)?;
        (id, args.len(), is_pipe)
    };
    if !member_state.contains_key(&callee_id) || arg_len != param_count {
        return None;
    }
    let placeholder = TypedExpr {
        kind: TypedExprKind::Unit,
        ty: Type::Unit,
        span: expr.span,
    };
    let taken = std::mem::replace(expr, placeholder);
    let result_ty = taken.ty;
    match taken.kind {
        TypedExprKind::Call(_, args) => Some((callee_id, args, false, result_ty)),
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
            if matches!(rhs.kind, TypedExprKind::Function(FunctionRef::User(_))) {
                return Some((callee_id, vec![*lhs], true, result_ty));
            }
            let mut groups: Vec<Vec<TypedExpr>> = Vec::new();
            let mut cur = *rhs;
            while let TypedExprKind::Call(callee, args) = cur.kind {
                groups.push(args);
                cur = *callee;
            }
            let mut args = Vec::with_capacity(param_count);
            for group in groups.into_iter().rev() {
                args.extend(group);
            }
            args.push(*lhs);
            Some((callee_id, args, is_pipe, result_ty))
        }
        _ => unreachable!(),
    }
}

/// Runs FP-E13 (pure linear 2-step integer recurrence DP loop) and FP-E02/FP-E09 (1-level
/// multi-branch self-call unrolling) after simplification/fusion.
pub(super) fn optimize_multibranch_recursion<'a>(
    module: Cow<'a, CheckedModule>,
    cover: bool,
    debug: bool,
    overflow: bool,
) -> Cow<'a, CheckedModule> {
    if cover || debug || overflow {
        return module;
    }
    let mut owned: Option<CheckedModule> = None;
    let mut next_local = ce_inline::max_local_id_in_module(&module).saturating_add(1);
    let fn_count = module.functions.len();

    // Pass 1 (FP-E13): lower canonical pure `i64 -> i64` 2-step additive recurrences to a DP loop.
    for id in 0..fn_count {
        let cur_mod = owned.as_ref().unwrap_or(module.as_ref());
        let f = &cur_mod.functions[id];
        if f.origin.module == ModuleOrigin::Std
            || f.precompiled.is_some()
            || f.capture_count != 0
            || f.is_once
            || f.origin.inline == Some(InlineHint::Never)
        {
            continue;
        }
        if let Some(dp_body) = try_lower_linear_recurrence(id, f, &mut next_local) {
            let m = owned.get_or_insert_with(|| module.clone().into_owned());
            m.functions[id].body = dp_body;
        }
    }

    // Pass 2 (FP-E02 / FP-E09): unroll 1 level of non-jump self-calls in small multi-branch
    // recursive functions (`tree_sum`, `tree_height`, divide-and-conquer `dc`).
    for id in 0..fn_count {
        let cur_mod = owned.as_ref().unwrap_or(module.as_ref());
        let f = &cur_mod.functions[id];
        if f.origin.module == ModuleOrigin::Std
            || f.precompiled.is_some()
            || f.capture_count != 0
            || f.is_once
            || f.origin.inline == Some(InlineHint::Never)
            || matches!(
                f.body.kind,
                TypedExprKind::HostCall(..) | TypedExprKind::DynDispatch { .. }
            )
        {
            continue;
        }
        if let Some(unrolled) = try_unroll_multibranch_one_level(cur_mod, id, f, &mut next_local) {
            let m = owned.get_or_insert_with(|| module.clone().into_owned());
            m.functions[id].body = unrolled;
        }
    }

    match owned {
        Some(m) => Cow::Owned(m),
        None => module,
    }
}

/// FP-E13: recognizes canonical pure `i64 -> i64` 2-step additive recurrences:
/// - `if n <= 1 then (n | c) else f (n - 1) + f (n - 2)` (or `n < 2`)
/// - `if n <= 0 | n == 0 then a else if n <= 1 | n == 1 then b else f (n - 1) + f (n - 2)`
///
/// Lowers them to an $O(n)$ constant-stack `while` loop preserving negative-input semantics.
fn try_lower_linear_recurrence(
    function_id: usize,
    function: &CheckedFunction,
    next_local: &mut usize,
) -> Option<TypedExpr> {
    if function.parameters.len() != 1
        || function.parameters[0].mutable
        || function.parameters[0].ty != Type::I64
        || function.signature.result != Type::I64
    {
        return None;
    }
    let n_id = function.parameters[0].id;
    let span = function.body.span;

    let is_self_sub = |expr: &TypedExpr, delta: u128| -> bool {
        let TypedExprKind::Call(callee, args) = &expr.kind else {
            return false;
        };
        matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if id == function_id)
            && args.len() == 1
            && matches!(
                &args[0].kind,
                TypedExprKind::Binary(BinaryOp::Subtract, lhs, rhs)
                    if matches!(lhs.kind, TypedExprKind::Local(id) if id == n_id)
                        && matches!(rhs.kind, TypedExprKind::Int(d) if d == delta)
            )
    };
    let is_fib_step = |expr: &TypedExpr| -> bool {
        let TypedExprKind::Binary(BinaryOp::Add, left, right) = &expr.kind else {
            return false;
        };
        (is_self_sub(left, 1) && is_self_sub(right, 2))
            || (is_self_sub(left, 2) && is_self_sub(right, 1))
    };

    let build_dp_loop = |base0: u128, base1: u128, next_local: &mut usize| -> TypedExpr {
        let a_id = *next_local;
        let b_id = a_id + 1;
        let k_id = a_id + 2;
        let nxt_id = a_id + 3;
        *next_local += 4;
        let mk_local = |id: usize, name: &str, mutable: bool| Local {
            id,
            ty: Type::I64,
            name: name.into(),
            mutable,
            span,
            provenance: Provenance::Generated,
        };
        let loc = |id: usize| TypedExpr {
            kind: TypedExprKind::Local(id),
            ty: Type::I64,
            span,
        };
        let lit = |v: u128| TypedExpr {
            kind: TypedExprKind::Int(v),
            ty: Type::I64,
            span,
        };
        let loop_body = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![
                    (
                        mk_local(nxt_id, "$dp_next", false),
                        TypedExpr {
                            kind: TypedExprKind::Binary(
                                BinaryOp::Add,
                                Box::new(loc(a_id)),
                                Box::new(loc(b_id)),
                            ),
                            ty: Type::I64,
                            span,
                        },
                    ),
                    (
                        mk_local(*next_local, "$dp_s1", false),
                        TypedExpr {
                            kind: TypedExprKind::Assign(Box::new(loc(a_id)), Box::new(loc(b_id))),
                            ty: Type::Unit,
                            span,
                        },
                    ),
                    (
                        mk_local(*next_local + 1, "$dp_s2", false),
                        TypedExpr {
                            kind: TypedExprKind::Assign(Box::new(loc(b_id)), Box::new(loc(nxt_id))),
                            ty: Type::Unit,
                            span,
                        },
                    ),
                ],
                result: Box::new(TypedExpr {
                    kind: TypedExprKind::Assign(
                        Box::new(loc(k_id)),
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Binary(
                                BinaryOp::Add,
                                Box::new(loc(k_id)),
                                Box::new(lit(1)),
                            ),
                            ty: Type::I64,
                            span,
                        }),
                    ),
                    ty: Type::Unit,
                    span,
                }),
            },
            ty: Type::Unit,
            span,
        };
        *next_local += 2;
        let while_expr = TypedExpr {
            kind: TypedExprKind::While {
                condition: Box::new(TypedExpr {
                    kind: TypedExprKind::Binary(
                        BinaryOp::LessEqual,
                        Box::new(loc(k_id)),
                        Box::new(loc(n_id)),
                    ),
                    ty: Type::Bool,
                    span,
                }),
                body: Box::new(loop_body),
            },
            ty: Type::Unit,
            span,
        };
        let while_tmp = mk_local(*next_local, "$dp_loop", false);
        *next_local += 1;
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![
                    (mk_local(a_id, "$dp_a", true), lit(base0)),
                    (mk_local(b_id, "$dp_b", true), lit(base1)),
                    (mk_local(k_id, "$dp_k", true), lit(2)),
                    (while_tmp, while_expr),
                ],
                result: Box::new(loc(b_id)),
            },
            ty: Type::I64,
            span,
        }
    };

    // Shape 1: `if n <= 1 | n < 2 then (n | const) else f (n - 1) + f (n - 2)`
    if let TypedExprKind::If {
        condition,
        then_branch,
        else_branch,
    } = &function.body.kind
    {
        let is_le_1 = matches!(
            &condition.kind,
            TypedExprKind::Binary(BinaryOp::LessEqual, l, r)
                if matches!(l.kind, TypedExprKind::Local(id) if id == n_id)
                    && matches!(r.kind, TypedExprKind::Int(1))
        ) || matches!(
            &condition.kind,
            TypedExprKind::Binary(BinaryOp::Less, l, r)
                if matches!(l.kind, TypedExprKind::Local(id) if id == n_id)
                    && matches!(r.kind, TypedExprKind::Int(2))
        );
        if is_le_1 && is_fib_step(else_branch) {
            let bases = match then_branch.kind {
                TypedExprKind::Local(id) if id == n_id => Some((0, 1)),
                TypedExprKind::Int(c) => Some((c, c)),
                _ => None,
            };
            if let Some((b0, b1)) = bases {
                return Some(TypedExpr {
                    kind: TypedExprKind::If {
                        condition: condition.clone(),
                        then_branch: then_branch.clone(),
                        else_branch: Box::new(build_dp_loop(b0, b1, next_local)),
                    },
                    ty: Type::I64,
                    span,
                });
            }
        }

        // Shape 2: `if n == 0 | n <= 0 then b0 else if n == 1 | n <= 1 then b1 else f(n-1)+f(n-2)`
        let first_eq0 = matches!(
            &condition.kind,
            TypedExprKind::Binary(BinaryOp::Equal | BinaryOp::LessEqual, l, r)
                if matches!(l.kind, TypedExprKind::Local(id) if id == n_id)
                    && matches!(r.kind, TypedExprKind::Int(0))
        );
        if first_eq0
            && let TypedExprKind::Int(b0) = then_branch.kind
            && let TypedExprKind::If {
                condition: cond2,
                then_branch: then2,
                else_branch: else2,
            } = &else_branch.kind
            && matches!(
                &cond2.kind,
                TypedExprKind::Binary(BinaryOp::Equal | BinaryOp::LessEqual, l, r)
                    if matches!(l.kind, TypedExprKind::Local(id) if id == n_id)
                        && matches!(r.kind, TypedExprKind::Int(1))
            )
            && let TypedExprKind::Int(b1) = then2.kind
            && is_fib_step(else2)
        {
            // Guard DP loop with `n >= 2` so negative `n` preserves original recursion if `== 0`.
            let guarded_dp = TypedExpr {
                kind: TypedExprKind::If {
                    condition: Box::new(TypedExpr {
                        kind: TypedExprKind::Binary(
                            BinaryOp::GreaterEqual,
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(n_id),
                                ty: Type::I64,
                                span,
                            }),
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Int(2),
                                ty: Type::I64,
                                span,
                            }),
                        ),
                        ty: Type::Bool,
                        span,
                    }),
                    then_branch: Box::new(build_dp_loop(b0, b1, next_local)),
                    else_branch: else2.clone(),
                },
                ty: Type::I64,
                span,
            };
            return Some(TypedExpr {
                kind: TypedExprKind::If {
                    condition: condition.clone(),
                    then_branch: then_branch.clone(),
                    else_branch: Box::new(TypedExpr {
                        kind: TypedExprKind::If {
                            condition: cond2.clone(),
                            then_branch: then2.clone(),
                            else_branch: Box::new(guarded_dp),
                        },
                        ty: Type::I64,
                        span,
                    }),
                },
                ty: Type::I64,
                span,
            });
        }
    }

    None
}

/// FP-E02 / FP-E09: unrolls 1 level of non-jump self-calls in small multi-branch recursive
/// functions (at least 2 direct self-calls, at most 2 non-jump self-calls, small AST, no
/// `FixedArray` locals, no early `Return`/`Try`, and no drop-needing parameters).
fn try_unroll_multibranch_one_level(
    module: &CheckedModule,
    function_id: usize,
    function: &CheckedFunction,
    next_local: &mut usize,
) -> Option<TypedExpr> {
    let types = module.types();
    if function.parameters.iter().any(|p| {
        p.mutable
            || p.ty.needs_drop(&types)
            || contains_fixed_array(&p.ty)
            || (p.ty.carries_loans(&types) && !crate::self_tail::is_rule3_type(&p.ty, &types))
    }) {
        return None;
    }
    if body_blocks_unroll(&function.body, function_id, MAX_UNROLL_BODY_NODES) {
        return None;
    }
    let mutated = call_specialization::mutated_locals(function);
    let plan = crate::self_tail::plan_wrapped(
        function_id,
        function,
        module,
        &mutated,
        crate::self_tail::WrapOptions::default(),
    )
    .or_else(|| crate::self_tail::plan(function_id, function, &types));

    let mut total_self_calls = 0usize;
    let mut target_addrs = BTreeSet::new();
    let mut stack = vec![&function.body];
    while let Some(expr) = stack.pop() {
        if let TypedExprKind::Call(callee, args) = &expr.kind
            && matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if id == function_id)
            && args.len() == function.parameters.len()
        {
            total_self_calls += 1;
            let is_jump = plan.as_ref().is_some_and(|p| p.is_jump(expr));
            if !is_jump {
                target_addrs.insert(crate::self_tail::address(expr));
            }
        }
        stack.extend(expr.children());
    }
    if total_self_calls < 2 || target_addrs.is_empty() || target_addrs.len() > 2 {
        return None;
    }

    let template = function.body.clone();
    let mut body = function.body.clone();
    let mut mutated_scratch = BTreeSet::new();
    let replaced = unroll_targeted_calls(
        &mut body,
        &function.body,
        &target_addrs,
        &function.parameters,
        &template,
        next_local,
        &mut mutated_scratch,
    );
    (replaced > 0).then_some(body)
}

fn contains_fixed_array(ty: &Type) -> bool {
    match ty {
        Type::FixedArray(..) => true,
        Type::Tuple(els) => els.iter().any(contains_fixed_array),
        Type::Reference(inner, _) => contains_fixed_array(inner),
        _ => false,
    }
}

fn body_blocks_unroll(body: &TypedExpr, function_id: usize, limit: usize) -> bool {
    let mut nodes = 0usize;
    let mut stack = vec![body];
    while let Some(expr) = stack.pop() {
        nodes += 1;
        if nodes > limit {
            return true;
        }
        match &expr.kind {
            TypedExprKind::Return(_)
            | TypedExprKind::Try(_)
            | TypedExprKind::RoutineGo(_)
            | TypedExprKind::SelectWait(_) => return true,
            TypedExprKind::Closure(id, _) if *id == function_id => return true,
            TypedExprKind::Block { bindings, .. }
                if bindings.iter().any(|(l, _)| contains_fixed_array(&l.ty)) =>
            {
                return true;
            }
            _ => {}
        }
        stack.extend(expr.children());
    }
    false
}

/// Replaces calls in `cloned` whose corresponding node address in `original` is in `target_addrs`
/// with a 1-level beta-reduced copy of `template` using fresh local IDs.
fn unroll_targeted_calls(
    cloned: &mut TypedExpr,
    original: &TypedExpr,
    target_addrs: &BTreeSet<usize>,
    params: &[Local],
    template: &TypedExpr,
    next_local: &mut usize,
    mutated: &mut BTreeSet<usize>,
) -> usize {
    if target_addrs.contains(&crate::self_tail::address(original)) {
        let placeholder = TypedExpr {
            kind: TypedExprKind::Unit,
            ty: Type::Unit,
            span: cloned.span,
        };
        let call_expr = std::mem::replace(cloned, placeholder);
        let TypedExprKind::Call(_, args) = call_expr.kind else {
            unreachable!("target address is a saturated self-call");
        };
        let mut remap = BTreeMap::new();
        let mut bindings = Vec::with_capacity(params.len());
        for (param, arg) in params.iter().zip(args) {
            let fresh = *next_local;
            *next_local += 1;
            remap.insert(param.id, fresh);
            bindings.push((
                Local {
                    id: fresh,
                    ty: param.ty.clone(),
                    name: param.name.clone(),
                    mutable: false,
                    span: param.span,
                    provenance: Provenance::Generated,
                },
                arg,
            ));
        }
        let mut inlined_body = template.clone();
        ce_inline::remap_expr(&mut inlined_body, &mut remap, next_local, mutated);
        *cloned = TypedExpr {
            kind: TypedExprKind::Block {
                bindings,
                result: Box::new(inlined_body),
            },
            ty: call_expr.ty,
            span: call_expr.span,
        };
        return 1;
    }

    let mut count = 0usize;
    match (&mut cloned.kind, &original.kind) {
        (
            TypedExprKind::Block {
                bindings: cb,
                result: cr,
            },
            TypedExprKind::Block {
                bindings: ob,
                result: or_,
            },
        ) => {
            for ((_, ce), (_, oe)) in cb.iter_mut().zip(ob.iter()) {
                count += unroll_targeted_calls(
                    ce,
                    oe,
                    target_addrs,
                    params,
                    template,
                    next_local,
                    mutated,
                );
            }
            count +=
                unroll_targeted_calls(cr, or_, target_addrs, params, template, next_local, mutated);
        }
        (
            TypedExprKind::If {
                condition: cc,
                then_branch: ct,
                else_branch: ce,
            },
            TypedExprKind::If {
                condition: oc,
                then_branch: ot,
                else_branch: oe,
            },
        ) => {
            count +=
                unroll_targeted_calls(cc, oc, target_addrs, params, template, next_local, mutated);
            count +=
                unroll_targeted_calls(ct, ot, target_addrs, params, template, next_local, mutated);
            count +=
                unroll_targeted_calls(ce, oe, target_addrs, params, template, next_local, mutated);
        }
        (TypedExprKind::Match(cm), TypedExprKind::Match(om)) => {
            count += unroll_targeted_calls(
                &mut cm.value,
                &om.value,
                target_addrs,
                params,
                template,
                next_local,
                mutated,
            );
            for (ca, oa) in cm.arms.iter_mut().zip(om.arms.iter()) {
                if let (Some(cg), Some(og)) = (&mut ca.guard, &oa.guard) {
                    count += unroll_targeted_calls(
                        cg,
                        og,
                        target_addrs,
                        params,
                        template,
                        next_local,
                        mutated,
                    );
                }
                count += unroll_targeted_calls(
                    &mut ca.body,
                    &oa.body,
                    target_addrs,
                    params,
                    template,
                    next_local,
                    mutated,
                );
            }
        }
        (TypedExprKind::Binary(_, cl, cr), TypedExprKind::Binary(_, ol, or_)) => {
            count +=
                unroll_targeted_calls(cl, ol, target_addrs, params, template, next_local, mutated);
            count +=
                unroll_targeted_calls(cr, or_, target_addrs, params, template, next_local, mutated);
        }
        (TypedExprKind::Unary(_, ci), TypedExprKind::Unary(_, oi))
        | (TypedExprKind::Cast(ci), TypedExprKind::Cast(oi)) => {
            count +=
                unroll_targeted_calls(ci, oi, target_addrs, params, template, next_local, mutated);
        }
        (TypedExprKind::Call(cf, cargs), TypedExprKind::Call(of, oargs)) => {
            count +=
                unroll_targeted_calls(cf, of, target_addrs, params, template, next_local, mutated);
            for (ca, oa) in cargs.iter_mut().zip(oargs.iter()) {
                count += unroll_targeted_calls(
                    ca,
                    oa,
                    target_addrs,
                    params,
                    template,
                    next_local,
                    mutated,
                );
            }
        }
        (TypedExprKind::Tuple(ce), TypedExprKind::Tuple(oe)) => {
            for (c, o) in ce.iter_mut().zip(oe.iter()) {
                count += unroll_targeted_calls(
                    c,
                    o,
                    target_addrs,
                    params,
                    template,
                    next_local,
                    mutated,
                );
            }
        }
        (
            TypedExprKind::Construct {
                payload: Some(cp), ..
            },
            TypedExprKind::Construct {
                payload: Some(op), ..
            },
        ) => {
            count +=
                unroll_targeted_calls(cp, op, target_addrs, params, template, next_local, mutated);
        }
        _ => {}
    }
    count
}
