//! GD04 (D2): mutual tail-call argument passing for recursive groups that otherwise lose the
//! `musttail` guarantee because promoted aggregate parameters differ in type across functions,
//! swap positions, or mix static/fresh values with `Arc`/owned values.
//!
//! Only connected components with at least one tail call rejected by the existing GA59/PR20
//! `promoted_safe` rules are planned here; all healthy groups stay untouched with zero IR diff.
//!
//! Within a planned group:
//! 1. A promoted `Copy` record parameter position where every function in the group reads at most
//!    two scalar fields (with compatible LLVM scalar types) is passed directly in scalar registers.
//! 2. Remaining promoted parameters that write new values share a caller-allocated `%tz.scratch`
//!    buffer divided into 16-byte-aligned compartments large enough to hold any written value,
//!    picking compartments disjoint from live/forwarded pointers via compile-time or runtime
//!    `icmp` + `select` checks.

use super::*;

/// Maximum scalar fields extracted into registers for a scalarized `Copy` record parameter.
const MAX_SCALAR_FIELDS: usize = 2;

#[derive(Clone, Debug)]
pub(in crate::llvm) struct ScalarParam {
    /// Logical record field paths read by this function (`paths.len() <= slot_tys.len()`).
    pub(in crate::llvm) paths: Vec<Vec<usize>>,
    /// Shared LLVM scalar types passed in registers across every function in the group.
    pub(in crate::llvm) slot_tys: Vec<String>,
}

#[derive(Clone, Debug)]
pub(in crate::llvm) struct GroupInfo {
    pub(in crate::llvm) slot_bytes: usize,
    pub(in crate::llvm) total_bytes: usize,
}

#[derive(Clone, Debug, Default)]
pub(in crate::llvm) struct TailScratchPlan {
    function_group: BTreeMap<usize, usize>,
    groups: Vec<GroupInfo>,
    scalar_params: BTreeMap<(usize, usize), ScalarParam>,
    /// Static compartment index assigned to a tail-call argument expression (`arg_ptr -> slot`)
    /// when static slot coloring proves it disjoint from every live/forwarded pointer.
    static_slots: BTreeMap<usize, usize>,
}

impl TailScratchPlan {
    pub(in crate::llvm) fn has_function(&self, id: usize) -> bool {
        self.function_group.contains_key(&id)
    }

    pub(in crate::llvm) fn same_group(&self, a: usize, b: usize) -> Option<&GroupInfo> {
        let ga = self.function_group.get(&a)?;
        let gb = self.function_group.get(&b)?;
        (ga == gb).then(|| &self.groups[*ga])
    }

    pub(in crate::llvm) fn scratch_bytes(&self, id: usize) -> Option<usize> {
        let group = &self.groups[*self.function_group.get(&id)?];
        (group.total_bytes > 0).then_some(group.total_bytes)
    }

    pub(in crate::llvm) fn scalar_param(&self, id: usize, param: usize) -> Option<&ScalarParam> {
        self.scalar_params.get(&(id, param))
    }

    pub(in crate::llvm) fn static_slot(&self, arg: &TypedExpr) -> Option<usize> {
        self.static_slots
            .get(&(arg as *const TypedExpr as usize))
            .copied()
    }
}

/// Plans D2 scalarization and `%tz.scratch` buffers for broken mutual tail-call components,
/// removing those functions from `reusable` so they do not conflict with GA59.
pub(in crate::llvm) fn plan(
    module: &CheckedModule,
    tail_groups: &[usize],
    multiversion: bool,
    debug_info: bool,
    reusable: &mut BTreeSet<(usize, usize)>,
) -> TailScratchPlan {
    if tail_groups.is_empty() {
        return TailScratchPlan::default();
    }
    let types = module.types();
    let buckets = facts::tail_call_buckets(module, tail_groups, multiversion);
    let mut result = TailScratchPlan::default();

    for bucket in buckets {
        if bucket
            .iter()
            .any(|&id| super::is_tzapi_boundary_fn(&module.functions[id]))
        {
            continue;
        }
        let arity = module.functions[bucket[0]].signature.parameters.len();
        let bucket_set: BTreeSet<usize> = bucket.iter().copied().collect();
        let mut self_tails: BTreeMap<usize, Option<crate::self_tail::Plan>> = BTreeMap::new();
        let mut tail_calls: Vec<(usize, usize, &[TypedExpr])> = Vec::new();
        for &caller_id in &bucket {
            let caller = &module.functions[caller_id];
            let self_tail = crate::self_tail::plan(caller_id, caller, &types);
            facts::collect_tail_direct_calls(&caller.body, arity, |callee_id, args| {
                if callee_id != caller_id && bucket_set.contains(&callee_id) {
                    tail_calls.push((caller_id, callee_id, args));
                }
            });
            self_tails.insert(caller_id, self_tail);
        }
        if tail_calls.is_empty() {
            continue;
        }

        // Partition the bucket into undirected connected components over inter-function tail calls.
        let mut adjacency: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for &(caller_id, callee_id, _) in &tail_calls {
            adjacency.entry(caller_id).or_default().insert(callee_id);
            adjacency.entry(callee_id).or_default().insert(caller_id);
        }
        let mut visited = BTreeSet::new();
        let mut rebinds_cache: BTreeMap<(usize, usize), bool> = BTreeMap::new();

        for &start in &bucket {
            if !adjacency.contains_key(&start) || !visited.insert(start) {
                continue;
            }
            let mut comp = Vec::new();
            let mut queue = std::collections::VecDeque::from([start]);
            while let Some(node) = queue.pop_front() {
                comp.push(node);
                if let Some(neighbors) = adjacency.get(&node) {
                    for &next in neighbors {
                        if visited.insert(next) {
                            queue.push_back(next);
                        }
                    }
                }
            }
            if comp.len() < 2 {
                continue;
            }
            comp.sort_unstable();
            let comp_set: BTreeSet<usize> = comp.iter().copied().collect();
            let comp_calls: Vec<(usize, usize, &[TypedExpr])> = tail_calls
                .iter()
                .copied()
                .filter(|&(caller, callee, _)| {
                    comp_set.contains(&caller) && comp_set.contains(&callee)
                })
                .collect();

            // Only transform components where at least one tail call is currently rejected by
            // `promoted_safe`. Healthy groups stay completely untouched.
            let any_rejected = comp_calls.iter().any(|&(caller_id, callee_id, args)| {
                !call_promoted_safe(
                    module,
                    caller_id,
                    callee_id,
                    args,
                    reusable,
                    &self_tails,
                    &mut rebinds_cache,
                )
            });
            if !any_rejected {
                continue;
            }

            for &id in &comp {
                reusable.retain(|&(fn_id, _)| fn_id != id);
            }

            // Phase 1: scalarize `Copy` record parameter positions where every function in `comp`
            // reads <= 2 scalar fields with matching LLVM scalar types.
            let has_any_self_tail = comp
                .iter()
                .any(|id| self_tails.get(id).and_then(Option::as_ref).is_some());
            let mut scalarized_positions = BTreeSet::new();
            if !debug_info && !has_any_self_tail {
                let planned_scalars = plan_scalar_params(module, &comp, &comp_set, arity);
                for ((fn_id, pos), spec) in planned_scalars {
                    scalarized_positions.insert(pos);
                    result.scalar_params.insert((fn_id, pos), spec);
                }
            }

            // Phase 2: compute `%tz.scratch` compartment size and count for remaining promoted
            // parameters that construct new values in tail calls, and assign static slots where
            // slot coloring proves them disjoint from live/forwarded pointers.
            let mut slot_bytes: usize = 0;
            let mut num_slots: usize = 0;
            struct WriteSite {
                arg_key: usize,
                callee_id: usize,
                arg_pos: usize,
                call_id: usize,
                avoid_params: Vec<(usize, usize)>,
            }
            let mut write_sites: Vec<WriteSite> = Vec::new();
            let mut fwd_edges: Vec<((usize, usize), (usize, usize))> = Vec::new();

            for (call_id, &(caller_id, callee_id, args)) in comp_calls.iter().enumerate() {
                let caller = &module.functions[caller_id];
                let callee = &module.functions[callee_id];
                let has_self_tail = self_tails
                    .get(&caller_id)
                    .and_then(Option::as_ref)
                    .is_some();

                let incoming_params: Vec<(usize, usize)> = caller
                    .signature
                    .parameters
                    .iter()
                    .enumerate()
                    .filter(|&(pos, ty)| {
                        !scalarized_positions.contains(&pos)
                            && facts::promoted_param(ty, module).is_some()
                    })
                    .map(|(pos, _)| (caller_id, pos))
                    .collect();
                let n_incoming = incoming_params.len();

                let mut fwd_params: Vec<(usize, usize)> = Vec::new();
                let mut owned_writes: Vec<(usize, usize)> = Vec::new();
                let mut copy_writes: Vec<(usize, usize)> = Vec::new();

                for (pos, (arg, param_ty)) in
                    args.iter().zip(&callee.signature.parameters).enumerate()
                {
                    if scalarized_positions.contains(&pos) {
                        continue;
                    }
                    let arg_key = arg as *const TypedExpr as usize;
                    if facts::promoted_byval_param(param_ty, module).is_some() {
                        if matches!(arg.kind, TypedExprKind::Static(_)) {
                            continue;
                        }
                        if let Some(caller_pos) = is_forwardable_copy_param(
                            module,
                            caller_id,
                            arg,
                            param_ty,
                            &scalarized_positions,
                            &self_tails,
                            &mut rebinds_cache,
                        ) {
                            fwd_params.push((caller_id, caller_pos));
                            fwd_edges.push(((caller_id, caller_pos), (callee_id, pos)));
                        } else {
                            copy_writes.push((arg_key, pos));
                            slot_bytes = slot_bytes.max(layout_bound(param_ty, module, false).0);
                        }
                    } else if facts::promoted_owned_param(param_ty, module).is_some() {
                        if let Some(caller_pos) = is_forwardable_owned_param(
                            module,
                            caller_id,
                            args,
                            pos,
                            param_ty,
                            has_self_tail,
                        ) {
                            fwd_params.push((caller_id, caller_pos));
                            fwd_edges.push(((caller_id, caller_pos), (callee_id, pos)));
                        } else {
                            owned_writes.push((arg_key, pos));
                            slot_bytes = slot_bytes.max(layout_bound(param_ty, module, false).0);
                        }
                    }
                }

                let n_fwd = fwd_params.len();
                let n_owned_write = owned_writes.len();
                let n_copy_write = copy_writes.len();
                for (arg_key, pos) in owned_writes {
                    write_sites.push(WriteSite {
                        arg_key,
                        callee_id,
                        arg_pos: pos,
                        call_id,
                        avoid_params: incoming_params.clone(),
                    });
                }
                for (arg_key, pos) in copy_writes {
                    write_sites.push(WriteSite {
                        arg_key,
                        callee_id,
                        arg_pos: pos,
                        call_id,
                        avoid_params: fwd_params.clone(),
                    });
                }

                let owned_need = if n_owned_write > 0 {
                    n_incoming + n_owned_write
                } else {
                    0
                };
                let copy_need = if n_copy_write > 0 {
                    n_fwd + n_owned_write + n_copy_write
                } else {
                    0
                };
                num_slots = num_slots.max(owned_need.max(copy_need));
            }

            if num_slots > 0 && !write_sites.is_empty() {
                let mut choice: Vec<Option<usize>> = vec![None; write_sites.len()];
                let mut is_dynamic: Vec<bool> = vec![false; write_sites.len()];

                let compute_possible =
                    |choice: &[Option<usize>],
                     is_dynamic: &[bool]|
                     -> BTreeMap<(usize, usize), BTreeSet<usize>> {
                        let mut possible: BTreeMap<(usize, usize), BTreeSet<usize>> =
                            BTreeMap::new();
                        for (idx, site) in write_sites.iter().enumerate() {
                            let entry = possible.entry((site.callee_id, site.arg_pos)).or_default();
                            if is_dynamic[idx] {
                                entry.extend(0..num_slots);
                            } else if let Some(slot) = choice[idx] {
                                entry.insert(slot);
                            }
                        }
                        loop {
                            let mut changed = false;
                            for &(src, dst) in &fwd_edges {
                                let Some(src_slots) = possible.get(&src).cloned() else {
                                    continue;
                                };
                                let dst_entry = possible.entry(dst).or_default();
                                for s in src_slots {
                                    changed |= dst_entry.insert(s);
                                }
                            }
                            if !changed {
                                break;
                            }
                        }
                        possible
                    };

                // Greedy static slot assignment.
                for idx in 0..write_sites.len() {
                    let possible = compute_possible(&choice, &is_dynamic);
                    let site = &write_sites[idx];
                    let mut forbidden = BTreeSet::new();
                    for param in &site.avoid_params {
                        if let Some(slots) = possible.get(param) {
                            forbidden.extend(slots.iter().copied());
                        }
                    }
                    let mut sibling_dynamic = false;
                    for prev in 0..idx {
                        if write_sites[prev].call_id == site.call_id {
                            if is_dynamic[prev] {
                                sibling_dynamic = true;
                                break;
                            }
                            if let Some(s) = choice[prev] {
                                forbidden.insert(s);
                            }
                        }
                    }
                    if sibling_dynamic {
                        is_dynamic[idx] = true;
                    } else if let Some(slot) = (0..num_slots).find(|s| !forbidden.contains(s)) {
                        choice[idx] = Some(slot);
                    } else {
                        is_dynamic[idx] = true;
                    }
                }

                // Fixed-point validation: demote any conflicting static choice to dynamic.
                loop {
                    let possible = compute_possible(&choice, &is_dynamic);
                    let mut changed = false;
                    for idx in 0..write_sites.len() {
                        if is_dynamic[idx] {
                            continue;
                        }
                        let Some(slot) = choice[idx] else {
                            is_dynamic[idx] = true;
                            changed = true;
                            continue;
                        };
                        let site = &write_sites[idx];
                        let mut conflict = site.avoid_params.iter().any(|param| {
                            possible
                                .get(param)
                                .is_some_and(|slots| slots.contains(&slot))
                        });
                        if !conflict {
                            conflict = (0..write_sites.len()).any(|other| {
                                other != idx
                                    && write_sites[other].call_id == site.call_id
                                    && (is_dynamic[other] || choice[other] == Some(slot))
                            });
                        }
                        if conflict {
                            is_dynamic[idx] = true;
                            choice[idx] = None;
                            changed = true;
                        }
                    }
                    if !changed {
                        break;
                    }
                }

                for (idx, site) in write_sites.iter().enumerate() {
                    if !is_dynamic[idx]
                        && let Some(slot) = choice[idx]
                    {
                        result.static_slots.insert(site.arg_key, slot);
                    }
                }
            }

            let aligned_slot = if num_slots > 0 {
                slot_bytes.max(16).next_multiple_of(16)
            } else {
                0
            };
            let group_index = result.groups.len();
            result.groups.push(GroupInfo {
                slot_bytes: aligned_slot,
                total_bytes: aligned_slot * num_slots,
            });
            for id in comp {
                result.function_group.insert(id, group_index);
            }
        }
    }

    result
}

/// Checks whether a single inter-function tail call already satisfies the existing GA59/PR20
/// `promoted_safe` condition (mirroring `FunctionEmitter::guaranteed_tail`).
fn call_promoted_safe(
    module: &CheckedModule,
    caller_id: usize,
    callee_id: usize,
    args: &[TypedExpr],
    reusable: &BTreeSet<(usize, usize)>,
    self_tails: &BTreeMap<usize, Option<crate::self_tail::Plan>>,
    rebinds_cache: &mut BTreeMap<(usize, usize), bool>,
) -> bool {
    let caller = &module.functions[caller_id];
    let callee = &module.functions[callee_id];
    let own = &caller.signature.parameters;
    let other = &callee.signature.parameters;
    other.iter().enumerate().all(|(index, param_ty)| {
        if facts::promoted_param(param_ty, module).is_none() {
            return true;
        }
        if facts::promoted_owned_param(param_ty, module).is_some() {
            return own.get(index) == Some(param_ty);
        }
        if reusable.contains(&(callee_id, index)) {
            return reusable.contains(&(caller_id, index)) && own.get(index) == Some(param_ty);
        }
        let Some(argument) = args.get(index) else {
            return false;
        };
        match argument.kind {
            TypedExprKind::Static(_) => true,
            TypedExprKind::Local(local_id) => {
                caller
                    .parameters
                    .iter()
                    .enumerate()
                    .any(|(param_index, param)| {
                        if param.id != local_id
                            || param.mutable
                            || facts::promoted_byval_param(&param.ty, module).is_none()
                            || reusable.contains(&(caller_id, param_index))
                        {
                            return false;
                        }
                        !*rebinds_cache
                            .entry((caller_id, param_index))
                            .or_insert_with(|| {
                                facts::function_rebinds_promoted_param(
                                    caller,
                                    param_index,
                                    self_tails.get(&caller_id).and_then(Option::as_ref),
                                )
                            })
                    })
            }
            _ => false,
        }
    })
}

fn is_forwardable_copy_param(
    module: &CheckedModule,
    caller_id: usize,
    arg: &TypedExpr,
    callee_param_ty: &Type,
    scalarized_positions: &BTreeSet<usize>,
    self_tails: &BTreeMap<usize, Option<crate::self_tail::Plan>>,
    rebinds_cache: &mut BTreeMap<(usize, usize), bool>,
) -> Option<usize> {
    let TypedExprKind::Local(local_id) = arg.kind else {
        return None;
    };
    let caller = &module.functions[caller_id];
    let param_index = caller.parameters.iter().position(|p| p.id == local_id)?;
    if scalarized_positions.contains(&param_index) {
        return None;
    }
    let param = &caller.parameters[param_index];
    if param.mutable
        || &param.ty != callee_param_ty
        || facts::promoted_byval_param(&param.ty, module).is_none()
    {
        return None;
    }
    let rebinds = *rebinds_cache
        .entry((caller_id, param_index))
        .or_insert_with(|| {
            facts::function_rebinds_promoted_param(
                caller,
                param_index,
                self_tails.get(&caller_id).and_then(Option::as_ref),
            )
        });
    (!rebinds).then_some(param_index)
}

fn is_forwardable_owned_param(
    module: &CheckedModule,
    caller_id: usize,
    args: &[TypedExpr],
    arg_pos: usize,
    callee_param_ty: &Type,
    has_self_tail: bool,
) -> Option<usize> {
    if has_self_tail {
        return None;
    }
    let TypedExprKind::Local(local_id) = args[arg_pos].kind else {
        return None;
    };
    let caller = &module.functions[caller_id];
    let param_index = caller.parameters.iter().position(|p| p.id == local_id)?;
    let param = &caller.parameters[param_index];
    if param.mutable
        || &param.ty != callee_param_ty
        || facts::promoted_owned_param(&param.ty, module).is_none()
    {
        return None;
    }
    let alone = !args
        .iter()
        .enumerate()
        .any(|(other, arg)| other != arg_pos && call_specialization::mentions_local(arg, local_id));
    (alone
        && !args[arg_pos + 1..]
            .iter()
            .any(FunctionEmitter::expr_contains_jump))
    .then_some(param_index)
}

/// Checks whether a record parameter type can participate in scalar-field extraction.
fn is_scalarizable_record(ty: &Type, module: &CheckedModule) -> bool {
    let Type::Record(rec_id, _) = ty else {
        return false;
    };
    module.records[*rec_id].packed.is_none() && facts::promoted_byval_param(ty, module).is_some()
}

/// Resolves the field type along a record field path, returning `None` if any step crosses a
/// packed or non-record type.
pub(in crate::llvm) fn record_field_path_type(
    mut ty: Type,
    path: &[usize],
    module: &CheckedModule,
) -> Option<Type> {
    let types = module.types();
    for &field_idx in path {
        let Type::Record(rec_id, args) = &ty else {
            return None;
        };
        if module.records[*rec_id].packed.is_some() {
            return None;
        }
        let fields = types.record_fields(*rec_id, args);
        ty = fields.get(field_idx)?.clone();
    }
    Some(ty)
}

/// Returns true when discarding `expr` cannot change side effects, traps, or drops.
pub(in crate::llvm) fn is_pure_discardable(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if expr.ty.needs_drop(&module.types()) {
        return false;
    }
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::Local(_)
        | TypedExprKind::Static(_)
        | TypedExprKind::Function(_) => true,
        TypedExprKind::Field(base, _) => is_pure_discardable(base, module),
        TypedExprKind::Record(fields) => fields
            .iter()
            .all(|(_, field)| is_pure_discardable(field, module)),
        TypedExprKind::RecordUpdate { base, fields } => {
            is_pure_discardable(base, module)
                && fields
                    .iter()
                    .all(|(_, field)| is_pure_discardable(field, module))
        }
        TypedExprKind::Tuple(elements) => elements
            .iter()
            .all(|elem| is_pure_discardable(elem, module)),
        _ => false,
    }
}

/// Returns true when `expr` can be decomposed along `paths` without evaluating the whole record,
/// skipping only pure discardable subexpressions.
pub(in crate::llvm) fn can_decompose_record_paths(
    expr: &TypedExpr,
    paths: &[Vec<usize>],
    module: &CheckedModule,
) -> bool {
    let refs: Vec<&[usize]> = paths.iter().map(Vec::as_slice).collect();
    can_decompose_slices(expr, &refs, module)
}

fn can_decompose_slices(expr: &TypedExpr, paths: &[&[usize]], module: &CheckedModule) -> bool {
    if paths.is_empty() {
        return is_pure_discardable(expr, module);
    }
    if paths.iter().any(|p| p.is_empty()) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::Local(_) | TypedExprKind::Static(_) => true,
        TypedExprKind::Record(fields) => {
            let mut needed_by_field: BTreeMap<usize, Vec<&[usize]>> = BTreeMap::new();
            for &path in paths {
                needed_by_field.entry(path[0]).or_default().push(&path[1..]);
            }
            fields.iter().all(|(idx, field_expr)| {
                if let Some(sub) = needed_by_field.get(idx) {
                    can_decompose_slices(field_expr, sub, module)
                } else {
                    is_pure_discardable(field_expr, module)
                }
            })
        }
        TypedExprKind::RecordUpdate { base, fields } => {
            let mut updated_indices: BTreeSet<usize> = BTreeSet::new();
            let mut needed_by_field: BTreeMap<usize, Vec<&[usize]>> = BTreeMap::new();
            for (idx, _) in fields {
                updated_indices.insert(*idx);
            }
            let mut base_paths: Vec<&[usize]> = Vec::new();
            for &path in paths {
                if updated_indices.contains(&path[0]) {
                    needed_by_field.entry(path[0]).or_default().push(&path[1..]);
                } else {
                    base_paths.push(path);
                }
            }
            let base_ok = if base_paths.is_empty() {
                is_pure_discardable(base, module)
            } else {
                can_decompose_slices(base, &base_paths, module)
            };
            if !base_ok {
                return false;
            }
            fields.iter().all(|(idx, field_expr)| {
                if let Some(sub) = needed_by_field.get(idx) {
                    can_decompose_slices(field_expr, sub, module)
                } else {
                    is_pure_discardable(field_expr, module)
                }
            })
        }
        _ => false,
    }
}

/// Extracts the root local id and logical field path of a `Field(...Local(id)...)` chain.
pub(in crate::llvm) fn field_chain_root(expr: &TypedExpr) -> Option<(usize, Vec<usize>)> {
    let mut path = Vec::new();
    let mut cur = expr;
    while let TypedExprKind::Field(base, idx) = &cur.kind {
        path.push(*idx);
        cur = base;
    }
    if path.is_empty() {
        return None;
    }
    let TypedExprKind::Local(local_id) = cur.kind else {
        return None;
    };
    path.reverse();
    Some((local_id, path))
}

fn plan_scalar_params(
    module: &CheckedModule,
    comp: &[usize],
    comp_set: &BTreeSet<usize>,
    arity: usize,
) -> BTreeMap<(usize, usize), ScalarParam> {
    // Candidate parameter positions: every function in `comp` takes an immutable, non-packed
    // promoted `Copy` record at that position.
    let mut candidate_positions: BTreeSet<usize> = BTreeSet::new();
    for pos in 0..arity {
        let all_ok = comp.iter().all(|&id| {
            let param = &module.functions[id].parameters[pos];
            !param.mutable && is_scalarizable_record(&param.ty, module)
        });
        if all_ok {
            candidate_positions.insert(pos);
        }
    }
    if candidate_positions.is_empty() {
        return BTreeMap::new();
    }

    // Do not rely on scalar decomposition across non-tail calls to functions taking callbacks
    // (which could specialize to `@tz.specialized.*`).
    let has_fn_param: BTreeSet<usize> = comp
        .iter()
        .copied()
        .filter(|&id| {
            module.functions[id]
                .signature
                .parameters
                .iter()
                .any(|ty| matches!(ty, Type::Function(..)))
        })
        .collect();

    let mut demanded: BTreeMap<(usize, usize), BTreeSet<Vec<usize>>> = BTreeMap::new();
    let mut invalid_positions: BTreeSet<usize> = BTreeSet::new();

    // Pre-seed direct scalar field projections across every function in `comp` before checking
    // call arguments so mutual calls see callee-demanded paths on the first pass.
    for &fn_id in comp {
        let function = &module.functions[fn_id];
        let local_to_pos: BTreeMap<usize, usize> = function
            .parameters
            .iter()
            .enumerate()
            .filter(|(pos, _)| candidate_positions.contains(pos))
            .map(|(pos, p)| (p.id, pos))
            .collect();
        if local_to_pos.is_empty() {
            continue;
        }
        let mut stack = vec![&function.body];
        while let Some(expr) = stack.pop() {
            if let Some((local_id, path)) = field_chain_root(expr)
                && let Some(&pos) = local_to_pos.get(&local_id)
            {
                let param_ty = function.parameters[pos].ty.clone();
                if record_field_path_type(param_ty, &path, module)
                    .is_some_and(|leaf_ty| facts::scalar(&leaf_ty, module))
                {
                    demanded.entry((fn_id, pos)).or_default().insert(path);
                }
                continue;
            }
            let _ = expr.try_for_each_child(&mut |child| {
                stack.push(child);
                Ok(())
            });
        }
    }

    loop {
        let prev_demanded = demanded.clone();
        let prev_invalid = invalid_positions.clone();

        for &fn_id in comp {
            let function = &module.functions[fn_id];
            let local_to_pos: BTreeMap<usize, usize> = function
                .parameters
                .iter()
                .enumerate()
                .filter(|(pos, _)| {
                    candidate_positions.contains(pos) && !invalid_positions.contains(pos)
                })
                .map(|(pos, p)| (p.id, pos))
                .collect();
            if local_to_pos.is_empty() {
                continue;
            }
            let mut ctx = DemandWalk {
                module,
                fn_id,
                arity,
                comp_set,
                has_fn_param: &has_fn_param,
                candidate_positions: &candidate_positions,
                local_to_pos: &local_to_pos,
                demanded: &mut demanded,
                invalid_positions: &mut invalid_positions,
            };
            ctx.walk(&function.body);
        }

        // Propagate size cap: if any function in `comp` demands > MAX_SCALAR_FIELDS paths at a
        // position, mark that position invalid and re-run so calls passing into it walk normally.
        for &pos in &candidate_positions {
            if invalid_positions.contains(&pos) {
                continue;
            }
            let too_many = comp.iter().any(|&fn_id| {
                demanded
                    .get(&(fn_id, pos))
                    .is_some_and(|paths| paths.len() > MAX_SCALAR_FIELDS)
            });
            if too_many {
                invalid_positions.insert(pos);
            }
        }

        if demanded == prev_demanded && invalid_positions == prev_invalid {
            break;
        }
    }

    let mut result = BTreeMap::new();
    for &pos in &candidate_positions {
        if invalid_positions.contains(&pos) {
            continue;
        }
        // Build per-function sorted `(llvm_ty, path)` lists and verify compatible scalar ABI.
        type ScalarEntry = (String, Vec<usize>);
        let mut per_fn: Vec<(usize, Vec<ScalarEntry>)> = Vec::with_capacity(comp.len());
        let mut ok = true;
        let mut max_slots = 0usize;
        for &fn_id in comp {
            let param_ty = &module.functions[fn_id].parameters[pos].ty;
            let mut entries: Vec<(String, Vec<usize>)> = Vec::new();
            if let Some(paths) = demanded.get(&(fn_id, pos)) {
                for path in paths {
                    let Some(field_ty) = record_field_path_type(param_ty.clone(), path, module)
                    else {
                        ok = false;
                        break;
                    };
                    if !facts::scalar(&field_ty, module) {
                        ok = false;
                        break;
                    }
                    let llvm_ty = llvm_type(&field_ty, module);
                    entries.push((llvm_ty, path.clone()));
                }
            }
            if !ok {
                break;
            }
            entries.sort();
            max_slots = max_slots.max(entries.len());
            per_fn.push((fn_id, entries));
        }
        if !ok || max_slots == 0 || max_slots > MAX_SCALAR_FIELDS {
            continue;
        }
        let mut slot_tys: Vec<Option<String>> = vec![None; max_slots];
        for (_, entries) in &per_fn {
            for (slot_idx, (ty, _)) in entries.iter().enumerate() {
                match &slot_tys[slot_idx] {
                    None => slot_tys[slot_idx] = Some(ty.clone()),
                    Some(existing) if existing == ty => {}
                    Some(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }
        let slot_tys: Vec<String> = slot_tys
            .into_iter()
            .map(|ty| ty.expect("max_slots derived from non-empty entries"))
            .collect();
        for (fn_id, entries) in per_fn {
            let paths = entries.into_iter().map(|(_, path)| path).collect();
            result.insert(
                (fn_id, pos),
                ScalarParam {
                    paths,
                    slot_tys: slot_tys.clone(),
                },
            );
        }
    }

    result
}

struct DemandWalk<'a> {
    module: &'a CheckedModule,
    fn_id: usize,
    arity: usize,
    comp_set: &'a BTreeSet<usize>,
    has_fn_param: &'a BTreeSet<usize>,
    candidate_positions: &'a BTreeSet<usize>,
    local_to_pos: &'a BTreeMap<usize, usize>,
    demanded: &'a mut BTreeMap<(usize, usize), BTreeSet<Vec<usize>>>,
    invalid_positions: &'a mut BTreeSet<usize>,
}

impl DemandWalk<'_> {
    fn walk(&mut self, expr: &TypedExpr) {
        // Complete scalar field projection chain on a candidate parameter.
        if let Some((local_id, path)) = field_chain_root(expr)
            && let Some(&pos) = self.local_to_pos.get(&local_id)
        {
            if !self.invalid_positions.contains(&pos) {
                let param_ty = self.module.functions[self.fn_id].parameters[pos].ty.clone();
                if record_field_path_type(param_ty, &path, self.module)
                    .is_some_and(|leaf_ty| facts::scalar(&leaf_ty, self.module))
                {
                    self.demanded
                        .entry((self.fn_id, pos))
                        .or_default()
                        .insert(path);
                } else {
                    self.invalid_positions.insert(pos);
                }
            }
            return;
        }

        // Direct saturated call to a function in `comp`: propagate callee's demanded paths
        // through decomposable record/update/local arguments instead of treating the whole
        // argument as escaping.
        let direct_call = match &expr.kind {
            TypedExprKind::Call(callee, args) if args.len() == self.arity => {
                if let TypedExprKind::Function(FunctionRef::User(callee_id)) = callee.kind {
                    Some((callee_id, args.as_slice()))
                } else {
                    None
                }
            }
            TypedExprKind::Binary(BinaryOp::Pipe, arg, callee) if self.arity == 1 => {
                if let TypedExprKind::Function(FunctionRef::User(callee_id)) = callee.kind {
                    Some((callee_id, std::slice::from_ref(arg.as_ref())))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some((callee_id, args)) = direct_call
            && self.comp_set.contains(&callee_id)
            && !self.has_fn_param.contains(&callee_id)
        {
            for (arg_pos, arg) in args.iter().enumerate() {
                if self.candidate_positions.contains(&arg_pos)
                    && !self.invalid_positions.contains(&arg_pos)
                {
                    let paths: Vec<Vec<usize>> = self
                        .demanded
                        .get(&(callee_id, arg_pos))
                        .map(|set| set.iter().cloned().collect())
                        .unwrap_or_default();
                    if can_decompose_record_paths(arg, &paths, self.module) {
                        let refs: Vec<&[usize]> = paths.iter().map(Vec::as_slice).collect();
                        self.walk_decomposed(arg, &refs);
                        continue;
                    }
                }
                self.walk(arg);
            }
            return;
        }

        // Any other bare use of a candidate parameter escapes the whole record.
        if let TypedExprKind::Local(local_id) = expr.kind
            && let Some(&pos) = self.local_to_pos.get(&local_id)
        {
            self.invalid_positions.insert(pos);
            return;
        }

        let _ = expr.try_for_each_child(&mut |child| {
            self.walk(child);
            Ok(())
        });
    }

    fn walk_decomposed(&mut self, expr: &TypedExpr, paths: &[&[usize]]) {
        if paths.is_empty() {
            return;
        }
        if paths.iter().any(|p| p.is_empty()) {
            self.walk(expr);
            return;
        }
        match &expr.kind {
            TypedExprKind::Local(local_id) => {
                if let Some(&pos) = self.local_to_pos.get(local_id)
                    && !self.invalid_positions.contains(&pos)
                {
                    let param_ty = self.module.functions[self.fn_id].parameters[pos].ty.clone();
                    for &path in paths {
                        if record_field_path_type(param_ty.clone(), path, self.module)
                            .is_some_and(|leaf_ty| facts::scalar(&leaf_ty, self.module))
                        {
                            self.demanded
                                .entry((self.fn_id, pos))
                                .or_default()
                                .insert(path.to_vec());
                        } else {
                            self.invalid_positions.insert(pos);
                        }
                    }
                }
            }
            TypedExprKind::Static(_) => {}
            TypedExprKind::Record(fields) => {
                let mut needed_by_field: BTreeMap<usize, Vec<&[usize]>> = BTreeMap::new();
                for &path in paths {
                    needed_by_field.entry(path[0]).or_default().push(&path[1..]);
                }
                for (idx, field_expr) in fields {
                    if let Some(sub) = needed_by_field.get(idx) {
                        self.walk_decomposed(field_expr, sub);
                    }
                }
            }
            TypedExprKind::RecordUpdate { base, fields } => {
                let mut updated: BTreeSet<usize> = BTreeSet::new();
                let mut needed_by_field: BTreeMap<usize, Vec<&[usize]>> = BTreeMap::new();
                for (idx, _) in fields {
                    updated.insert(*idx);
                }
                let mut base_paths: Vec<&[usize]> = Vec::new();
                for &path in paths {
                    if updated.contains(&path[0]) {
                        needed_by_field.entry(path[0]).or_default().push(&path[1..]);
                    } else {
                        base_paths.push(path);
                    }
                }
                if !base_paths.is_empty() {
                    self.walk_decomposed(base, &base_paths);
                }
                for (idx, field_expr) in fields {
                    if let Some(sub) = needed_by_field.get(idx) {
                        self.walk_decomposed(field_expr, sub);
                    }
                }
            }
            _ => self.walk(expr),
        }
    }
}

/// Zero literal for an LLVM scalar type (`facts::scalar`).
pub(in crate::llvm) fn zero_scalar_literal(llvm_ty: &str) -> &'static str {
    match llvm_ty {
        "float" | "double" | "half" | "fp128" => "0.0",
        "ptr" => "null",
        _ if llvm_ty.starts_with('{') || llvm_ty.starts_with('[') || llvm_ty.starts_with('%') => {
            "zeroinitializer"
        }
        _ => "0",
    }
}
