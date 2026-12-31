use super::drop_plan::Owned;
use super::*;

const INLINE_STACK_CAP: usize = 64;

/// How a recursive union's heap node is laid out and traversed (PM18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeLayout {
    /// Generic `{ ptr next, ptr drop_fn, ptr clone_fn, i32 tag, payload }` node used for mutually
    /// recursive unions, unions reaching deferred `Rc`/`Arc`, dynamic-length recursive collections,
    /// or nodes with more inline recursive children than the inline stack holds.
    Generic,
    /// Headerless `{ i32 tag, payload }` node for a self-contained single recursive union.
    HeaderlessTagged { max_children: usize },
    /// Headerless, tagless `{ payload }` node for a 2-case self-contained single recursive union
    /// whose nullary case uses the null pointer (`!user_drop`, `cases.len() == 2`).
    HeaderlessTagless {
        payload_case: usize,
        max_children: usize,
    },
}

/// Active worklist context while emitting a recursive drop helper.
pub(super) enum DropPending {
    /// Generic heterogeneous `%pending` worklist of `%tz.rec.header` nodes.
    Generic(String),
    /// Headerless single-type iterative drop collecting direct `target` children of the current node.
    SelfOnly {
        target: Type,
        collector: DropCollector,
    },
}

pub(super) enum DropCollector {
    /// `max_children == 1`: single `ptr` slot holding the next child (or null).
    Single(String),
    /// `max_children == 2`: two scalar `ptr` slots promoted to registers by SROA.
    Pair { first: String, second: String },
    /// `3 <= max_children <= INLINE_STACK_CAP`: fixed array buffer plus element count slot.
    Many {
        buf: String,
        count: String,
        capacity: usize,
    },
}

/// Active worklist context while emitting a recursive clone helper.
pub(super) enum ClonePending {
    /// Generic heterogeneous `%pending` worklist of `%tz.rec.header` nodes.
    Generic(String),
    /// Headerless single-type iterative clone enqueuing `(dst, src)` pairs for `target`.
    SelfOnly {
        target: Type,
        worklist: CloneWorklist,
    },
}

#[derive(Clone)]
pub(super) enum CloneWorklist {
    /// `max_children == 1`: single `(next_dst, next_src)` slot pair.
    Single { next_dst: String, next_src: String },
    /// `max_children >= 2`: inline stack arrays overflowing into uninitialized destination nodes.
    Multi {
        stack_dst: String,
        stack_src: String,
        sp: String,
        spill: String,
    },
}

pub(super) fn node_type(ty: &Type, module: &CheckedModule) -> String {
    format!("%\"tz.rec.node.{}\"", canonical_type(ty, module))
}

fn action(ty: &Type, module: &CheckedModule, operation: &str) -> String {
    format!("@\"tz.{operation}.rec.{}\"", canonical_type(ty, module))
}

pub(super) fn empty_case(ty: &Type, module: &CheckedModule) -> Option<usize> {
    let Type::Union(id, _) = ty else {
        unreachable!()
    };
    // Every value of a Drop union owns a node, so null only marks moved-out storage (B07).
    if module.unions[*id].user_drop {
        return None;
    }
    module.unions[*id]
        .cases
        .iter()
        .position(|(_, payload)| payload.is_none())
}

/// Counts inline occurrences of `root_id` inside `ty`, returning `None` if `ty` reaches another
/// recursive union, a deferred shared pointer (`Rc`/`Arc` reaching recursion), or a dynamic-length
/// collection of a recursive type (requiring per-child `next` links in the generic header).
fn inline_self_children(ty: &Type, root_id: &Type, module: &CheckedModule) -> Option<usize> {
    let types = module.types();
    match ty {
        Type::Union(..) if types.recursive(ty) => {
            if codegen_identity(ty) == *root_id {
                Some(1)
            } else {
                None
            }
        }
        Type::Shared(inner, _) | Type::Array(inner) | Type::List(inner) | Type::Vec(inner) => {
            if inner.reaches_recursive(&types) {
                None
            } else {
                Some(0)
            }
        }
        Type::FixedArray(inner, _) => {
            let per_element = inline_self_children(inner, root_id, module)?;
            per_element.checked_mul(fixed_length(ty))
        }
        Type::Record(id, arguments) => {
            let mut total = 0usize;
            for field in types.record_fields(*id, arguments) {
                total = total.checked_add(inline_self_children(&field, root_id, module)?)?;
            }
            Some(total)
        }
        Type::Tuple(elements) => {
            let mut total = 0usize;
            for element in elements {
                total = total.checked_add(inline_self_children(element, root_id, module)?)?;
            }
            Some(total)
        }
        Type::Union(id, arguments) => {
            let mut maximum = 0usize;
            for payload in types.union_payloads(*id, arguments).into_iter().flatten() {
                maximum = maximum.max(inline_self_children(&payload, root_id, module)?);
            }
            Some(maximum)
        }
        _ => Some(0),
    }
}

fn is_concrete(ty: &Type) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            Type::Variable(_)
            | Type::Infer(_)
            | Type::Partial(_)
            | Type::Error
            | Type::Application(..) => return false,
            Type::Record(_, args) | Type::Union(_, args) => pending.extend(args.iter()),
            Type::Array(inner)
            | Type::ArrayView(inner)
            | Type::List(inner)
            | Type::Vec(inner)
            | Type::Once(inner)
            | Type::Reference(inner, _)
            | Type::Shared(inner, _) => pending.push(inner),
            Type::FixedPoint(_, scale) => pending.push(scale),
            Type::FixedArray(element, length) => {
                pending.push(element);
                pending.push(length);
            }
            Type::Tuple(elements) => pending.extend(elements.iter()),
            Type::Function(parameters, result) => {
                pending.extend(parameters.iter());
                pending.push(result);
            }
            _ => {}
        }
    }
    true
}

/// Records every recursive union reachable through stored (non-reference, owned/shared) components
/// of `root`, excluding `exclude` itself when walking a recursive union's own payloads.
fn collect_stored_recursive_unions(
    root: &Type,
    exclude: Option<&Type>,
    module: &CheckedModule,
    out: &mut BTreeSet<Type>,
) {
    let types = module.types();
    let mut visited = BTreeSet::new();
    let mut pending = vec![root.clone()];
    while let Some(ty) = pending.pop() {
        if !visited.insert(ty.clone()) {
            continue;
        }
        match &ty {
            Type::Union(id, args) => {
                if types.recursive(&ty) {
                    let identity = codegen_identity(&ty);
                    if exclude.is_none_or(|owner| *owner != identity) {
                        out.insert(identity);
                    }
                }
                pending.extend(types.union_payloads(*id, args).into_iter().flatten());
            }
            Type::Record(id, args) => {
                pending.extend(types.record_fields(*id, args));
            }
            Type::Tuple(elements) => pending.extend(elements.iter().cloned()),
            Type::Array(inner)
            | Type::List(inner)
            | Type::Vec(inner)
            | Type::FixedArray(inner, _) => pending.push((**inner).clone()),
            Type::Shared(inner, kind) if !kind.weak() => pending.push((**inner).clone()),
            _ => {}
        }
    }
}

/// Returns the set of recursive union codegen identities in `module` that are stored inside
/// another recursive union or a deferred `Rc`/`Arc` block. Those types can be dropped while
/// `DropPending::Generic` is active and therefore retain `NodeLayout::Generic` to preserve
/// exact LIFO destructor ordering across interacting types.
fn generic_recursive_children(module: &CheckedModule) -> &BTreeSet<Type> {
    module.generic_recursive_children.get_or_init(|| {
        let types = module.types();
        let mut seen = BTreeSet::new();
        let mut worklist = Vec::new();
        let push = |ty: &Type, seen: &mut BTreeSet<Type>, worklist: &mut Vec<Type>| {
            if is_concrete(ty) && seen.insert(ty.clone()) {
                worklist.push(ty.clone());
            }
        };
        for (id, union) in module.unions.iter().enumerate() {
            if union.parameters.is_empty() {
                push(&Type::Union(id, Box::new([])), &mut seen, &mut worklist);
            }
        }
        for (id, record) in module.records.iter().enumerate() {
            if record.parameters.is_empty() {
                push(&Type::Record(id, Box::new([])), &mut seen, &mut worklist);
            }
        }
        for ty in module
            .user_drops
            .keys()
            .chain(module.vtables.keys().map(|(_, ty)| ty))
        {
            push(ty, &mut seen, &mut worklist);
        }
        for function in &module.functions {
            for ty in function
                .signature
                .parameters
                .iter()
                .chain([&function.signature.result])
                .chain(function.parameters.iter().map(|local| &local.ty))
            {
                push(ty, &mut seen, &mut worklist);
            }
            let mut exprs = vec![&function.body];
            while let Some(expr) = exprs.pop() {
                push(&expr.ty, &mut seen, &mut worklist);
                exprs.extend(expr.children());
            }
        }
        for data in module.statics.values() {
            let mut exprs = vec![&data.value];
            while let Some(expr) = exprs.pop() {
                push(&expr.ty, &mut seen, &mut worklist);
                exprs.extend(expr.children());
            }
        }

        let mut carriers_union = Vec::new();
        let mut carriers_shared = Vec::new();
        while let Some(ty) = worklist.pop() {
            match &ty {
                Type::Union(id, args) => {
                    if types.recursive(&ty) {
                        carriers_union.push(ty.clone());
                    }
                    for arg in args {
                        push(arg, &mut seen, &mut worklist);
                    }
                    for payload in types.union_payloads(*id, args).into_iter().flatten() {
                        push(&payload, &mut seen, &mut worklist);
                    }
                }
                Type::Record(id, args) => {
                    for arg in args {
                        push(arg, &mut seen, &mut worklist);
                    }
                    for field in types.record_fields(*id, args) {
                        push(&field, &mut seen, &mut worklist);
                    }
                }
                Type::Shared(inner, kind) => {
                    if !kind.weak() && inner.reaches_recursive(&types) {
                        carriers_shared.push((**inner).clone());
                    }
                    push(inner, &mut seen, &mut worklist);
                }
                Type::Array(inner)
                | Type::ArrayView(inner)
                | Type::List(inner)
                | Type::Vec(inner)
                | Type::Once(inner)
                | Type::Reference(inner, _)
                | Type::FixedArray(inner, _) => push(inner, &mut seen, &mut worklist),
                Type::Tuple(elements) => {
                    for element in elements {
                        push(element, &mut seen, &mut worklist);
                    }
                }
                Type::Function(parameters, result) => {
                    for parameter in parameters.iter() {
                        push(parameter, &mut seen, &mut worklist);
                    }
                    push(result, &mut seen, &mut worklist);
                }
                _ => {}
            }
        }

        let mut out = BTreeSet::new();
        for union_ty in carriers_union {
            let Type::Union(id, args) = &union_ty else {
                unreachable!()
            };
            let owner = codegen_identity(&union_ty);
            for payload in types.union_payloads(*id, args).into_iter().flatten() {
                collect_stored_recursive_unions(&payload, Some(&owner), module, &mut out);
            }
        }
        for shared_inner in carriers_shared {
            collect_stored_recursive_unions(&shared_inner, None, module, &mut out);
        }
        out
    })
}

pub(super) fn node_layout(ty: &Type, module: &CheckedModule) -> NodeLayout {
    let Type::Union(id, arguments) = ty else {
        unreachable!("only recursive unions have node layouts")
    };
    let root_id = codegen_identity(ty);
    if generic_recursive_children(module).contains(&root_id) {
        return NodeLayout::Generic;
    }
    let mut max_children = 0usize;
    for payload in module
        .types()
        .union_payloads(*id, arguments)
        .into_iter()
        .flatten()
    {
        let Some(count) = inline_self_children(&payload, &root_id, module) else {
            return NodeLayout::Generic;
        };
        max_children = max_children.max(count);
    }
    if max_children == 0 || max_children > INLINE_STACK_CAP {
        return NodeLayout::Generic;
    }
    if let Some(empty_idx) = empty_case(ty, module)
        && module.unions[*id].cases.len() == 2
    {
        return NodeLayout::HeaderlessTagless {
            payload_case: 1 - empty_idx,
            max_children,
        };
    }
    NodeLayout::HeaderlessTagged { max_children }
}

pub(super) fn has_node_tag(ty: &Type, module: &CheckedModule) -> bool {
    !matches!(
        node_layout(ty, module),
        NodeLayout::HeaderlessTagless { .. }
    )
}

pub(super) fn node_definition(ty: &Type, module: &CheckedModule) -> String {
    let region = layout::node_region(ty, module);
    match node_layout(ty, module) {
        NodeLayout::Generic => format!("{{ ptr, ptr, ptr, i32, {region} }}"),
        NodeLayout::HeaderlessTagged { .. } => format!("{{ i32, {region} }}"),
        NodeLayout::HeaderlessTagless { .. } => format!("{{ {region} }}"),
    }
}

fn node_alloc_size(ty: &Type, module: &CheckedModule) -> String {
    format!(
        "ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)",
        node_type(ty, module)
    )
}

/// Exact `(size, align)` in bytes of a headerless, non-`user_drop` recursive union node on the
/// active target when its layout is free of host-specific wide-alignment ambiguity. Used by PM41
/// (FP-E03) for cross-union cell reuse and by PM42 (FP-L02) for `@tz.free.sized` size-class proof.
pub(super) fn node_exact_size_align(
    ty: &Type,
    module: &CheckedModule,
    wasm32: bool,
) -> Option<(usize, usize)> {
    let Type::Union(id, arguments) = ty else {
        return None;
    };
    if module.unions[*id].user_drop {
        return None;
    }
    let layout = node_layout(ty, module);
    if !matches!(
        layout,
        NodeLayout::HeaderlessTagged { .. } | NodeLayout::HeaderlessTagless { .. }
    ) {
        return None;
    }
    let (region_size, region_align) = match union_layout(*id, arguments, module) {
        UnionLayout::Enum => (1, 1),
        UnionLayout::Common(payload) => {
            let full = layout::target_storage_layout(&payload, module, wasm32);
            let exact = layout::exact_memcpy_size(&payload, module, wasm32)?;
            if full.0 != exact {
                return None;
            }
            full
        }
        UnionLayout::General { unit, units } => (unit.checked_mul(units)?, unit),
        UnionLayout::Niche { .. } | UnionLayout::TagInPadding { .. } => return None,
    };
    if region_size == 0 {
        return None;
    }
    match layout {
        NodeLayout::HeaderlessTagless { .. } => Some((region_size, region_align)),
        NodeLayout::HeaderlessTagged { .. } => {
            let offset = 4usize.next_multiple_of(region_align);
            let align = 4usize.max(region_align);
            let size = (offset + region_size).next_multiple_of(align);
            Some((size, align))
        }
        NodeLayout::Generic => None,
    }
}

/// Symbol name for a PR85 outlined value drop helper (`@"tz.drop.val.<canonical_type>"`).
pub(super) fn value_drop_symbol(ty: &Type, module: &CheckedModule) -> String {
    format!("@\"tz.drop.val.{}\"", canonical_type(ty, module))
}

/// Symbol name for a PR85 outlined value clone helper (`@"tz.clone.val.<canonical_type>"`).
pub(super) fn value_clone_symbol(ty: &Type, module: &CheckedModule) -> String {
    format!("@\"tz.clone.val.{}\"", canonical_type(ty, module))
}

fn emit_value_drop_helper(
    ty: &Type,
    module: &CheckedModule,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
) -> String {
    let mut emitter = FunctionEmitter::new(
        module,
        &module.functions[0],
        0,
        builtins,
        intrinsics,
        globals,
        specializations,
    );
    emitter.outlined_drop_root = Some(ty.clone());
    let types = module.types();
    match ty {
        Type::Record(id, args)
            if emitter.packed_layout(ty).is_none()
                && ty.objc_weak_target(&types).is_none()
                && !ty.is_objc_block(&types) =>
        {
            let rec_ty = emitter.ty(ty);
            if let Some(flag_slot) = drop_flag(ty, module) {
                let flag_ptr = emitter.value(format!(
                    "getelementptr inbounds {rec_ty}, ptr %val, i32 0, i32 {flag_slot}"
                ));
                let stored = emitter.value(format!("load i8, ptr {flag_ptr}"));
                let live = emitter.value(format!("icmp ne i8 {stored}, 0"));
                let call_blk = emitter.label();
                let join_blk = emitter.label();
                emitter.branch(&live, &call_blk, &join_blk);
                emitter.begin(&call_blk);
                let drop_id = match emitter.globals.user_drops.get(ty) {
                    Some(id) => *id,
                    None => emitter.globals.user_drops[&codegen_identity(ty)],
                };
                let drop_fn = &module.functions[drop_id];
                emitter.instruction(format!(
                    "call fastcc {} @tz.fn.{}(ptr %val)",
                    llvm_type(&drop_fn.signature.result, module),
                    emitter.globals.function_name(drop_id)
                ));
                emitter.jump(&join_blk);
                emitter.begin(&join_blk);
            }
            let fields = types.record_fields(*id, args);
            for (index, field) in fields.iter().enumerate() {
                if field.needs_drop(&types) {
                    let slot = emitter.field_slot(ty, index);
                    let ptr = emitter.value(format!(
                        "getelementptr inbounds {rec_ty}, ptr %val, i32 0, i32 {slot}"
                    ));
                    if emitter.can_outline_drop(field) {
                        emitter.call_drop_helper(field, &ptr);
                    } else {
                        let loaded =
                            emitter.value(format!("load {}, ptr {ptr}", emitter.ty(field)));
                        emitter.drop_value(field, &loaded);
                    }
                }
            }
        }
        Type::Tuple(elements) => {
            let tup_ty = emitter.ty(ty);
            for (index, elem) in elements.iter().enumerate() {
                if elem.needs_drop(&types) {
                    let ptr = emitter.value(format!(
                        "getelementptr inbounds {tup_ty}, ptr %val, i32 0, i32 {index}"
                    ));
                    if emitter.can_outline_drop(elem) {
                        emitter.call_drop_helper(elem, &ptr);
                    } else {
                        let loaded = emitter.value(format!("load {}, ptr {ptr}", emitter.ty(elem)));
                        emitter.drop_value(elem, &loaded);
                    }
                }
            }
        }
        Type::FixedArray(element, _) if element.needs_drop(&types) => {
            emitter.array_loop(&fixed_length(ty).to_string(), |em, index| {
                let ptr = em.fixed_pointer(ty, "%val", index);
                if em.can_outline_drop(element) {
                    em.call_drop_helper(element, &ptr);
                } else {
                    let loaded = em.value(format!("load {}, ptr {ptr}", em.ty(element)));
                    em.drop_value(element, &loaded);
                }
            });
        }
        _ => {
            let loaded = emitter.value(format!("load {}, ptr %val", emitter.ty(ty)));
            emitter.drop_value(ty, &loaded);
        }
    }
    emitter.instruction("ret void");
    emitter.auxiliary(&format!("void {}(ptr %val)", value_drop_symbol(ty, module)))
}

fn emit_value_clone_helper(
    ty: &Type,
    module: &CheckedModule,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
) -> String {
    let mut emitter = FunctionEmitter::new(
        module,
        &module.functions[0],
        0,
        builtins,
        intrinsics,
        globals,
        specializations,
    );
    emitter.outlined_clone_root = Some(ty.clone());
    let loaded = emitter.value(format!("load {}, ptr %src", emitter.ty(ty)));
    let copy = emitter.clone_value(ty, &loaded);
    emitter.instruction(format!("store {} {copy}, ptr %out", emitter.ty(ty)));
    emitter.instruction("ret void");
    emitter.auxiliary(&format!(
        "void {}(ptr %out, ptr %src)",
        value_clone_symbol(ty, module)
    ))
}

pub(super) fn emit_helpers(
    module: &CheckedModule,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
) -> String {
    let mut output = String::new();
    let mut completed = BTreeSet::new();
    let mut shared_completed = BTreeSet::new();
    let mut anchor_completed = BTreeSet::new();
    let mut drop_completed = BTreeSet::new();
    let mut clone_completed = BTreeSet::new();
    loop {
        if let Some(ty) = globals
            .drop_helpers
            .iter()
            .find(|ty| !drop_completed.contains(*ty))
            .cloned()
        {
            drop_completed.insert(ty.clone());
            output.push_str(&emit_value_drop_helper(
                &ty,
                module,
                builtins,
                intrinsics,
                globals,
                specializations,
            ));
            continue;
        }
        if let Some(ty) = globals
            .clone_helpers
            .iter()
            .find(|ty| !clone_completed.contains(*ty))
            .cloned()
        {
            clone_completed.insert(ty.clone());
            output.push_str(&emit_value_clone_helper(
                &ty,
                module,
                builtins,
                intrinsics,
                globals,
                specializations,
            ));
            continue;
        }
        if let Some(anchored) = globals
            .anchor_types
            .iter()
            .find(|ty| !anchor_completed.contains(*ty))
            .cloned()
        {
            anchor_completed.insert(anchored.clone());
            output.push_str(&super::anchor::emit_type_helpers(
                &anchored,
                module,
                builtins,
                intrinsics,
                globals,
                specializations,
            ));
            continue;
        }
        // Dropping a shared value can reach recursive nodes and the reverse, so both kinds of
        // helper are emitted until neither set grows (C10).
        if let Some(shared) = globals
            .shared_types
            .iter()
            .find(|shared| !shared_completed.contains(*shared))
            .cloned()
        {
            shared_completed.insert(shared.clone());
            output.push_str(&super::shared::emit_action(
                &shared.0,
                shared.1,
                module,
                builtins,
                intrinsics,
                globals,
                specializations,
            ));
            continue;
        }
        let Some(ty) = globals
            .recursive_types
            .iter()
            .find(|ty| !completed.contains(*ty))
            .cloned()
        else {
            break;
        };
        completed.insert(ty.clone());
        let function = &module.functions[0];
        let Type::Union(id, arguments) = &ty else {
            unreachable!()
        };
        let payloads: Vec<_> = module
            .types()
            .union_payloads(*id, arguments)
            .into_iter()
            .enumerate()
            .filter_map(|(index, ty)| ty.map(|ty| (index, ty)))
            .collect();
        match node_layout(&ty, module) {
            NodeLayout::Generic => {
                emit_generic_helpers(
                    &ty,
                    *id,
                    &payloads,
                    module,
                    function,
                    builtins,
                    intrinsics,
                    globals,
                    specializations,
                    &mut output,
                );
            }
            NodeLayout::HeaderlessTagged { max_children } => {
                emit_headerless_drop(
                    &ty,
                    *id,
                    false,
                    max_children,
                    &payloads,
                    module,
                    function,
                    builtins,
                    intrinsics,
                    globals,
                    specializations,
                    &mut output,
                );
                if ty.can_capture(&module.types()) {
                    emit_headerless_clone(
                        &ty,
                        false,
                        max_children,
                        &payloads,
                        module,
                        function,
                        builtins,
                        intrinsics,
                        globals,
                        specializations,
                        &mut output,
                    );
                }
            }
            NodeLayout::HeaderlessTagless { max_children, .. } => {
                emit_headerless_drop(
                    &ty,
                    *id,
                    true,
                    max_children,
                    &payloads,
                    module,
                    function,
                    builtins,
                    intrinsics,
                    globals,
                    specializations,
                    &mut output,
                );
                if ty.can_capture(&module.types()) {
                    emit_headerless_clone(
                        &ty,
                        true,
                        max_children,
                        &payloads,
                        module,
                        function,
                        builtins,
                        intrinsics,
                        globals,
                        specializations,
                        &mut output,
                    );
                }
            }
        }
    }
    output
}

#[allow(clippy::too_many_arguments)]
fn emit_generic_helpers(
    ty: &Type,
    id: usize,
    payloads: &[(usize, Type)],
    module: &CheckedModule,
    function: &CheckedFunction,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
    output: &mut String,
) {
    let mut drop = FunctionEmitter::new(
        module,
        function,
        0,
        builtins,
        intrinsics,
        globals,
        specializations,
    );
    drop.drop_pending = Some(DropPending::Generic("%pending".into()));
    // The user drop runs once per node, before the node's children are queued (B07 D8).
    let node = if module.unions[id].user_drop {
        drop.call_user_drop(ty, "%node")
    } else {
        "%node".to_owned()
    };
    let cases: Vec<_> = payloads
        .iter()
        .filter(|(_, ty)| ty.needs_drop(&module.types()))
        .cloned()
        .collect();
    let (labels, done) = drop.case_switch(ty, &node, &cases);
    for ((_, payload), label) in cases.iter().zip(labels) {
        drop.begin(&label);
        let pointer = drop.recursive_payload(ty, &node);
        let value = drop.value(format!("load {}, ptr {pointer}", drop.ty(payload)));
        drop.drop_value(payload, &value);
        drop.jump(&done);
    }
    drop.begin(&done);
    drop.instruction(format!("call void @tz.free(ptr {node})"));
    drop.instruction("ret void");
    let drop_name = action(ty, module, "drop");
    output.push_str(&drop.auxiliary(&format!("void {drop_name}(ptr %node, ptr %pending)")));
    if ty.can_capture(&module.types()) {
        let mut create = FunctionEmitter::new(
            module,
            function,
            0,
            builtins,
            intrinsics,
            globals,
            specializations,
        );
        let node = create.value(format!(
            "call ptr @tz.alloc(i64 {})",
            node_alloc_size(ty, module)
        ));
        let head = create.value("load ptr, ptr %pending");
        create.recursive_header(
            ty,
            &node,
            &head,
            &action(ty, module, "clone.step"),
            "%source",
        );
        create.instruction(format!("store ptr {node}, ptr %pending"));
        create.instruction(format!("ret ptr {node}"));
        output.push_str(&create.auxiliary(&format!(
            "ptr {}(ptr %source, ptr %pending)",
            action(ty, module, "clone.new")
        )));
        let mut clone = FunctionEmitter::new(
            module,
            function,
            0,
            builtins,
            intrinsics,
            globals,
            specializations,
        );
        clone.clone_pending = Some(ClonePending::Generic("%pending".into()));
        let source_tag = clone.recursive_tag(ty, "%source");
        let destination_tag = clone.value(format!(
            "getelementptr inbounds {}, ptr %node, i32 0, i32 3",
            node_type(ty, module)
        ));
        clone.instruction(format!("store i32 {source_tag}, ptr {destination_tag}"));
        let (labels, done) = clone.case_switch(ty, "%source", payloads);
        for ((_, payload), label) in payloads.iter().zip(labels) {
            clone.begin(&label);
            let source = clone.recursive_payload(ty, "%source");
            let value = clone.value(format!("load {}, ptr {source}", clone.ty(payload)));
            let value = clone.clone_value(payload, &value);
            let target = clone.recursive_payload(ty, "%node");
            clone.instruction(format!("store {} {value}, ptr {target}", clone.ty(payload)));
            clone.jump(&done);
        }
        clone.begin(&done);
        clone.recursive_header(
            ty,
            "%node",
            "null",
            &drop_name,
            &action(ty, module, "clone.new"),
        );
        clone.instruction("ret void");
        output.push_str(&clone.auxiliary(&format!(
            "void {}(ptr %node, ptr %source, ptr %pending)",
            action(ty, module, "clone.step")
        )));
    }
}

/// Emits the payload-visiting step of a headerless drop loop: runs `user_drop` once if present,
/// drops non-recursive fields, and collects direct self-recursive child pointers via `collector`.
fn emit_headerless_drop_visit(
    drop: &mut FunctionEmitter<'_, '_>,
    ty: &Type,
    id: usize,
    tagless: bool,
    payloads: &[(usize, Type)],
    cur: &str,
    collector: DropCollector,
) -> (String, DropCollector) {
    let module = drop.module;
    // The user drop runs once per node, before the node's children are extracted/freed (B07 D8).
    let node = if module.unions[id].user_drop {
        drop.call_user_drop(ty, cur)
    } else {
        cur.to_owned()
    };

    match &collector {
        DropCollector::Single(next_slot) => {
            drop.instruction(format!("store ptr null, ptr {next_slot}"));
        }
        DropCollector::Pair { first, second } => {
            drop.instruction(format!("store ptr null, ptr {first}"));
            drop.instruction(format!("store ptr null, ptr {second}"));
        }
        DropCollector::Many { count, .. } => {
            drop.instruction(format!("store i64 0, ptr {count}"));
        }
    }

    drop.drop_pending = Some(DropPending::SelfOnly {
        target: codegen_identity(ty),
        collector,
    });

    if tagless {
        let (_, payload) = &payloads[0];
        let pointer = drop.recursive_payload(ty, &node);
        let value = drop.value(format!("load {}, ptr {pointer}", drop.ty(payload)));
        drop.drop_value(payload, &value);
    } else {
        let cases: Vec<_> = payloads
            .iter()
            .filter(|(_, payload)| payload.needs_drop(&module.types()))
            .cloned()
            .collect();
        let tag = drop.value(format!("load i32, ptr {node}"));
        let labels: Vec<_> = cases.iter().map(|_| drop.label()).collect();
        let after_payload = drop.label();
        drop.instruction(format!("switch i32 {tag}, label %{after_payload} ["));
        for ((case_idx, _), label) in cases.iter().zip(&labels) {
            drop.instruction(format!("  i32 {case_idx}, label %{label}"));
        }
        drop.instruction("]");
        for ((_, payload), label) in cases.iter().zip(labels) {
            drop.begin(&label);
            let pointer = drop.recursive_payload(ty, &node);
            let value = drop.value(format!("load {}, ptr {pointer}", drop.ty(payload)));
            drop.drop_value(payload, &value);
            drop.jump(&after_payload);
        }
        drop.begin(&after_payload);
    }

    let Some(DropPending::SelfOnly { collector, .. }) = drop.drop_pending.take() else {
        unreachable!()
    };
    (node, collector)
}

/// PM42 (FP-L02 / FP-L05): returns the exact `small` allocator size class (`0..=15`, for
/// `1..=256` B cells) when `globals.inline_small_allocator` is active and `ty` is a headerless,
/// non-`user_drop` recursive union whose exact node size is statically guaranteed to match every
/// cell that can ever inhabit a value of `ty` (including PM41 cross-union reuse).
fn small_node_class(ty: &Type, module: &CheckedModule, globals: &Globals) -> Option<usize> {
    if !globals.inline_small_allocator {
        return None;
    }
    let (size, _) = node_exact_size_align(ty, module, false)?;
    (1..=256).contains(&size).then_some((size - 1) >> 4)
}

struct FreeBatch {
    head_slot: String,
    tail_slot: String,
    count_slot: String,
    class_index: usize,
}

impl FreeBatch {
    fn new(drop: &mut FunctionEmitter<'_, '_>, class_index: usize) -> Self {
        let head_slot = drop.fresh();
        let tail_slot = drop.fresh();
        let count_slot = drop.fresh();
        drop.allocas.push(format!("{head_slot} = alloca ptr"));
        drop.allocas.push(format!("{tail_slot} = alloca ptr"));
        drop.allocas.push(format!("{count_slot} = alloca i64"));
        Self {
            head_slot,
            tail_slot,
            count_slot,
            class_index,
        }
    }

    fn init(&self, drop: &mut FunctionEmitter<'_, '_>) {
        drop.instruction(format!("store ptr null, ptr {}", self.head_slot));
        drop.instruction(format!("store ptr null, ptr {}", self.tail_slot));
        drop.instruction(format!("store i64 0, ptr {}", self.count_slot));
    }

    fn push(&self, drop: &mut FunctionEmitter<'_, '_>, node: &str) {
        let old_head = drop.value(format!("load ptr, ptr {}", self.head_slot));
        drop.instruction(format!("store ptr {old_head}, ptr {node}"));
        drop.instruction(format!("store ptr {node}, ptr {}", self.head_slot));
        let old_tail = drop.value(format!("load ptr, ptr {}", self.tail_slot));
        let was_empty = drop.value(format!("icmp eq ptr {old_tail}, null"));
        let new_tail = drop.value(format!("select i1 {was_empty}, ptr {node}, ptr {old_tail}"));
        drop.instruction(format!("store ptr {new_tail}, ptr {}", self.tail_slot));
        let old_cnt = drop.value(format!("load i64, ptr {}", self.count_slot));
        let new_cnt = drop.value(format!("add nuw nsw i64 {old_cnt}, 1"));
        drop.instruction(format!("store i64 {new_cnt}, ptr {}", self.count_slot));
    }

    fn flush(&self, drop: &mut FunctionEmitter<'_, '_>) {
        let h = drop.value(format!("load ptr, ptr {}", self.head_slot));
        let t = drop.value(format!("load ptr, ptr {}", self.tail_slot));
        let c = drop.value(format!("load i64, ptr {}", self.count_slot));
        drop.instruction(format!(
            "call void @tz.free.batch(ptr {h}, ptr {t}, i64 {c}, i64 {})",
            self.class_index
        ));
    }
}

fn emit_free_node_or_batch(
    drop: &mut FunctionEmitter<'_, '_>,
    node: &str,
    batch: Option<&FreeBatch>,
    sized_class: Option<usize>,
) {
    if let Some(batch) = batch {
        batch.push(drop, node);
    } else if let Some(cls) = sized_class {
        drop.instruction(format!("call void @tz.free.sized(ptr {node}, i64 {cls})"));
    } else {
        drop.instruction(format!("call void @tz.free(ptr {node})"));
    }
}

/// Emits a constant-stack iterative drop loop for a headerless single self-recursive union (PM18).
/// Uses pointer-chasing for `max_children == 1`, a zero-stack-frame fast path paired with a
/// `[64 x ptr]` + dead-parent spill worker for `max_children == 2`, and the general `[64 x ptr]`
/// + dead-parent spill loop for `max_children >= 3`.
#[allow(clippy::too_many_arguments)]
fn emit_headerless_drop(
    ty: &Type,
    id: usize,
    tagless: bool,
    max_children: usize,
    payloads: &[(usize, Type)],
    module: &CheckedModule,
    function: &CheckedFunction,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
    output: &mut String,
) {
    let sized_class = small_node_class(ty, module, globals);
    if max_children == 2 {
        let deep_name = action(ty, module, "drop.deep");

        // Fast entry: zero `[64 x ptr]` stack allocation so leaves, moved-out shells, and
        // single-child chains inline and free in place without a 512 B frame.
        let mut fast = FunctionEmitter::new(
            module,
            function,
            0,
            builtins,
            intrinsics,
            globals,
            specializations,
        );
        let cur_slot = fast.fresh();
        let first = fast.fresh();
        let second = fast.fresh();
        fast.allocas.push(format!("{cur_slot} = alloca ptr"));
        fast.allocas.push(format!("{first} = alloca ptr"));
        fast.allocas.push(format!("{second} = alloca ptr"));

        let root_null = fast.value("icmp eq ptr %root, null");
        let start = fast.label();
        let loop_lbl = fast.label();
        let done = fast.label();
        fast.branch(&root_null, &done, &start);

        fast.begin(&start);
        fast.instruction(format!("store ptr %root, ptr {cur_slot}"));
        fast.jump(&loop_lbl);

        fast.begin(&loop_lbl);
        let cur = fast.value(format!("load ptr, ptr {cur_slot}"));
        let (node, collector) = emit_headerless_drop_visit(
            &mut fast,
            ty,
            id,
            tagless,
            payloads,
            &cur,
            DropCollector::Pair { first, second },
        );
        let DropCollector::Pair { first, second } = collector else {
            unreachable!()
        };
        let free_done = fast.label();
        let has_one = fast.label();
        let chase_only = fast.label();
        let fork_deep = fast.label();

        let c0 = fast.value(format!("load ptr, ptr {first}"));
        let c0_null = fast.value(format!("icmp eq ptr {c0}, null"));
        fast.branch(&c0_null, &free_done, &has_one);

        fast.begin(&free_done);
        emit_free_node_or_batch(&mut fast, &node, None, sized_class);
        fast.jump(&done);

        fast.begin(&has_one);
        let c1 = fast.value(format!("load ptr, ptr {second}"));
        let c1_null = fast.value(format!("icmp eq ptr {c1}, null"));
        fast.branch(&c1_null, &chase_only, &fork_deep);

        fast.begin(&chase_only);
        emit_free_node_or_batch(&mut fast, &node, None, sized_class);
        fast.instruction(format!("store ptr {c0}, ptr {cur_slot}"));
        fast.jump(&loop_lbl);

        fast.begin(&fork_deep);
        emit_free_node_or_batch(&mut fast, &node, None, sized_class);
        fast.instruction(format!("call void {deep_name}(ptr {c0}, ptr {c1})"));
        fast.jump(&done);

        fast.begin(&done);
        fast.instruction("ret void");
        let drop_name = action(ty, module, "drop");
        output.push_str(&fast.auxiliary(&format!("void {drop_name}(ptr %root)")));

        // Deep iterative worker entered at most once per tree when a node has 2 non-null children.
        let mut drop = FunctionEmitter::new(
            module,
            function,
            0,
            builtins,
            intrinsics,
            globals,
            specializations,
        );
        let batch = sized_class.map(|cls| FreeBatch::new(&mut drop, cls));
        let cur_slot = drop.fresh();
        let stack = drop.fresh();
        let sp_slot = drop.fresh();
        let spill_slot = drop.fresh();
        let first = drop.fresh();
        let second = drop.fresh();
        drop.allocas.push(format!("{cur_slot} = alloca ptr"));
        drop.allocas
            .push(format!("{stack} = alloca [{INLINE_STACK_CAP} x ptr]"));
        drop.allocas.push(format!("{sp_slot} = alloca i64"));
        drop.allocas.push(format!("{spill_slot} = alloca ptr"));
        drop.allocas.push(format!("{first} = alloca ptr"));
        drop.allocas.push(format!("{second} = alloca ptr"));

        if let Some(ref b) = batch {
            b.init(&mut drop);
        }
        let slot0 = drop.value(format!(
            "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack}, i64 0, i64 0"
        ));
        drop.instruction(format!("store ptr %pending_first, ptr {slot0}"));
        drop.instruction(format!("store i64 1, ptr {sp_slot}"));
        drop.instruction(format!("store ptr null, ptr {spill_slot}"));
        drop.instruction(format!("store ptr %initial_cur, ptr {cur_slot}"));

        let loop_lbl = drop.label();
        let done = drop.label();
        drop.jump(&loop_lbl);

        drop.begin(&loop_lbl);
        let cur = drop.value(format!("load ptr, ptr {cur_slot}"));
        let (node, collector) = emit_headerless_drop_visit(
            &mut drop,
            ty,
            id,
            tagless,
            payloads,
            &cur,
            DropCollector::Pair { first, second },
        );
        let DropCollector::Pair { first, second } = collector else {
            unreachable!()
        };
        let pop_lbl = drop.label();
        let free_and_pop = drop.label();
        let has_one = drop.label();
        let chase_only = drop.label();
        let has_two = drop.label();
        let push_inline = drop.label();
        let push_spill = drop.label();

        let c0 = drop.value(format!("load ptr, ptr {first}"));
        let c0_null = drop.value(format!("icmp eq ptr {c0}, null"));
        drop.branch(&c0_null, &free_and_pop, &has_one);

        drop.begin(&free_and_pop);
        emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
        drop.jump(&pop_lbl);

        drop.begin(&has_one);
        let c1 = drop.value(format!("load ptr, ptr {second}"));
        let c1_null = drop.value(format!("icmp eq ptr {c1}, null"));
        drop.branch(&c1_null, &chase_only, &has_two);

        drop.begin(&chase_only);
        emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
        drop.instruction(format!("store ptr {c0}, ptr {cur_slot}"));
        drop.jump(&loop_lbl);

        drop.begin(&has_two);
        let sp = drop.value(format!("load i64, ptr {sp_slot}"));
        let fits = drop.value(format!("icmp ult i64 {sp}, {INLINE_STACK_CAP}"));
        drop.branch(&fits, &push_inline, &push_spill);

        drop.begin(&push_inline);
        let dst = drop.value(format!(
            "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack}, i64 0, i64 {sp}"
        ));
        drop.instruction(format!("store ptr {c0}, ptr {dst}"));
        let sp1 = drop.value(format!("add nuw nsw i64 {sp}, 1"));
        drop.instruction(format!("store i64 {sp1}, ptr {sp_slot}"));
        emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
        drop.instruction(format!("store ptr {c1}, ptr {cur_slot}"));
        drop.jump(&loop_lbl);

        drop.begin(&push_spill);
        let old_spill = drop.value(format!("load ptr, ptr {spill_slot}"));
        drop.instruction(format!("store ptr {old_spill}, ptr {node}"));
        let node1 = drop.value(format!("getelementptr inbounds ptr, ptr {node}, i64 1"));
        drop.instruction(format!("store ptr {c0}, ptr {node1}"));
        drop.instruction(format!("store ptr {node}, ptr {spill_slot}"));
        drop.instruction(format!("store ptr {c1}, ptr {cur_slot}"));
        drop.jump(&loop_lbl);

        emit_headerless_drop_pop(
            &mut drop,
            &pop_lbl,
            &loop_lbl,
            &done,
            &cur_slot,
            &stack,
            &sp_slot,
            &spill_slot,
            None,
            2,
            batch.as_ref(),
            sized_class,
        );

        drop.begin(&done);
        if let Some(ref b) = batch {
            b.flush(&mut drop);
        }
        drop.instruction("ret void");
        output.push_str(&drop.auxiliary_with(
            &format!("void {deep_name}(ptr %pending_first, ptr %initial_cur)"),
            "nounwind noinline",
        ));
        return;
    }

    let mut drop = FunctionEmitter::new(
        module,
        function,
        0,
        builtins,
        intrinsics,
        globals,
        specializations,
    );
    let batch = sized_class.map(|cls| FreeBatch::new(&mut drop, cls));
    let cur_slot = drop.fresh();
    drop.allocas.push(format!("{cur_slot} = alloca ptr"));
    let (collector, multi_state) = if max_children == 1 {
        let next_slot = drop.fresh();
        drop.allocas.push(format!("{next_slot} = alloca ptr"));
        (DropCollector::Single(next_slot), None)
    } else {
        let stack = drop.fresh();
        drop.allocas
            .push(format!("{stack} = alloca [{INLINE_STACK_CAP} x ptr]"));
        let sp_slot = drop.fresh();
        drop.allocas.push(format!("{sp_slot} = alloca i64"));
        let spill_slot = drop.fresh();
        drop.allocas.push(format!("{spill_slot} = alloca ptr"));
        let buf = drop.fresh();
        drop.allocas
            .push(format!("{buf} = alloca [{max_children} x ptr]"));
        let count = drop.fresh();
        drop.allocas.push(format!("{count} = alloca i64"));
        let idx = drop.fresh();
        drop.allocas.push(format!("{idx} = alloca i64"));
        (
            DropCollector::Many {
                buf,
                count,
                capacity: max_children,
            },
            Some((stack, sp_slot, spill_slot, Some(idx))),
        )
    };

    if let Some(ref b) = batch {
        b.init(&mut drop);
    }
    let root_null = drop.value("icmp eq ptr %root, null");
    let start = drop.label();
    let loop_lbl = drop.label();
    let done = drop.label();
    drop.branch(&root_null, &done, &start);

    drop.begin(&start);
    drop.instruction(format!("store ptr %root, ptr {cur_slot}"));
    if let Some((_, ref sp_slot, ref spill_slot, _)) = multi_state {
        drop.instruction(format!("store i64 0, ptr {sp_slot}"));
        drop.instruction(format!("store ptr null, ptr {spill_slot}"));
    }
    drop.jump(&loop_lbl);

    drop.begin(&loop_lbl);
    let cur = drop.value(format!("load ptr, ptr {cur_slot}"));
    if max_children == 1 {
        let visit = drop.label();
        let is_null = drop.value(format!("icmp eq ptr {cur}, null"));
        drop.branch(&is_null, &done, &visit);
        drop.begin(&visit);
    }

    let (node, collector) =
        emit_headerless_drop_visit(&mut drop, ty, id, tagless, payloads, &cur, collector);

    match collector {
        DropCollector::Single(next_slot) => {
            emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
            let next = drop.value(format!("load ptr, ptr {next_slot}"));
            drop.instruction(format!("store ptr {next}, ptr {cur_slot}"));
            drop.jump(&loop_lbl);
        }
        DropCollector::Pair { .. } => unreachable!(),
        DropCollector::Many {
            buf,
            count,
            capacity,
        } => {
            let (stack, sp_slot, spill_slot, idx_slot) = multi_state.unwrap();
            let idx_slot = idx_slot.unwrap();
            let pop_lbl = drop.label();
            let free_and_pop = drop.label();
            let has_children = drop.label();
            let chase_only = drop.label();
            let defer_rest = drop.label();
            let push_inline = drop.label();
            let inline_cond = drop.label();
            let inline_body = drop.label();
            let inline_done = drop.label();
            let push_spill = drop.label();
            let spill_copy_cond = drop.label();
            let spill_copy_body = drop.label();
            let spill_pad_cond = drop.label();
            let spill_pad_body = drop.label();
            let spill_done = drop.label();

            let cnt = drop.value(format!("load i64, ptr {count}"));
            let zero = drop.value(format!("icmp eq i64 {cnt}, 0"));
            drop.branch(&zero, &free_and_pop, &has_children);

            drop.begin(&free_and_pop);
            emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
            drop.jump(&pop_lbl);

            drop.begin(&has_children);
            let deferred = drop.value(format!("sub nuw nsw i64 {cnt}, 1"));
            let tail_ptr = drop.value(format!(
                "getelementptr inbounds [{capacity} x ptr], ptr {buf}, i64 0, i64 {deferred}"
            ));
            let tail = drop.value(format!("load ptr, ptr {tail_ptr}"));
            let only_one = drop.value(format!("icmp eq i64 {deferred}, 0"));
            drop.branch(&only_one, &chase_only, &defer_rest);

            drop.begin(&chase_only);
            emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
            drop.instruction(format!("store ptr {tail}, ptr {cur_slot}"));
            drop.jump(&loop_lbl);

            drop.begin(&defer_rest);
            let cur_spill = drop.value(format!("load ptr, ptr {spill_slot}"));
            let no_spill = drop.value(format!("icmp eq ptr {cur_spill}, null"));
            let sp = drop.value(format!("load i64, ptr {sp_slot}"));
            let new_sp = drop.value(format!("add nuw nsw i64 {sp}, {deferred}"));
            let sp_fits = drop.value(format!("icmp ule i64 {new_sp}, {INLINE_STACK_CAP}"));
            let fits = drop.value(format!("and i1 {no_spill}, {sp_fits}"));
            drop.branch(&fits, &push_inline, &push_spill);

            drop.begin(&push_inline);
            drop.instruction(format!("store i64 0, ptr {idx_slot}"));
            drop.jump(&inline_cond);

            drop.begin(&inline_cond);
            let i = drop.value(format!("load i64, ptr {idx_slot}"));
            let more = drop.value(format!("icmp ult i64 {i}, {deferred}"));
            drop.branch(&more, &inline_body, &inline_done);

            drop.begin(&inline_body);
            let src_ptr = drop.value(format!(
                "getelementptr inbounds [{capacity} x ptr], ptr {buf}, i64 0, i64 {i}"
            ));
            let child = drop.value(format!("load ptr, ptr {src_ptr}"));
            let dst_idx = drop.value(format!("add nuw nsw i64 {sp}, {i}"));
            let dst_ptr = drop.value(format!(
                "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack}, i64 0, i64 {dst_idx}"
            ));
            drop.instruction(format!("store ptr {child}, ptr {dst_ptr}"));
            let i1 = drop.value(format!("add nuw nsw i64 {i}, 1"));
            drop.instruction(format!("store i64 {i1}, ptr {idx_slot}"));
            drop.jump(&inline_cond);

            drop.begin(&inline_done);
            drop.instruction(format!("store i64 {new_sp}, ptr {sp_slot}"));
            emit_free_node_or_batch(&mut drop, &node, batch.as_ref(), sized_class);
            drop.instruction(format!("store ptr {tail}, ptr {cur_slot}"));
            drop.jump(&loop_lbl);

            drop.begin(&push_spill);
            let old_spill = drop.value(format!("load ptr, ptr {spill_slot}"));
            drop.instruction(format!("store ptr {old_spill}, ptr {node}"));
            drop.instruction(format!("store i64 0, ptr {idx_slot}"));
            drop.jump(&spill_copy_cond);

            drop.begin(&spill_copy_cond);
            let ci = drop.value(format!("load i64, ptr {idx_slot}"));
            let copy_more = drop.value(format!("icmp ult i64 {ci}, {deferred}"));
            drop.branch(&copy_more, &spill_copy_body, &spill_pad_cond);

            drop.begin(&spill_copy_body);
            let src_ptr = drop.value(format!(
                "getelementptr inbounds [{capacity} x ptr], ptr {buf}, i64 0, i64 {ci}"
            ));
            let child = drop.value(format!("load ptr, ptr {src_ptr}"));
            let n_idx = drop.value(format!("add nuw nsw i64 {ci}, 1"));
            let n_ptr = drop.value(format!(
                "getelementptr inbounds ptr, ptr {node}, i64 {n_idx}"
            ));
            drop.instruction(format!("store ptr {child}, ptr {n_ptr}"));
            let ci1 = drop.value(format!("add nuw nsw i64 {ci}, 1"));
            drop.instruction(format!("store i64 {ci1}, ptr {idx_slot}"));
            drop.jump(&spill_copy_cond);

            drop.begin(&spill_pad_cond);
            let pi = drop.value(format!("load i64, ptr {idx_slot}"));
            let pad_more = drop.value(format!("icmp ult i64 {pi}, {}", capacity - 1));
            drop.branch(&pad_more, &spill_pad_body, &spill_done);

            drop.begin(&spill_pad_body);
            let n_idx = drop.value(format!("add nuw nsw i64 {pi}, 1"));
            let n_ptr = drop.value(format!(
                "getelementptr inbounds ptr, ptr {node}, i64 {n_idx}"
            ));
            drop.instruction(format!("store ptr null, ptr {n_ptr}"));
            let pi1 = drop.value(format!("add nuw nsw i64 {pi}, 1"));
            drop.instruction(format!("store i64 {pi1}, ptr {idx_slot}"));
            drop.jump(&spill_pad_cond);

            drop.begin(&spill_done);
            drop.instruction(format!("store ptr {node}, ptr {spill_slot}"));
            drop.instruction(format!("store ptr {tail}, ptr {cur_slot}"));
            drop.jump(&loop_lbl);

            emit_headerless_drop_pop(
                &mut drop,
                &pop_lbl,
                &loop_lbl,
                &done,
                &cur_slot,
                &stack,
                &sp_slot,
                &spill_slot,
                Some(&idx_slot),
                capacity,
                batch.as_ref(),
                sized_class,
            );
        }
    }

    drop.begin(&done);
    if let Some(ref b) = batch {
        b.flush(&mut drop);
    }
    drop.instruction("ret void");
    let drop_name = action(ty, module, "drop");
    output.push_str(&drop.auxiliary(&format!("void {drop_name}(ptr %root)")));
}

#[allow(clippy::too_many_arguments)]
fn emit_headerless_drop_pop(
    drop: &mut FunctionEmitter<'_, '_>,
    pop_lbl: &str,
    loop_lbl: &str,
    done: &str,
    cur_slot: &str,
    stack: &str,
    sp_slot: &str,
    spill_slot: &str,
    idx_slot: Option<&str>,
    max_children: usize,
    batch: Option<&FreeBatch>,
    sized_class: Option<usize>,
) {
    // Preserve one strict logical LIFO stack across both tiers: newer spilled cells sit above
    // the inline array, so `spill_slot` is always drained before `stack`.
    let pop_spill = drop.label();
    let check_inline = drop.label();
    let pop_inline = drop.label();

    drop.begin(pop_lbl);
    let dead = drop.value(format!("load ptr, ptr {spill_slot}"));
    let has_spill = drop.value(format!("icmp ne ptr {dead}, null"));
    drop.branch(&has_spill, &pop_spill, &check_inline);

    drop.begin(&pop_spill);
    if let Some(idx_slot) = idx_slot
        && max_children >= 3
    {
        // Multi-child spill cells keep children in push order at `dead[1..=d]` (`dead[d+1..]` null).
        // Pop the highest non-null slot `k`; leave `dead` at the head of `spill_slot` until `k == 1`
        // so nested subtrees visited from `dead[k]` spill strictly above `dead[1..k-1]`.
        let scan_loop = drop.label();
        let scan_dec = drop.label();
        let pop_found = drop.label();
        let keep_cell = drop.label();
        let free_cell = drop.label();

        drop.instruction(format!("store i64 {}, ptr {idx_slot}", max_children - 1));
        drop.jump(&scan_loop);

        drop.begin(&scan_loop);
        let k = drop.value(format!("load i64, ptr {idx_slot}"));
        let ek_ptr = drop.value(format!("getelementptr inbounds ptr, ptr {dead}, i64 {k}"));
        let ek = drop.value(format!("load ptr, ptr {ek_ptr}"));
        let found = drop.value(format!("icmp ne ptr {ek}, null"));
        drop.branch(&found, &pop_found, &scan_dec);

        drop.begin(&scan_dec);
        let k_prev = drop.value(format!("sub nuw nsw i64 {k}, 1"));
        drop.instruction(format!("store i64 {k_prev}, ptr {idx_slot}"));
        drop.jump(&scan_loop);

        drop.begin(&pop_found);
        let is_last = drop.value(format!("icmp eq i64 {k}, 1"));
        drop.branch(&is_last, &free_cell, &keep_cell);

        drop.begin(&keep_cell);
        drop.instruction(format!("store ptr null, ptr {ek_ptr}"));
        drop.instruction(format!("store ptr {ek}, ptr {cur_slot}"));
        drop.jump(loop_lbl);

        drop.begin(&free_cell);
        let next_spill = drop.value(format!("load ptr, ptr {dead}"));
        drop.instruction(format!("store ptr {next_spill}, ptr {spill_slot}"));
        emit_free_node_or_batch(drop, &dead, batch, sized_class);
        drop.instruction(format!("store ptr {ek}, ptr {cur_slot}"));
        drop.jump(loop_lbl);
    } else {
        let next_spill = drop.value(format!("load ptr, ptr {dead}"));
        drop.instruction(format!("store ptr {next_spill}, ptr {spill_slot}"));
        let dead1 = drop.value(format!("getelementptr inbounds ptr, ptr {dead}, i64 1"));
        let spilled_child = drop.value(format!("load ptr, ptr {dead1}"));
        emit_free_node_or_batch(drop, &dead, batch, sized_class);
        drop.instruction(format!("store ptr {spilled_child}, ptr {cur_slot}"));
        drop.jump(loop_lbl);
    }

    drop.begin(&check_inline);
    let sp_pop = drop.value(format!("load i64, ptr {sp_slot}"));
    let has_inline = drop.value(format!("icmp ne i64 {sp_pop}, 0"));
    drop.branch(&has_inline, &pop_inline, done);

    drop.begin(&pop_inline);
    let sp_dec = drop.value(format!("sub nuw nsw i64 {sp_pop}, 1"));
    drop.instruction(format!("store i64 {sp_dec}, ptr {sp_slot}"));
    let src = drop.value(format!(
        "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack}, i64 0, i64 {sp_dec}"
    ));
    let popped = drop.value(format!("load ptr, ptr {src}"));
    drop.instruction(format!("store ptr {popped}, ptr {cur_slot}"));
    drop.jump(loop_lbl);
}

/// Emits a constant-stack iterative clone loop for a headerless single self-recursive union (PM18).
/// Overflow pairs `(dst, src)` are linked intrusively inside the uninitialized freshly allocated
/// `dst` node (`>= 2 * ptr` bytes whenever `max_children >= 2`).
#[allow(clippy::too_many_arguments)]
fn emit_headerless_clone(
    ty: &Type,
    tagless: bool,
    max_children: usize,
    payloads: &[(usize, Type)],
    module: &CheckedModule,
    function: &CheckedFunction,
    builtins: &mut Builtins,
    intrinsics: &mut BTreeSet<String>,
    globals: &mut Globals,
    specializations: &mut Specializations,
    output: &mut String,
) {
    let mut clone = FunctionEmitter::new(
        module,
        function,
        0,
        builtins,
        intrinsics,
        globals,
        specializations,
    );
    let cur_dst = clone.fresh();
    let cur_src = clone.fresh();
    clone.allocas.push(format!("{cur_dst} = alloca ptr"));
    clone.allocas.push(format!("{cur_src} = alloca ptr"));
    let worklist = if max_children == 1 {
        let next_dst = clone.fresh();
        let next_src = clone.fresh();
        clone.allocas.push(format!("{next_dst} = alloca ptr"));
        clone.allocas.push(format!("{next_src} = alloca ptr"));
        CloneWorklist::Single { next_dst, next_src }
    } else {
        let stack_dst = clone.fresh();
        let stack_src = clone.fresh();
        let sp = clone.fresh();
        let spill = clone.fresh();
        clone
            .allocas
            .push(format!("{stack_dst} = alloca [{INLINE_STACK_CAP} x ptr]"));
        clone
            .allocas
            .push(format!("{stack_src} = alloca [{INLINE_STACK_CAP} x ptr]"));
        clone.allocas.push(format!("{sp} = alloca i64"));
        clone.allocas.push(format!("{spill} = alloca ptr"));
        CloneWorklist::Multi {
            stack_dst,
            stack_src,
            sp,
            spill,
        }
    };

    let is_null = clone.value("icmp eq ptr %root, null");
    let ret_null = clone.label();
    let start = clone.label();
    let loop_lbl = clone.label();
    let done = clone.label();
    clone.branch(&is_null, &ret_null, &start);

    clone.begin(&ret_null);
    clone.instruction("ret ptr null");

    clone.begin(&start);
    let root_dst = clone.value(format!(
        "call ptr @tz.alloc(i64 {})",
        node_alloc_size(ty, module)
    ));
    clone.instruction(format!("store ptr {root_dst}, ptr {cur_dst}"));
    clone.instruction(format!("store ptr %root, ptr {cur_src}"));
    if let CloneWorklist::Multi { sp, spill, .. } = &worklist {
        clone.instruction(format!("store i64 0, ptr {sp}"));
        clone.instruction(format!("store ptr null, ptr {spill}"));
    }
    clone.jump(&loop_lbl);

    clone.begin(&loop_lbl);
    let dst = clone.value(format!("load ptr, ptr {cur_dst}"));
    let src = clone.value(format!("load ptr, ptr {cur_src}"));
    if let CloneWorklist::Single { next_src, .. } = &worklist {
        clone.instruction(format!("store ptr null, ptr {next_src}"));
    }

    clone.clone_pending = Some(ClonePending::SelfOnly {
        target: codegen_identity(ty),
        worklist,
    });

    if tagless {
        let (_, payload) = &payloads[0];
        let src_ptr = clone.recursive_payload(ty, &src);
        let value = clone.value(format!("load {}, ptr {src_ptr}", clone.ty(payload)));
        let copied = clone.clone_value(payload, &value);
        let dst_ptr = clone.recursive_payload(ty, &dst);
        clone.instruction(format!(
            "store {} {copied}, ptr {dst_ptr}",
            clone.ty(payload)
        ));
    } else {
        let tag = clone.value(format!("load i32, ptr {src}"));
        clone.instruction(format!("store i32 {tag}, ptr {dst}"));
        let labels: Vec<_> = payloads.iter().map(|_| clone.label()).collect();
        let after_payload = clone.label();
        clone.instruction(format!("switch i32 {tag}, label %{after_payload} ["));
        for ((case_idx, _), label) in payloads.iter().zip(&labels) {
            clone.instruction(format!("  i32 {case_idx}, label %{label}"));
        }
        clone.instruction("]");
        for ((_, payload), label) in payloads.iter().zip(labels) {
            clone.begin(&label);
            let src_ptr = clone.recursive_payload(ty, &src);
            let value = clone.value(format!("load {}, ptr {src_ptr}", clone.ty(payload)));
            let copied = clone.clone_value(payload, &value);
            let dst_ptr = clone.recursive_payload(ty, &dst);
            clone.instruction(format!(
                "store {} {copied}, ptr {dst_ptr}",
                clone.ty(payload)
            ));
            clone.jump(&after_payload);
        }
        clone.begin(&after_payload);
    }

    let Some(ClonePending::SelfOnly { worklist, .. }) = clone.clone_pending.take() else {
        unreachable!()
    };

    match worklist {
        CloneWorklist::Single { next_dst, next_src } => {
            let ns = clone.value(format!("load ptr, ptr {next_src}"));
            let more = clone.value(format!("icmp ne ptr {ns}, null"));
            let step = clone.label();
            clone.branch(&more, &step, &done);

            clone.begin(&step);
            let nd = clone.value(format!("load ptr, ptr {next_dst}"));
            clone.instruction(format!("store ptr {nd}, ptr {cur_dst}"));
            clone.instruction(format!("store ptr {ns}, ptr {cur_src}"));
            clone.jump(&loop_lbl);
        }
        CloneWorklist::Multi {
            stack_dst,
            stack_src,
            sp,
            spill,
        } => {
            let pop_spill = clone.label();
            let check_inline = clone.label();
            let pop_inline = clone.label();

            let pending_dst = clone.value(format!("load ptr, ptr {spill}"));
            let has_spill = clone.value(format!("icmp ne ptr {pending_dst}, null"));
            clone.branch(&has_spill, &pop_spill, &check_inline);

            clone.begin(&pop_spill);
            let next_spill = clone.value(format!("load ptr, ptr {pending_dst}"));
            clone.instruction(format!("store ptr {next_spill}, ptr {spill}"));
            let src_slot = clone.value(format!(
                "getelementptr inbounds ptr, ptr {pending_dst}, i64 1"
            ));
            let ns = clone.value(format!("load ptr, ptr {src_slot}"));
            clone.instruction(format!("store ptr {pending_dst}, ptr {cur_dst}"));
            clone.instruction(format!("store ptr {ns}, ptr {cur_src}"));
            clone.jump(&loop_lbl);

            clone.begin(&check_inline);
            let sp_val = clone.value(format!("load i64, ptr {sp}"));
            let has_inline = clone.value(format!("icmp ne i64 {sp_val}, 0"));
            clone.branch(&has_inline, &pop_inline, &done);

            clone.begin(&pop_inline);
            let sp_dec = clone.value(format!("sub nuw nsw i64 {sp_val}, 1"));
            clone.instruction(format!("store i64 {sp_dec}, ptr {sp}"));
            let nd_ptr = clone.value(format!(
                "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack_dst}, i64 0, i64 {sp_dec}"
            ));
            let ns_ptr = clone.value(format!(
                "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack_src}, i64 0, i64 {sp_dec}"
            ));
            let nd = clone.value(format!("load ptr, ptr {nd_ptr}"));
            let ns = clone.value(format!("load ptr, ptr {ns_ptr}"));
            clone.instruction(format!("store ptr {nd}, ptr {cur_dst}"));
            clone.instruction(format!("store ptr {ns}, ptr {cur_src}"));
            clone.jump(&loop_lbl);
        }
    }

    clone.begin(&done);
    clone.instruction(format!("ret ptr {root_dst}"));
    let clone_name = action(ty, module, "clone");
    output.push_str(&clone.auxiliary(&format!("ptr {clone_name}(ptr %root)")));
}

struct ExtractedPayloadFields {
    fields: Vec<(usize, String, String)>,
    needs_drop: Vec<bool>,
}

struct ReuseCandidateChoice {
    score: (bool, bool, bool, usize, bool),
    cand_idx: usize,
    reused_case: Option<usize>,
    guaranteed_nonnull: bool,
}

type DeferredNullClear = (String, Vec<(String, String)>);

impl FunctionEmitter<'_, '_> {
    pub(super) fn recursive_construct(
        &mut self,
        ty: &Type,
        case: usize,
        payload: Option<(String, String)>,
    ) -> String {
        self.globals.recursive_types.insert(codegen_identity(ty));
        if empty_case(ty, self.module) == Some(case) {
            return "null".into();
        }
        let reused = self.try_reuse_recursive_cell(ty, case, payload.as_ref());
        let node = if let Some(ref info) = reused {
            info.node.clone()
        } else {
            self.value(format!(
                "call ptr @tz.alloc(i64 {})",
                node_alloc_size(ty, self.module)
            ))
        };
        let same_case_in_place = reused.as_ref().is_some_and(|info| {
            info.same_type && info.guaranteed_nonnull && info.reused_case == Some(case)
        });
        match node_layout(ty, self.module) {
            NodeLayout::Generic => {
                let clone = if ty.can_capture(&self.module.types()) {
                    action(ty, self.module, "clone.new")
                } else {
                    "null".into()
                };
                self.recursive_header(ty, &node, "null", &action(ty, self.module, "drop"), &clone);
                let tag = self.value(format!(
                    "getelementptr inbounds {}, ptr {node}, i32 0, i32 3",
                    node_type(ty, self.module)
                ));
                self.instruction(format!("store i32 {case}, ptr {tag}"));
            }
            NodeLayout::HeaderlessTagged { .. } => {
                if !same_case_in_place {
                    let tag = self.value(format!(
                        "getelementptr inbounds {}, ptr {node}, i32 0, i32 0",
                        node_type(ty, self.module)
                    ));
                    self.instruction(format!("store i32 {case}, ptr {tag}"));
                }
            }
            NodeLayout::HeaderlessTagless { .. } => {}
        }
        if let Some((value, payload_type)) = payload {
            let pointer = self.recursive_payload(ty, &node);
            if same_case_in_place
                && let Some(ref info) = reused
                && !info.unchanged_copy_fields.is_empty()
                && let Some(ref fields) = info.payload_fields
                && self.emit_partial_reused_payload_store(
                    ty,
                    case,
                    &pointer,
                    &payload_type,
                    fields,
                    &info.unchanged_copy_fields,
                )
            {
                return node;
            }
            self.instruction(format!("store {payload_type} {value}, ptr {pointer}"));
        }
        node
    }

    /// Emits field-by-field stores into a same-case reused payload when at least one `!needs_drop`
    /// field is provably unchanged from the same node field. All `needs_drop` fields are still
    /// written here so null-clearing deferral remains decoupled from construction.
    fn emit_partial_reused_payload_store(
        &mut self,
        ty: &Type,
        case: usize,
        pointer: &str,
        payload_type: &str,
        fields: &[(usize, String, String)],
        unchanged_copy_fields: &BTreeSet<usize>,
    ) -> bool {
        let Type::Union(union_id, union_args) = ty else {
            return false;
        };
        let Some(Some(payload_ty)) = self
            .module
            .types()
            .union_payloads(*union_id, union_args)
            .into_iter()
            .nth(case)
        else {
            return false;
        };
        let field_count = match &payload_ty {
            Type::Tuple(elems) => elems.len(),
            Type::Record(rec_id, _)
                if !self.module.records[*rec_id].user_drop
                    && self.module.records[*rec_id].packed.is_none() =>
            {
                self.module.records[*rec_id].fields.len()
            }
            _ => return false,
        };
        if fields.len() != field_count {
            return false;
        }
        for (idx, field_ty, field_val) in fields {
            if unchanged_copy_fields.contains(idx) {
                continue;
            }
            let dst = self.value(format!(
                "getelementptr inbounds {payload_type}, ptr {pointer}, i32 0, i32 {idx}"
            ));
            self.instruction(format!("store {field_ty} {field_val}, ptr {dst}"));
        }
        true
    }

    fn recursive_header(
        &mut self,
        ty: &Type,
        node: &str,
        next: &str,
        action: &str,
        auxiliary: &str,
    ) {
        for (index, value) in [next, action, auxiliary].into_iter().enumerate() {
            let pointer = self.value(format!(
                "getelementptr inbounds {}, ptr {node}, i32 0, i32 {index}",
                node_type(ty, self.module)
            ));
            self.instruction(format!("store ptr {value}, ptr {pointer}"));
        }
    }

    pub(super) fn recursive_payload(&mut self, ty: &Type, node: &str) -> String {
        let field = match node_layout(ty, self.module) {
            NodeLayout::Generic => 4,
            NodeLayout::HeaderlessTagged { .. } => 1,
            NodeLayout::HeaderlessTagless { .. } => 0,
        };
        self.value(format!(
            "getelementptr inbounds {}, ptr {node}, i32 0, i32 {field}",
            node_type(ty, self.module)
        ))
    }

    pub(super) fn recursive_tag(&mut self, ty: &Type, node: &str) -> String {
        match node_layout(ty, self.module) {
            NodeLayout::HeaderlessTagless { payload_case, .. } => {
                let empty = empty_case(ty, self.module).expect("tagless node has an empty case");
                let is_null = self.value(format!("icmp eq ptr {node}, null"));
                self.value(format!(
                    "select i1 {is_null}, i32 {empty}, i32 {payload_case}"
                ))
            }
            layout => {
                let tag_field = match layout {
                    NodeLayout::Generic => 3,
                    NodeLayout::HeaderlessTagged { .. } => 0,
                    NodeLayout::HeaderlessTagless { .. } => unreachable!(),
                };
                if let Some(case) = empty_case(ty, self.module) {
                    let empty = self.value(format!("icmp eq ptr {node}, null"));
                    let none = self.label();
                    let some = self.label();
                    let done = self.label();
                    self.branch(&empty, &none, &some);
                    self.begin(&none);
                    self.jump(&done);
                    self.begin(&some);
                    let pointer = self.value(format!(
                        "getelementptr inbounds {}, ptr {node}, i32 0, i32 {tag_field}",
                        node_type(ty, self.module)
                    ));
                    let tag = self.value(format!("load i32, ptr {pointer}"));
                    self.jump(&done);
                    self.begin(&done);
                    self.value(format!("phi i32 [ {case}, %{none} ], [ {tag}, %{some} ]"))
                } else {
                    let pointer = self.value(format!(
                        "getelementptr inbounds {}, ptr {node}, i32 0, i32 {tag_field}",
                        node_type(ty, self.module)
                    ));
                    self.value(format!("load i32, ptr {pointer}"))
                }
            }
        }
    }

    pub(super) fn drop_recursive(&mut self, ty: &Type, value: &str) {
        let identity = codegen_identity(ty);
        self.globals.recursive_types.insert(identity.clone());
        match node_layout(ty, self.module) {
            NodeLayout::Generic => {
                if let Some(DropPending::Generic(pending)) = &self.drop_pending {
                    let pending = pending.clone();
                    self.instruction(format!(
                        "call void @tz.rec.enqueue(ptr {value}, ptr {pending})"
                    ));
                } else {
                    self.instruction(format!("call void @tz.rec.drop(ptr {value})"));
                }
            }
            NodeLayout::HeaderlessTagged { .. } | NodeLayout::HeaderlessTagless { .. } => {
                if let Some(DropPending::SelfOnly { target, collector }) = &self.drop_pending
                    && *target == identity
                {
                    match collector {
                        DropCollector::Single(next_slot) => {
                            let next_slot = next_slot.clone();
                            self.instruction(format!("store ptr {value}, ptr {next_slot}"));
                        }
                        DropCollector::Pair { first, second } => {
                            let first = first.clone();
                            let second = second.clone();
                            let nonnull = self.value(format!("icmp ne ptr {value}, null"));
                            let take = self.label();
                            let set_first = self.label();
                            let set_second = self.label();
                            let skip = self.label();
                            self.branch(&nonnull, &take, &skip);

                            self.begin(&take);
                            let existing = self.value(format!("load ptr, ptr {first}"));
                            let empty = self.value(format!("icmp eq ptr {existing}, null"));
                            self.branch(&empty, &set_first, &set_second);

                            self.begin(&set_first);
                            self.instruction(format!("store ptr {value}, ptr {first}"));
                            self.jump(&skip);

                            self.begin(&set_second);
                            self.instruction(format!("store ptr {value}, ptr {second}"));
                            self.jump(&skip);

                            self.begin(&skip);
                        }
                        DropCollector::Many {
                            buf,
                            count,
                            capacity,
                        } => {
                            let buf = buf.clone();
                            let count = count.clone();
                            let capacity = *capacity;
                            let nonnull = self.value(format!("icmp ne ptr {value}, null"));
                            let save = self.label();
                            let skip = self.label();
                            self.branch(&nonnull, &save, &skip);

                            self.begin(&save);
                            let idx = self.value(format!("load i64, ptr {count}"));
                            let slot = self.value(format!(
                                "getelementptr inbounds [{capacity} x ptr], ptr {buf}, i64 0, i64 {idx}"
                            ));
                            self.instruction(format!("store ptr {value}, ptr {slot}"));
                            let idx1 = self.value(format!("add nuw nsw i64 {idx}, 1"));
                            self.instruction(format!("store i64 {idx1}, ptr {count}"));
                            self.jump(&skip);

                            self.begin(&skip);
                        }
                    }
                } else {
                    if self.try_fast_drop_empty_shell(ty, value) {
                        return;
                    }
                    self.instruction(format!(
                        "call void {}(ptr {value})",
                        action(ty, self.module, "drop")
                    ));
                }
            }
        }
    }

    pub(super) fn clone_recursive(&mut self, ty: &Type, value: &str) -> String {
        let identity = codegen_identity(ty);
        self.globals.recursive_types.insert(identity.clone());
        match node_layout(ty, self.module) {
            NodeLayout::Generic => {
                if let Some(ClonePending::Generic(pending)) = &self.clone_pending {
                    let pending = pending.clone();
                    self.value(format!(
                        "call ptr @tz.rec.clone.enqueue(ptr {value}, ptr {pending})"
                    ))
                } else {
                    self.value(format!("call ptr @tz.rec.clone(ptr {value})"))
                }
            }
            NodeLayout::HeaderlessTagged { .. } | NodeLayout::HeaderlessTagless { .. } => {
                if let Some(ClonePending::SelfOnly { target, worklist }) = &self.clone_pending
                    && *target == identity
                {
                    let worklist = worklist.clone();
                    let nonnull = self.value(format!("icmp ne ptr {value}, null"));
                    let entry = self.block.clone();
                    let copy = self.label();
                    let done = self.label();
                    let size = node_alloc_size(ty, self.module);
                    match worklist {
                        CloneWorklist::Single { next_dst, next_src } => {
                            self.branch(&nonnull, &copy, &done);
                            self.begin(&copy);
                            let child_dst = self.value(format!("call ptr @tz.alloc(i64 {size})"));
                            self.instruction(format!("store ptr {child_dst}, ptr {next_dst}"));
                            self.instruction(format!("store ptr {value}, ptr {next_src}"));
                            self.jump(&done);
                            self.begin(&done);
                            self.value(format!(
                                "phi ptr [ null, %{entry} ], [ {child_dst}, %{copy} ]"
                            ))
                        }
                        CloneWorklist::Multi {
                            stack_dst,
                            stack_src,
                            sp,
                            spill,
                        } => {
                            let push_inline = self.label();
                            let push_spill = self.label();
                            let pushed = self.label();
                            self.branch(&nonnull, &copy, &done);

                            self.begin(&copy);
                            let child_dst = self.value(format!("call ptr @tz.alloc(i64 {size})"));
                            let sp_val = self.value(format!("load i64, ptr {sp}"));
                            let fits =
                                self.value(format!("icmp ult i64 {sp_val}, {INLINE_STACK_CAP}"));
                            self.branch(&fits, &push_inline, &push_spill);

                            self.begin(&push_inline);
                            let d_ptr = self.value(format!(
                                "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack_dst}, i64 0, i64 {sp_val}"
                            ));
                            let s_ptr = self.value(format!(
                                "getelementptr inbounds [{INLINE_STACK_CAP} x ptr], ptr {stack_src}, i64 0, i64 {sp_val}"
                            ));
                            self.instruction(format!("store ptr {child_dst}, ptr {d_ptr}"));
                            self.instruction(format!("store ptr {value}, ptr {s_ptr}"));
                            let sp1 = self.value(format!("add nuw nsw i64 {sp_val}, 1"));
                            self.instruction(format!("store i64 {sp1}, ptr {sp}"));
                            self.jump(&pushed);

                            self.begin(&push_spill);
                            let old_spill = self.value(format!("load ptr, ptr {spill}"));
                            self.instruction(format!("store ptr {old_spill}, ptr {child_dst}"));
                            let slot1 = self.value(format!(
                                "getelementptr inbounds ptr, ptr {child_dst}, i64 1"
                            ));
                            self.instruction(format!("store ptr {value}, ptr {slot1}"));
                            self.instruction(format!("store ptr {child_dst}, ptr {spill}"));
                            self.jump(&pushed);

                            self.begin(&pushed);
                            self.jump(&done);

                            self.begin(&done);
                            self.value(format!(
                                "phi ptr [ null, %{entry} ], [ {child_dst}, %{pushed} ]"
                            ))
                        }
                    }
                } else {
                    self.value(format!(
                        "call ptr {}(ptr {value})",
                        action(ty, self.module, "clone")
                    ))
                }
            }
        }
    }

    fn is_compatible_reuse_type(&self, candidate_ty: &Type, target_ty: &Type) -> bool {
        let target_identity = codegen_identity(target_ty);
        if codegen_identity(candidate_ty) == target_identity {
            return true;
        }
        // PM41 (FP-E03): permit cross-union reuse only between headerless, non-user_drop
        // recursive unions with identical exact `(size, align)` on the active target, preserving
        // the `@tz.free` / `@tz.free.sized` size-class invariant across all allocators.
        let wasm32 = self.globals.wasm && !self.globals.memory64;
        let Some(target_layout) = node_exact_size_align(target_ty, self.module, wasm32) else {
            return false;
        };
        node_exact_size_align(candidate_ty, self.module, wasm32) == Some(target_layout)
    }

    fn can_reuse_cell(&self, ty: &Type) -> bool {
        const MAX_REUSE_IR_LINES: usize = 4_000;
        let Type::Union(id, _) = ty else {
            return false;
        };
        if self.module.unions[*id].user_drop {
            return false;
        }
        if self.lines.len() > MAX_REUSE_IR_LINES {
            // `--report budgets` (GE19): the limit is the reason only where every other condition
            // holds and a matched value could give its cell.
            if crate::optimization_report::collecting()
                && self.reuses_cells_of(ty)
                && !self.eligible_scrutinees(ty, false).is_empty()
            {
                crate::optimization_report::budget(
                    self.module,
                    self.function,
                    crate::optimization_report::Budget::CellReuse,
                    MAX_REUSE_IR_LINES,
                    Some(self.lines.len()),
                );
            }
            return false;
        }
        self.reuses_cells_of(ty)
    }

    /// The conditions of `can_reuse_cell` that do not depend on the size of the function.
    fn reuses_cells_of(&self, ty: &Type) -> bool {
        matches!(
            node_layout(ty, self.module),
            NodeLayout::HeaderlessTagged { .. } | NodeLayout::HeaderlessTagless { .. }
        ) && self.drop_pending.is_none()
            && self.clone_pending.is_none()
            && (self.symbol.starts_with("@tz.fn.") || self.symbol.starts_with("@tz.specialized."))
            && self.try_targets.is_empty()
            && crate::check::domain_calls(self.module).is_empty()
    }

    fn has_scope_candidate(&self, target_ty: &Type, allow_cross_union: bool) -> bool {
        let target_identity = codegen_identity(target_ty);
        let matches_ty = |ty: &Type| {
            if allow_cross_union {
                self.is_compatible_reuse_type(ty, target_ty)
            } else {
                codegen_identity(ty) == target_identity
            }
        };
        self.scopes
            .iter()
            .flatten()
            .any(|Owned { ty: slot_ty, .. }| {
                matches_ty(slot_ty)
                    || matches!(
                        slot_ty,
                        Type::Tuple(elems) if elems.iter().any(&matches_ty)
                    )
            })
    }

    fn collect_drop_leaves(
        &self,
        cur_ty: &Type,
        path: &mut Vec<usize>,
        gep_steps: &mut Vec<(String, usize)>,
        out: &mut Vec<DropLeaf>,
        ok: &mut bool,
    ) {
        let types = self.module.types();
        if !*ok || !cur_ty.needs_drop(&types) {
            return;
        }
        if out.len() >= 64 {
            *ok = false;
            return;
        }
        match cur_ty {
            Type::Tuple(elements) => {
                let agg_ty = self.ty(cur_ty);
                for (index, element) in elements.iter().enumerate() {
                    if element.needs_drop(&types) {
                        path.push(index);
                        gep_steps.push((agg_ty.clone(), index));
                        self.collect_drop_leaves(element, path, gep_steps, out, ok);
                        gep_steps.pop();
                        path.pop();
                    }
                }
            }
            Type::Record(rec_id, rec_args)
                if !self.module.records[*rec_id].user_drop
                    && self.module.records[*rec_id].packed.is_none() =>
            {
                let agg_ty = self.ty(cur_ty);
                for (index, field) in types
                    .record_fields(*rec_id, rec_args)
                    .into_iter()
                    .enumerate()
                {
                    if field.needs_drop(&types) {
                        let pos = self.field_slot(cur_ty, index);
                        path.push(pos);
                        gep_steps.push((agg_ty.clone(), pos));
                        self.collect_drop_leaves(&field, path, gep_steps, out, ok);
                        gep_steps.pop();
                        path.pop();
                    }
                }
            }
            Type::FixedArray(element, _) => {
                if element.needs_drop(&types) {
                    let len = fixed_length(cur_ty);
                    if out.len().saturating_add(len) > 64 {
                        *ok = false;
                        return;
                    }
                    let agg_ty = self.ty(cur_ty);
                    for index in 0..len {
                        path.push(index);
                        gep_steps.push((agg_ty.clone(), index));
                        self.collect_drop_leaves(element, path, gep_steps, out, ok);
                        gep_steps.pop();
                        path.pop();
                    }
                }
            }
            _ => out.push(DropLeaf {
                path: path.clone(),
                gep_steps: gep_steps.clone(),
                ty: cur_ty.clone(),
            }),
        }
    }

    fn case_specs(&self, ty: &Type) -> Vec<Option<CaseSpec>> {
        let Type::Union(union_id, union_args) = ty else {
            unreachable!()
        };
        let empty = empty_case(ty, self.module);
        self.module
            .types()
            .union_payloads(*union_id, union_args)
            .into_iter()
            .enumerate()
            .map(|(case_id, payload)| {
                if Some(case_id) == empty {
                    return None;
                }
                let mut leaves = Vec::new();
                let mut ok = true;
                if let Some(payload_ty) = payload {
                    self.collect_drop_leaves(
                        &payload_ty,
                        &mut Vec::new(),
                        &mut Vec::new(),
                        &mut leaves,
                        &mut ok,
                    );
                }
                if !ok || leaves.len() > 64 {
                    return None;
                }
                let required_mask = match leaves.len() {
                    0 => 0,
                    64 => u64::MAX,
                    n => (1u64 << n) - 1,
                };
                Some(CaseSpec {
                    leaves,
                    required_mask,
                })
            })
            .collect()
    }

    fn eligible_scrutinees(&self, target_ty: &Type, allow_cross_union: bool) -> Vec<ReuseSource> {
        const MAX_TUPLE_BYTES: usize = 4_096;
        if !self.has_scope_candidate(target_ty, allow_cross_union) {
            return Vec::new();
        }
        let target_identity = codegen_identity(target_ty);
        let matches_ty = |ty: &Type| {
            if allow_cross_union {
                self.is_compatible_reuse_type(ty, target_ty)
            } else {
                codegen_identity(ty) == target_identity
            }
        };
        let mut use_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut def_depths: BTreeMap<usize, usize> = BTreeMap::new();
        for param in &self.function.parameters {
            if !param.mutable {
                def_depths.insert(param.id, 0);
            }
        }
        let mut matches: Vec<(&crate::check::TypedMatch, usize)> = Vec::new();
        collect_ast_facts(
            &self.function.body,
            0,
            &mut use_counts,
            &mut def_depths,
            &mut matches,
        );

        let types = self.module.types();
        let mut allowed_scalar_slots: BTreeMap<String, (usize, BTreeSet<usize>)> = BTreeMap::new();
        let mut allowed_tuple_elems: BTreeMap<(String, usize), (usize, BTreeSet<usize>)> =
            BTreeMap::new();

        for (m, match_depth) in matches {
            let place_owner = if is_ast_place(&m.value) {
                match m.value.kind {
                    TypedExprKind::Local(owner_id) => Some(owner_id),
                    _ => continue,
                }
            } else {
                None
            };
            let mut pattern_subject_uses = 0usize;
            let mut owner_arm_uses = 0usize;
            let mut match_ok = true;
            let mut blocked_cases: BTreeSet<usize> = BTreeSet::new();

            for arm in &m.arms {
                let mut arm_clean = true;
                if let Some(guard) = &arm.guard {
                    if expr_constructs_matching(guard, &matches_ty) {
                        match_ok = false;
                        break;
                    }
                    if count_local_in(guard, m.local.id) > 0 {
                        arm_clean = false;
                    }
                    if let Some(owner_id) = place_owner {
                        let n = count_local_in(guard, owner_id);
                        owner_arm_uses += n;
                        if n > 0 {
                            arm_clean = false;
                        }
                    }
                }
                for alt in &arm.alternatives {
                    for step in &alt.steps {
                        let step_expr = step.expression();
                        pattern_subject_uses += count_local_in(step_expr, m.local.id);
                        if expr_constructs_matching(step_expr, &matches_ty) {
                            match_ok = false;
                            break;
                        }
                        if let Some(owner_id) = place_owner {
                            let n = count_local_in(step_expr, owner_id);
                            owner_arm_uses += n;
                            if n > 0 {
                                arm_clean = false;
                            }
                        }
                    }
                    if !match_ok {
                        break;
                    }
                    for (binding, proj) in &alt.bindings {
                        pattern_subject_uses += count_local_in(proj, m.local.id);
                        if let Some(owner_id) = place_owner {
                            let n = count_local_in(proj, owner_id);
                            owner_arm_uses += n;
                            if n > 0 {
                                arm_clean = false;
                            }
                        }
                        if arm.views(binding, &types)
                            || self.last_uses.views_readonly_copy(binding.id)
                            || expr_has_borrow_or_slice(proj)
                        {
                            arm_clean = false;
                        }
                        if matches!(proj.kind, TypedExprKind::Local(id) if id == m.local.id)
                            && (alt.bindings.len() != 1
                                || (binding.ty.is_copy(&types)
                                    && !self.last_uses.moves_binding(binding.span)))
                        {
                            arm_clean = false;
                        }
                        if let TypedExprKind::Field(inner, field_idx) = &proj.kind
                            && matches!(inner.kind, TypedExprKind::Local(id) if id == m.local.id)
                            && ((binding.ty.is_copy(&types)
                                && !self.last_uses.moves_binding(binding.span))
                                || alt
                                    .bindings
                                    .iter()
                                    .filter(|(_, other)| {
                                        proj_touches_tuple_field(other, m.local.id, *field_idx)
                                    })
                                    .count()
                                    != 1)
                        {
                            arm_clean = false;
                        }
                    }
                }
                if !match_ok {
                    break;
                }
                let body_subject_uses = count_local_in(&arm.body, m.local.id);
                if body_subject_uses > 0 {
                    arm_clean = false;
                }
                if let Some(owner_id) = place_owner {
                    let n = count_local_in(&arm.body, owner_id);
                    owner_arm_uses += n;
                    if n > 0 {
                        arm_clean = false;
                    }
                }
                if !arm_clean && expr_constructs_matching(&arm.body, &matches_ty) {
                    // PM41 (FP-E05): an arm that both constructs a compatible cell and retains a
                    // live reference/view to the scrutinee blocks only the case(s) it matches,
                    // keeping cell reuse active in sibling arms.
                    if let Some(cases) = arm_matched_cases(arm, m.local.id) {
                        blocked_cases.extend(cases);
                    } else {
                        match_ok = false;
                        break;
                    }
                }
            }
            if !match_ok {
                continue;
            }
            let total_subject_uses = use_counts.get(&m.local.id).copied().unwrap_or(0);
            let arm_body_guard_subject_uses: usize = m
                .arms
                .iter()
                .map(|arm| {
                    count_local_in(&arm.body, m.local.id)
                        + arm
                            .guard
                            .as_ref()
                            .map_or(0, |g| count_local_in(g, m.local.id))
                })
                .sum();
            if total_subject_uses != pattern_subject_uses + arm_body_guard_subject_uses {
                continue;
            }

            if let Some(owner_id) = place_owner {
                if def_depths.get(&owner_id) != Some(&match_depth)
                    || use_counts.get(&owner_id).copied().unwrap_or(0) != 1 + owner_arm_uses
                    || self.borrowed_locals.contains(&owner_id)
                    || self.mutable_locals.contains(&owner_id)
                    || self.mutated_locals.contains(&owner_id)
                    || self.frame_locals.contains_key(&owner_id)
                    || !matches_ty(&m.value.ty)
                {
                    continue;
                }
                let Some(slot) = self.locals.get(&owner_id) else {
                    continue;
                };
                if !self.frame_slots.contains_key(slot)
                    && self
                        .allocas
                        .iter()
                        .any(|a| a.starts_with(&format!("{slot} = alloca ptr")))
                {
                    allowed_scalar_slots.insert(slot.clone(), (owner_id, blocked_cases));
                }
            } else {
                let id = m.local.id;
                if self.borrowed_locals.contains(&id)
                    || self.mutable_locals.contains(&id)
                    || self.mutated_locals.contains(&id)
                    || self.frame_locals.contains_key(&id)
                {
                    continue;
                }
                let Some(slot) = self.locals.get(&id) else {
                    continue;
                };
                if self.frame_slots.contains_key(slot) {
                    continue;
                }
                if matches_ty(&m.local.ty) {
                    if self
                        .allocas
                        .iter()
                        .any(|a| a.starts_with(&format!("{slot} = alloca ptr")))
                    {
                        allowed_scalar_slots.insert(slot.clone(), (id, blocked_cases));
                    }
                } else if let Type::Tuple(elems) = &m.local.ty
                    && layout_bound(&m.local.ty, self.module, false).0 <= MAX_TUPLE_BYTES
                    && self
                        .allocas
                        .iter()
                        .any(|a| a.starts_with(&format!("{slot} = alloca ")))
                {
                    for (idx, elem_ty) in elems.iter().enumerate() {
                        if matches_ty(elem_ty) {
                            allowed_tuple_elems
                                .insert((slot.clone(), idx), (id, blocked_cases.clone()));
                        }
                    }
                }
            }
        }

        if allowed_scalar_slots.is_empty() && allowed_tuple_elems.is_empty() {
            return Vec::new();
        }

        let mut seen_slots: BTreeSet<String> = BTreeSet::new();
        let mut sources = Vec::new();
        for (scope_idx, scope) in self.scopes.iter().enumerate().rev() {
            for Owned {
                slot,
                ty: slot_ty,
                of,
                ..
            } in scope.iter().rev()
            {
                if !seen_slots.insert(slot.clone()) {
                    continue;
                }
                let owner_id = of.as_ref().map(|(id, _)| *id);
                if let Some((expected_id, blocked)) = allowed_scalar_slots.get(slot)
                    && owner_id == Some(*expected_id)
                    && matches_ty(slot_ty)
                {
                    sources.push(ReuseSource::Scalar {
                        slot: slot.clone(),
                        ty: slot_ty.clone(),
                        scope_idx,
                        blocked_cases: blocked.clone(),
                    });
                } else if let Type::Tuple(elems) = slot_ty {
                    let tuple_ty = self.ty(slot_ty);
                    for (elem, elem_ty) in elems.iter().enumerate().rev() {
                        if let Some(owner) = owner_id
                            && matches_ty(elem_ty)
                            && let Some((expected_id, blocked)) =
                                allowed_tuple_elems.get(&(slot.clone(), elem))
                            && *expected_id == owner
                        {
                            sources.push(ReuseSource::TupleElem {
                                slot: slot.clone(),
                                ty: elem_ty.clone(),
                                tuple_ty: tuple_ty.clone(),
                                elem,
                                scope_idx,
                                blocked_cases: blocked.clone(),
                            });
                        }
                    }
                }
            }
        }
        sources
    }

    fn extract_payload_fields(
        &self,
        ty: &Type,
        case: usize,
        payload_ssa: &str,
    ) -> Option<ExtractedPayloadFields> {
        let Type::Union(union_id, union_args) = ty else {
            return None;
        };
        let payload_ty = self
            .module
            .types()
            .union_payloads(*union_id, union_args)
            .into_iter()
            .nth(case)??;
        let types = self.module.types();
        let mut slot_tys: Vec<(String, bool)> = match &payload_ty {
            Type::Tuple(elems) => elems
                .iter()
                .map(|e| (self.ty(e), e.needs_drop(&types)))
                .collect(),
            Type::Record(rec_id, rec_args)
                if !self.module.records[*rec_id].user_drop
                    && self.module.records[*rec_id].packed.is_none() =>
            {
                let logical = types.record_fields(*rec_id, rec_args);
                let mut ordered = vec![(String::new(), false); logical.len()];
                for (i, f) in logical.iter().enumerate() {
                    let pos = self.field_slot(&payload_ty, i);
                    ordered[pos] = (self.ty(f), f.needs_drop(&types));
                }
                ordered
            }
            _ => return None,
        };
        if slot_tys.is_empty() {
            return None;
        }
        let mut explicit: BTreeMap<usize, (String, String)> = BTreeMap::new();
        let mut cur = payload_ssa.to_owned();
        let mut steps = 0usize;
        while cur != "zeroinitializer" {
            steps += 1;
            if steps > slot_tys.len() + 8 {
                return None;
            }
            let prefix = format!("{cur} = insertvalue ");
            let line = self
                .lines
                .iter()
                .rev()
                .take(64)
                .map(|l| clean_ir_inst(l))
                .find(|inst| inst.starts_with(&prefix))?;
            let rest = &line[prefix.len()..];
            let (before_idx, idx_str) = rest.rsplit_once(", ")?;
            let idx = idx_str.trim().parse::<usize>().ok()?;
            let (before_val, val_part) = before_idx.rsplit_once(", ")?;
            let (val_ty, val_ssa) = val_part.trim().rsplit_once(' ')?;
            explicit
                .entry(idx)
                .or_insert_with(|| (val_ty.trim().to_owned(), val_ssa.trim().to_owned()));
            let (_, prev_ssa) = before_val.trim().rsplit_once(' ')?;
            cur = prev_ssa.trim().to_owned();
        }
        let mut fields = Vec::with_capacity(slot_tys.len());
        let mut needs_drop = Vec::with_capacity(slot_tys.len());
        for (idx, (default_ty, drops)) in slot_tys.drain(..).enumerate() {
            let (fty, fval) = explicit
                .remove(&idx)
                .unwrap_or((default_ty, "zeroinitializer".to_owned()));
            fields.push((idx, fty, fval));
            needs_drop.push(drops);
        }
        Some(ExtractedPayloadFields { fields, needs_drop })
    }

    fn try_reuse_recursive_cell(
        &mut self,
        ty: &Type,
        case: usize,
        payload: Option<&(String, String)>,
    ) -> Option<ReusedCell> {
        if !self.can_reuse_cell(ty) {
            return None;
        }
        let target_identity = codegen_identity(ty);
        let candidates = self.eligible_scrutinees(ty, true);
        if candidates.is_empty() {
            return None;
        }
        let cfg = self.analyze_scrutinee_cfg(&candidates);
        let payload_fields_info =
            payload.and_then(|(val_ssa, _)| self.extract_payload_fields(ty, case, val_ssa));

        // PM41 (FP-E16): rank ready EmptyShell candidates by exact type match, guaranteed
        // non-null, same variant, matching payload field count, and scalar slot preference.
        let mut best: Option<ReuseCandidateChoice> = None;
        for (idx, src) in candidates.iter().enumerate() {
            let SlotState::EmptyShell {
                case_id: reused_case,
                guaranteed_nonnull,
            } = cfg.end_states[idx]
            else {
                continue;
            };
            if !src.blocked_cases().is_empty()
                && reused_case.is_none_or(|c| src.blocked_cases().contains(&c))
            {
                continue;
            }
            let same_type = codegen_identity(src.ty()) == target_identity;
            let same_case = same_type && reused_case == Some(case);
            let matching_fields = if same_case {
                if let Some(ref info) = payload_fields_info {
                    info.fields
                        .iter()
                        .filter(|(f_idx, _, f_val)| {
                            cfg.field_val_origins.get(f_val.as_str()).is_some_and(
                                |(owner, path)| {
                                    *owner == idx && path.len() == 1 && path[0] == *f_idx
                                },
                            )
                        })
                        .count()
                } else if let Some((val_ssa, _)) = payload {
                    usize::from(
                        cfg.field_val_origins
                            .get(val_ssa.as_str())
                            .is_some_and(|(owner, path)| *owner == idx && path.is_empty()),
                    )
                } else {
                    0
                }
            } else {
                0
            };
            let is_scalar = matches!(src, ReuseSource::Scalar { .. });
            let score = (
                same_type,
                guaranteed_nonnull,
                same_case,
                matching_fields,
                is_scalar,
            );
            if best.as_ref().is_none_or(|cur| score > cur.score) {
                best = Some(ReuseCandidateChoice {
                    score,
                    cand_idx: idx,
                    reused_case,
                    guaranteed_nonnull,
                });
            }
        }

        let ReuseCandidateChoice {
            cand_idx,
            reused_case,
            guaranteed_nonnull,
            ..
        } = best?;
        let source = &candidates[cand_idx];
        let same_type = codegen_identity(source.ty()) == target_identity;
        let mut unchanged_copy_fields = BTreeSet::new();
        let payload_fields = if same_type
            && guaranteed_nonnull
            && reused_case == Some(case)
            && let Some(ExtractedPayloadFields { fields, needs_drop }) = payload_fields_info
        {
            for ((f_idx, _, f_val), &drops) in fields.iter().zip(&needs_drop) {
                if !drops
                    && cfg
                        .field_val_origins
                        .get(f_val.as_str())
                        .is_some_and(|(owner, path)| {
                            *owner == cand_idx && path.len() == 1 && path[0] == *f_idx
                        })
                {
                    unchanged_copy_fields.insert(*f_idx);
                }
            }
            Some(fields)
        } else {
            None
        };

        // The cell leaves its slot behind the back of the drop plan, perhaps after a test for null.
        let (ReuseSource::Scalar { slot, .. } | ReuseSource::TupleElem { slot, .. }) = source;
        self.make_slot_dynamic(&slot.clone());
        let slot_ptr = match source {
            ReuseSource::Scalar { slot, .. } => slot.clone(),
            ReuseSource::TupleElem {
                slot,
                tuple_ty,
                elem,
                ..
            } => self.value(format!(
                "getelementptr inbounds {tuple_ty}, ptr {slot}, i32 0, i32 {elem}"
            )),
        };
        let node = if guaranteed_nonnull {
            let node = self.value(format!("load ptr, ptr {slot_ptr}"));
            self.instruction(format!("store ptr null, ptr {slot_ptr}"));
            node
        } else {
            let cand = self.value(format!("load ptr, ptr {slot_ptr}"));
            let hit = self.value(format!("icmp ne ptr {cand}, null"));
            let hit_lbl = self.label();
            let miss_lbl = self.label();
            let done_lbl = self.label();
            self.branch(&hit, &hit_lbl, &miss_lbl);

            self.begin(&hit_lbl);
            self.instruction(format!("store ptr null, ptr {slot_ptr}"));
            self.jump(&done_lbl);

            self.begin(&miss_lbl);
            let fresh = self.value(format!(
                "call ptr @tz.alloc(i64 {})",
                node_alloc_size(ty, self.module)
            ));
            self.jump(&done_lbl);

            self.begin(&done_lbl);
            self.value(format!(
                "phi ptr [ {cand}, %{hit_lbl} ], [ {fresh}, %{miss_lbl} ]"
            ))
        };
        Some(ReusedCell {
            node,
            same_type,
            guaranteed_nonnull,
            reused_case,
            payload_fields,
            unchanged_copy_fields,
        })
    }

    fn try_fast_drop_empty_shell(&mut self, ty: &Type, value: &str) -> bool {
        if !self.can_reuse_cell(ty) {
            return false;
        }
        let Some(last_raw) = self.lines.last() else {
            return false;
        };
        let last = clean_ir_inst(last_raw);
        let lhs_prefix = format!("{value} = ");
        let Some(rhs) = last.strip_prefix(&lhs_prefix) else {
            return false;
        };
        if !rhs.starts_with("load ptr, ptr ") && !rhs.starts_with("extractvalue ") {
            return false;
        }
        let candidates = self.eligible_scrutinees(ty, false);
        if candidates.is_empty() {
            return false;
        }
        let cfg = self.analyze_scrutinee_cfg(&candidates);
        let sized_class = small_node_class(ty, self.module, self.globals);
        match cfg.loaded_values.get(value).copied() {
            Some(SlotState::Null) => true,
            Some(SlotState::EmptyShell {
                guaranteed_nonnull: true,
                ..
            }) => {
                emit_free_node_or_batch(self, value, None, sized_class);
                true
            }
            Some(SlotState::EmptyShell {
                guaranteed_nonnull: false,
                ..
            }) => {
                let nonnull = self.value(format!("icmp ne ptr {value}, null"));
                let free_lbl = self.label();
                let done_lbl = self.label();
                self.branch(&nonnull, &free_lbl, &done_lbl);
                self.begin(&free_lbl);
                emit_free_node_or_batch(self, value, None, sized_class);
                self.jump(&done_lbl);
                self.begin(&done_lbl);
                true
            }
            Some(SlotState::Matched {
                case_id,
                moved_mask,
            }) if moved_mask != 0 => {
                // PM41 (FP-E05): partially-moved known variant — drop only the unmoved owning
                // leaves directly and free the shell without calling the generic switch helper.
                let specs = self.case_specs(ty);
                let Some(Some(spec)) = specs.get(case_id) else {
                    return false;
                };
                let unmoved: Vec<&DropLeaf> = spec
                    .leaves
                    .iter()
                    .enumerate()
                    .filter(|(bit, _)| (moved_mask & (1u64 << bit)) == 0)
                    .map(|(_, leaf)| leaf)
                    .collect();
                if unmoved.is_empty() || unmoved.len() > 4 {
                    return false;
                }
                let payload_base = self.recursive_payload(ty, value);
                for leaf in unmoved {
                    let mut ptr = payload_base.clone();
                    for (agg_ty, idx) in &leaf.gep_steps {
                        ptr = self.value(format!(
                            "getelementptr inbounds {agg_ty}, ptr {ptr}, i32 0, i32 {idx}"
                        ));
                    }
                    let loaded = self.value(format!("load {}, ptr {ptr}", self.ty(&leaf.ty)));
                    self.drop_value(&leaf.ty, &loaded);
                }
                emit_free_node_or_batch(self, value, None, sized_class);
                true
            }
            _ => false,
        }
    }

    fn analyze_scrutinee_cfg(&self, candidates: &[ReuseSource]) -> CfgAnalysisResult {
        let metas: Vec<CandidateMeta> = candidates
            .iter()
            .map(|c| {
                let ty = c.ty();
                let Type::Union(union_id, _) = ty else {
                    unreachable!()
                };
                let layout = node_layout(ty, self.module);
                CandidateMeta {
                    total_cases: self.module.unions[*union_id].cases.len(),
                    empty_idx: empty_case(ty, self.module),
                    has_tag: !matches!(layout, NodeLayout::HeaderlessTagless { .. }),
                    tagless_payload_case: match layout {
                        NodeLayout::HeaderlessTagless { payload_case, .. } => Some(payload_case),
                        _ => None,
                    },
                    node_ty: node_type(ty, self.module),
                    specs: self.case_specs(ty),
                }
            })
            .collect();
        let loop_enclosed: Vec<bool> = candidates
            .iter()
            .map(|c| {
                self.loop_targets
                    .iter()
                    .any(|lt| lt.scope_base > c.scope_idx())
            })
            .collect();

        let (blocks, block_index) = parse_ir_blocks(&self.lines);
        let num_cands = candidates.len();
        let num_blocks = blocks.len();
        let mut in_states: Vec<Vec<SlotState>> =
            vec![vec![SlotState::Unvisited; num_cands]; num_blocks];
        in_states[0] = vec![SlotState::Unknown; num_cands];
        let mut in_backedge: Vec<bool> = vec![false; num_blocks];
        if blocks[0].has_backedge_phi {
            in_backedge[0] = true;
        }

        let mut val_origins: BTreeMap<String, ValOrigin> = BTreeMap::new();
        let mut cond_origins: BTreeMap<String, CondOrigin> = BTreeMap::new();
        let mut ptr_forwards: BTreeMap<String, Option<ValOrigin>> = BTreeMap::new();
        let mut field_val_origins: BTreeMap<String, (usize, Vec<usize>)> = BTreeMap::new();
        let mut val_slot_forwards: BTreeMap<String, Option<(usize, Vec<usize>)>> = BTreeMap::new();
        // GC64: populate `ptr_forwards` and `val_slot_forwards` over every block in textual order
        // before the worklist so a slot names a leaf only when every store agrees.
        let mut pre_state = vec![SlotState::Unknown; num_cands];
        let mut pre_reinit = vec![false; num_cands];
        let mut pre_loaded = BTreeMap::new();
        let mut pre_tuples = BTreeMap::new();
        for block in &blocks {
            for &(_, inst) in &block.insts {
                simulate_inst(
                    inst,
                    candidates,
                    &metas,
                    false,
                    &loop_enclosed,
                    &mut pre_state,
                    &mut pre_reinit,
                    &mut val_origins,
                    &mut cond_origins,
                    &mut ptr_forwards,
                    &mut field_val_origins,
                    &mut val_slot_forwards,
                    &mut pre_loaded,
                    &mut pre_tuples,
                );
            }
        }
        val_origins.clear();
        cond_origins.clear();
        field_val_origins.clear();

        let mut worklist: std::collections::VecDeque<usize> =
            std::collections::VecDeque::from([0usize]);
        let mut in_queue = vec![false; num_blocks];
        in_queue[0] = true;

        let cur_block_idx = block_index
            .get(self.block.as_str())
            .copied()
            .unwrap_or(num_blocks - 1);
        let mut cur_end_states = vec![SlotState::Unknown; num_cands];
        let mut cur_loaded_values: BTreeMap<String, SlotState> = BTreeMap::new();

        while let Some(b_idx) = worklist.pop_front() {
            in_queue[b_idx] = false;
            if in_states[b_idx].iter().all(|s| *s == SlotState::Unvisited) {
                continue;
            }
            let backedge_here = in_backedge[b_idx] || blocks[b_idx].has_backedge_phi;
            let mut reinit_here = vec![false; num_cands];
            let mut state: Vec<SlotState> = in_states[b_idx]
                .iter()
                .enumerate()
                .map(|(c_idx, &s)| {
                    let s = if s == SlotState::Unvisited {
                        SlotState::Unknown
                    } else {
                        s
                    };
                    if let SlotState::EmptyShell {
                        case_id,
                        guaranteed_nonnull: true,
                    } = s
                        && (backedge_here || loop_enclosed[c_idx])
                    {
                        SlotState::EmptyShell {
                            case_id,
                            guaranteed_nonnull: false,
                        }
                    } else {
                        s
                    }
                })
                .collect();

            let mut loaded_values: BTreeMap<String, (usize, SlotState)> = BTreeMap::new();
            let mut tuple_snapshots: BTreeMap<String, Vec<(usize, SlotState)>> = BTreeMap::new();

            for &(_, inst) in &blocks[b_idx].insts {
                simulate_inst(
                    inst,
                    candidates,
                    &metas,
                    backedge_here,
                    &loop_enclosed,
                    &mut state,
                    &mut reinit_here,
                    &mut val_origins,
                    &mut cond_origins,
                    &mut ptr_forwards,
                    &mut field_val_origins,
                    &mut val_slot_forwards,
                    &mut loaded_values,
                    &mut tuple_snapshots,
                );
            }

            if b_idx == cur_block_idx {
                cur_end_states.clone_from(&state);
                cur_loaded_values = loaded_values
                    .into_iter()
                    .map(|(k, (_, st))| (k, st))
                    .collect();
            }

            let mut propagate = |target_name: &str, edge_state: Vec<SlotState>| {
                let Some(&t_idx) = block_index.get(target_name) else {
                    return;
                };
                let next_backedge = (backedge_here && !reinit_here.iter().all(|&r| r))
                    || t_idx <= b_idx
                    || blocks[t_idx].has_backedge_phi;
                let mut changed = false;
                if next_backedge && !in_backedge[t_idx] {
                    in_backedge[t_idx] = true;
                    changed = true;
                }
                for c_idx in 0..num_cands {
                    let mut incoming = edge_state[c_idx];
                    if let SlotState::EmptyShell {
                        case_id,
                        guaranteed_nonnull: true,
                    } = incoming
                        && ((in_backedge[t_idx] && !reinit_here[c_idx]) || loop_enclosed[c_idx])
                    {
                        incoming = SlotState::EmptyShell {
                            case_id,
                            guaranteed_nonnull: false,
                        };
                    }
                    let merged = meet_slot_state(in_states[t_idx][c_idx], incoming);
                    if merged != in_states[t_idx][c_idx] {
                        in_states[t_idx][c_idx] = merged;
                        changed = true;
                    }
                }
                if changed && !in_queue[t_idx] {
                    in_queue[t_idx] = true;
                    worklist.push_back(t_idx);
                }
            };

            match &blocks[b_idx].term {
                IrTerm::Open | IrTerm::Exit => {}
                IrTerm::Jump(target) => propagate(target, state),
                IrTerm::Cond { cond, yes, no } => {
                    let mut yes_state = state.clone();
                    let mut no_state = state;
                    if let Some(origin) = cond_origins.get(*cond).copied() {
                        match origin {
                            CondOrigin::TagCmp {
                                cand,
                                case_id,
                                is_eq,
                            } => {
                                let meta = &metas[cand];
                                let nonnull_ok =
                                    (!backedge_here || reinit_here[cand]) && !loop_enclosed[cand];
                                let refined = refine_case_state(
                                    case_id,
                                    meta.empty_idx,
                                    &meta.specs,
                                    nonnull_ok,
                                );
                                if is_eq {
                                    if yes_state[cand] == SlotState::Unknown {
                                        yes_state[cand] = refined;
                                    }
                                    if meta.total_cases == 2
                                        && case_id < 2
                                        && no_state[cand] == SlotState::Unknown
                                    {
                                        no_state[cand] = refine_case_state(
                                            1 - case_id,
                                            meta.empty_idx,
                                            &meta.specs,
                                            nonnull_ok,
                                        );
                                    }
                                } else {
                                    if no_state[cand] == SlotState::Unknown {
                                        no_state[cand] = refined;
                                    }
                                    if meta.total_cases == 2
                                        && case_id < 2
                                        && yes_state[cand] == SlotState::Unknown
                                    {
                                        yes_state[cand] = refine_case_state(
                                            1 - case_id,
                                            meta.empty_idx,
                                            &meta.specs,
                                            nonnull_ok,
                                        );
                                    }
                                }
                            }
                            CondOrigin::PtrNull { cand, is_eq } => {
                                let meta = &metas[cand];
                                let nonnull_ok =
                                    (!backedge_here || reinit_here[cand]) && !loop_enclosed[cand];
                                if is_eq {
                                    yes_state[cand] = SlotState::Null;
                                    if let Some(p_case) = meta.tagless_payload_case
                                        && no_state[cand] == SlotState::Unknown
                                    {
                                        no_state[cand] = refine_case_state(
                                            p_case,
                                            meta.empty_idx,
                                            &meta.specs,
                                            nonnull_ok,
                                        );
                                    }
                                } else {
                                    no_state[cand] = SlotState::Null;
                                    if let Some(p_case) = meta.tagless_payload_case
                                        && yes_state[cand] == SlotState::Unknown
                                    {
                                        yes_state[cand] = refine_case_state(
                                            p_case,
                                            meta.empty_idx,
                                            &meta.specs,
                                            nonnull_ok,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    propagate(yes, yes_state);
                    propagate(no, no_state);
                }
                IrTerm::Switch {
                    selector,
                    default,
                    cases,
                } => {
                    let tag_cand = match val_origins.get(*selector) {
                        Some(ValOrigin::Tag(cand)) => Some(*cand),
                        _ => None,
                    };
                    for &(case_id, target) in cases {
                        let mut arm_state = state.clone();
                        if let (Some(cand), Some(case_id)) = (tag_cand, case_id)
                            && arm_state[cand] == SlotState::Unknown
                        {
                            let meta = &metas[cand];
                            let nonnull_ok =
                                (!backedge_here || reinit_here[cand]) && !loop_enclosed[cand];
                            arm_state[cand] =
                                refine_case_state(case_id, meta.empty_idx, &meta.specs, nonnull_ok);
                        }
                        propagate(target, arm_state);
                    }
                    propagate(default, state);
                }
            }
        }

        CfgAnalysisResult {
            end_states: cur_end_states,
            loaded_values: cur_loaded_values,
            field_val_origins,
        }
    }
}

struct ReusedCell {
    node: String,
    same_type: bool,
    guaranteed_nonnull: bool,
    reused_case: Option<usize>,
    payload_fields: Option<Vec<(usize, String, String)>>,
    unchanged_copy_fields: BTreeSet<usize>,
}

#[derive(Clone, Debug)]
struct DropLeaf {
    path: Vec<usize>,
    gep_steps: Vec<(String, usize)>,
    ty: Type,
}

#[derive(Clone, Debug)]
struct CaseSpec {
    leaves: Vec<DropLeaf>,
    required_mask: u64,
}

struct CandidateMeta {
    total_cases: usize,
    empty_idx: Option<usize>,
    has_tag: bool,
    tagless_payload_case: Option<usize>,
    node_ty: String,
    specs: Vec<Option<CaseSpec>>,
}

#[derive(Clone, Debug)]
enum ReuseSource {
    Scalar {
        slot: String,
        ty: Type,
        scope_idx: usize,
        blocked_cases: BTreeSet<usize>,
    },
    TupleElem {
        slot: String,
        ty: Type,
        tuple_ty: String,
        elem: usize,
        scope_idx: usize,
        blocked_cases: BTreeSet<usize>,
    },
}

impl ReuseSource {
    fn scope_idx(&self) -> usize {
        match self {
            ReuseSource::Scalar { scope_idx, .. } | ReuseSource::TupleElem { scope_idx, .. } => {
                *scope_idx
            }
        }
    }

    fn ty(&self) -> &Type {
        match self {
            ReuseSource::Scalar { ty, .. } | ReuseSource::TupleElem { ty, .. } => ty,
        }
    }

    fn blocked_cases(&self) -> &BTreeSet<usize> {
        match self {
            ReuseSource::Scalar { blocked_cases, .. }
            | ReuseSource::TupleElem { blocked_cases, .. } => blocked_cases,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    Unvisited,
    Matched {
        case_id: usize,
        moved_mask: u64,
    },
    EmptyShell {
        case_id: Option<usize>,
        guaranteed_nonnull: bool,
    },
    Null,
    Unknown,
}

struct CfgAnalysisResult {
    end_states: Vec<SlotState>,
    loaded_values: BTreeMap<String, SlotState>,
    field_val_origins: BTreeMap<String, (usize, Vec<usize>)>,
}

struct IrBlock<'a> {
    insts: Vec<(usize, &'a str)>,
    term: IrTerm<'a>,
    term_line: Option<usize>,
    has_backedge_phi: bool,
}

enum IrTerm<'a> {
    Open,
    Exit,
    Jump(&'a str),
    Cond {
        cond: &'a str,
        yes: &'a str,
        no: &'a str,
    },
    Switch {
        selector: &'a str,
        default: &'a str,
        cases: Vec<(Option<usize>, &'a str)>,
    },
}

fn parse_ir_blocks(lines: &[String]) -> (Vec<IrBlock<'_>>, BTreeMap<&str, usize>) {
    let mut blocks: Vec<IrBlock<'_>> = vec![IrBlock {
        insts: Vec::new(),
        term: IrTerm::Open,
        term_line: None,
        has_backedge_phi: false,
    }];
    let mut block_index: BTreeMap<&str, usize> = BTreeMap::from([("loop", 0usize)]);
    let mut closed = false;
    let mut line_idx = 0usize;
    while line_idx < lines.len() {
        let raw = lines[line_idx].as_str();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            line_idx += 1;
            continue;
        }
        if !raw.starts_with(' ')
            && let Some(label) = trimmed.strip_suffix(':')
        {
            let idx = blocks.len();
            block_index.insert(label, idx);
            blocks.push(IrBlock {
                insts: Vec::new(),
                term: IrTerm::Open,
                term_line: None,
                has_backedge_phi: false,
            });
            closed = false;
            line_idx += 1;
            continue;
        }
        if closed {
            line_idx += 1;
            continue;
        }
        let inst = clean_ir_inst(raw);
        let cur_idx = blocks.len() - 1;
        if let Some(rest) = inst.strip_prefix("switch ")
            && let Some((ty_and_sel, def_part)) = rest.split_once(", label %")
            && let Some((int_ty, sel_part)) = ty_and_sel.trim().split_once(' ')
            && let Some(def_lbl) = def_part.strip_suffix(" [")
        {
            let selector = sel_part.trim();
            let switch_line = line_idx;
            let arm_prefix = format!("{int_ty} ");
            let mut cases = Vec::new();
            line_idx += 1;
            while line_idx < lines.len() {
                let arm_inst = clean_ir_inst(&lines[line_idx]);
                if arm_inst == "]" {
                    break;
                }
                if let Some(arm_rest) = arm_inst.strip_prefix(&arm_prefix)
                    && let Some((num_str, target_lbl)) = arm_rest.split_once(", label %")
                {
                    cases.push((num_str.trim().parse::<usize>().ok(), target_lbl.trim()));
                }
                line_idx += 1;
            }
            blocks[cur_idx].term = IrTerm::Switch {
                selector,
                default: def_lbl.trim(),
                cases,
            };
            blocks[cur_idx].term_line = Some(switch_line);
            closed = true;
            line_idx += 1;
            continue;
        }
        if let Some(target) = inst.strip_prefix("br label %") {
            blocks[cur_idx].term = IrTerm::Jump(target.trim());
            blocks[cur_idx].term_line = Some(line_idx);
            closed = true;
            line_idx += 1;
            continue;
        }
        if let Some(rest) = inst.strip_prefix("br i1 ")
            && let Some((cond, labels)) = rest.split_once(", label %")
            && let Some((yes, no)) = labels.split_once(", label %")
        {
            blocks[cur_idx].term = IrTerm::Cond {
                cond: cond.trim(),
                yes: yes.trim(),
                no: no.trim(),
            };
            blocks[cur_idx].term_line = Some(line_idx);
            closed = true;
            line_idx += 1;
            continue;
        }
        if inst == "ret void" || inst.starts_with("ret ") || inst == "unreachable" {
            blocks[cur_idx].term = IrTerm::Exit;
            blocks[cur_idx].term_line = Some(line_idx);
            closed = true;
            line_idx += 1;
            continue;
        }
        if let Some((_, rhs)) = inst.split_once(" = ")
            && rhs.starts_with("phi ")
        {
            for part in rhs.split('[') {
                if let Some((_, after_pct)) = part.split_once('%') {
                    let pred = after_pct.split([']', ' ', ',']).next().unwrap_or_default();
                    if pred != "entry"
                        && block_index.get(pred).is_none_or(|&p_idx| p_idx >= cur_idx)
                    {
                        blocks[cur_idx].has_backedge_phi = true;
                    }
                }
            }
        }
        blocks[cur_idx].insts.push((line_idx, inst));
        line_idx += 1;
    }
    (blocks, block_index)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ValOrigin {
    ElemSlot(usize),
    Node(usize),
    TagPtr(usize),
    Tag(usize),
    PayloadPath(usize, Vec<usize>),
}

#[derive(Clone, Copy, Debug)]
enum CondOrigin {
    TagCmp {
        cand: usize,
        case_id: usize,
        is_eq: bool,
    },
    PtrNull {
        cand: usize,
        is_eq: bool,
    },
}

fn clean_ir_inst(mut line: &str) -> &str {
    while let Some(pos) = line.rfind(", !") {
        line = &line[..pos];
    }
    line = line.trim();
    if let Some(pos) = line.rfind(", align ")
        && !line[pos + 8..].is_empty()
        && line[pos + 8..].bytes().all(|b| b.is_ascii_digit())
    {
        line = &line[..pos];
    }
    line
}

fn meet_slot_state(a: SlotState, b: SlotState) -> SlotState {
    use SlotState::*;
    if a == b {
        return a;
    }
    match (a, b) {
        (Unvisited, x) | (x, Unvisited) => x,
        (
            EmptyShell {
                case_id: c1,
                guaranteed_nonnull: g1,
            },
            EmptyShell {
                case_id: c2,
                guaranteed_nonnull: g2,
            },
        ) => EmptyShell {
            case_id: if c1 == c2 { c1 } else { None },
            guaranteed_nonnull: g1 && g2,
        },
        (EmptyShell { case_id, .. }, Null) | (Null, EmptyShell { case_id, .. }) => EmptyShell {
            case_id,
            guaranteed_nonnull: false,
        },
        (
            Matched {
                case_id: c1,
                moved_mask: m1,
            },
            Matched {
                case_id: c2,
                moved_mask: m2,
            },
        ) if c1 == c2 => Matched {
            case_id: c1,
            moved_mask: m1 & m2,
        },
        _ => Unknown,
    }
}

fn refine_case_state(
    case_id: usize,
    empty_idx: Option<usize>,
    specs: &[Option<CaseSpec>],
    nonnull_ok: bool,
) -> SlotState {
    if Some(case_id) == empty_idx {
        return SlotState::Null;
    }
    match specs.get(case_id).and_then(Option::as_ref) {
        Some(spec) if spec.required_mask == 0 => SlotState::EmptyShell {
            case_id: Some(case_id),
            guaranteed_nonnull: nonnull_ok,
        },
        Some(_) => SlotState::Matched {
            case_id,
            moved_mask: 0,
        },
        None => SlotState::Unknown,
    }
}

fn parse_last_gep_index(rhs: &str, base_ptr: &str) -> Option<usize> {
    let needle = format!(", ptr {base_ptr}, i32 0, i32 ");
    if let Some((_, idx_str)) = rhs.split_once(&needle) {
        return idx_str.trim().parse::<usize>().ok();
    }
    let needle64 = format!(", ptr {base_ptr}, i64 0, i64 ");
    if let Some((_, idx_str)) = rhs.split_once(&needle64) {
        return idx_str.trim().parse::<usize>().ok();
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn simulate_inst(
    inst: &str,
    candidates: &[ReuseSource],
    metas: &[CandidateMeta],
    backedge_here: bool,
    loop_enclosed: &[bool],
    state: &mut [SlotState],
    reinit_here: &mut [bool],
    val_origins: &mut BTreeMap<String, ValOrigin>,
    cond_origins: &mut BTreeMap<String, CondOrigin>,
    ptr_forwards: &mut BTreeMap<String, Option<ValOrigin>>,
    field_val_origins: &mut BTreeMap<String, (usize, Vec<usize>)>,
    val_slot_forwards: &mut BTreeMap<String, Option<(usize, Vec<usize>)>>,
    loaded_values: &mut BTreeMap<String, (usize, SlotState)>,
    tuple_snapshots: &mut BTreeMap<String, Vec<(usize, SlotState)>>,
) {
    if let Some((lhs, rhs)) = inst.split_once(" = ") {
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if let Some(ptr_op) = rhs.strip_prefix("load ptr, ptr ") {
            let ptr_op = ptr_op.trim();
            for (c_idx, src) in candidates.iter().enumerate() {
                if let ReuseSource::Scalar { slot, .. } = src
                    && slot == ptr_op
                {
                    val_origins.insert(lhs.to_owned(), ValOrigin::Node(c_idx));
                    loaded_values.insert(lhs.to_owned(), (c_idx, state[c_idx]));
                    return;
                }
            }
            if let Some(ValOrigin::ElemSlot(c_idx)) = val_origins.get(ptr_op).cloned() {
                val_origins.insert(lhs.to_owned(), ValOrigin::Node(c_idx));
                loaded_values.insert(lhs.to_owned(), (c_idx, state[c_idx]));
                return;
            }
            if let Some(ValOrigin::PayloadPath(c_idx, path)) = val_origins.get(ptr_op) {
                field_val_origins.insert(lhs.to_owned(), (*c_idx, path.clone()));
                return;
            }
            if let Some(Some(origin)) = ptr_forwards.get(ptr_op) {
                val_origins.insert(lhs.to_owned(), origin.clone());
                return;
            }
            if let Some(Some(field_origin)) = val_slot_forwards.get(ptr_op) {
                field_val_origins.insert(lhs.to_owned(), field_origin.clone());
                return;
            }
            return;
        }
        if rhs.starts_with("load ")
            && let Some((_, ptr_op)) = rhs.rsplit_once(", ptr ")
        {
            let ptr_op = ptr_op.trim();
            if rhs.starts_with("load i32, ptr ")
                && let Some(ValOrigin::TagPtr(c_idx)) = val_origins.get(ptr_op)
            {
                val_origins.insert(lhs.to_owned(), ValOrigin::Tag(*c_idx));
                return;
            }
            if let Some(ValOrigin::PayloadPath(c_idx, path)) = val_origins.get(ptr_op) {
                field_val_origins.insert(lhs.to_owned(), (*c_idx, path.clone()));
                return;
            }
            if let Some(Some(field_origin)) = val_slot_forwards.get(ptr_op) {
                field_val_origins.insert(lhs.to_owned(), field_origin.clone());
                return;
            }
            let mut snap = Vec::new();
            for (c_idx, src) in candidates.iter().enumerate() {
                if let ReuseSource::TupleElem { slot, tuple_ty, .. } = src
                    && slot == ptr_op
                    && rhs == format!("load {tuple_ty}, ptr {slot}")
                {
                    snap.push((c_idx, state[c_idx]));
                }
            }
            if !snap.is_empty() {
                tuple_snapshots.insert(lhs.to_owned(), snap);
                return;
            }
        }
        if let Some(rest) = rhs.strip_prefix("extractvalue ")
            && let Some((before_comma, idx_str)) = rest.rsplit_once(", ")
            && let Ok(elem_idx) = idx_str.trim().parse::<usize>()
            && let Some((_, agg_val)) = before_comma.rsplit_once(' ')
            && let Some(snap) = tuple_snapshots.get(agg_val.trim())
        {
            for &(c_idx, st) in snap {
                if let ReuseSource::TupleElem { elem, .. } = &candidates[c_idx]
                    && *elem == elem_idx
                {
                    val_origins.insert(lhs.to_owned(), ValOrigin::Node(c_idx));
                    loaded_values.insert(lhs.to_owned(), (c_idx, st));
                    return;
                }
            }
        }
        if rhs.starts_with("getelementptr inbounds ") {
            for (c_idx, src) in candidates.iter().enumerate() {
                if let ReuseSource::TupleElem {
                    slot,
                    tuple_ty,
                    elem,
                    ..
                } = src
                    && rhs
                        == format!(
                            "getelementptr inbounds {tuple_ty}, ptr {slot}, i32 0, i32 {elem}"
                        )
                {
                    val_origins.insert(lhs.to_owned(), ValOrigin::ElemSlot(c_idx));
                    return;
                }
            }
            if let Some(after_inbounds) = rhs.strip_prefix("getelementptr inbounds ")
                && let Some((ty_part, rest)) = after_inbounds.split_once(", ptr ")
                && let Some((base_ptr, field_part)) = rest.split_once(", i32 0, i32 ")
                && let Some(ValOrigin::Node(c_idx)) = val_origins.get(base_ptr.trim()).cloned()
                && ty_part.trim() == metas[c_idx].node_ty
            {
                match (metas[c_idx].has_tag, field_part.trim()) {
                    (true, "0") => {
                        val_origins.insert(lhs.to_owned(), ValOrigin::TagPtr(c_idx));
                    }
                    (true, "1") | (false, "0") => {
                        val_origins
                            .insert(lhs.to_owned(), ValOrigin::PayloadPath(c_idx, Vec::new()));
                    }
                    _ => {}
                }
                return;
            }
            if let Some((_, after_ptr)) = rhs.rsplit_once(", ptr ")
                && let Some((base_ptr, _)) = after_ptr.split_once(',')
                && let Some(ValOrigin::PayloadPath(c_idx, base_path)) =
                    val_origins.get(base_ptr.trim()).cloned()
                && let Some(step) = parse_last_gep_index(rhs, base_ptr.trim())
            {
                let mut next = base_path;
                next.push(step);
                val_origins.insert(lhs.to_owned(), ValOrigin::PayloadPath(c_idx, next));
                return;
            }
            return;
        }
        if let Some(rest) = rhs.strip_prefix("phi i32 ") {
            for part in rest.split('[') {
                if let Some((val_part, _)) = part.split_once(',')
                    && let Some(ValOrigin::Tag(c_idx)) = val_origins.get(val_part.trim())
                {
                    val_origins.insert(lhs.to_owned(), ValOrigin::Tag(*c_idx));
                    return;
                }
            }
            return;
        }
        if let Some(rest) = rhs.strip_prefix("select i1 ")
            && let Some((cond_str, _)) = rest.split_once(',')
            && let Some(CondOrigin::PtrNull { cand, .. }) = cond_origins.get(cond_str.trim())
        {
            val_origins.insert(lhs.to_owned(), ValOrigin::Tag(*cand));
            return;
        }
        if let Some(rest) = rhs.strip_prefix("icmp eq i32 ")
            && let Some((op_a, op_b)) = rest.split_once(", ")
        {
            if let Some(ValOrigin::Tag(cand)) = val_origins.get(op_a.trim())
                && let Ok(case_id) = op_b.trim().parse::<usize>()
            {
                cond_origins.insert(
                    lhs.to_owned(),
                    CondOrigin::TagCmp {
                        cand: *cand,
                        case_id,
                        is_eq: true,
                    },
                );
            }
            return;
        }
        if let Some(rest) = rhs.strip_prefix("icmp ne i32 ")
            && let Some((op_a, op_b)) = rest.split_once(", ")
        {
            if let Some(ValOrigin::Tag(cand)) = val_origins.get(op_a.trim())
                && let Ok(case_id) = op_b.trim().parse::<usize>()
            {
                cond_origins.insert(
                    lhs.to_owned(),
                    CondOrigin::TagCmp {
                        cand: *cand,
                        case_id,
                        is_eq: false,
                    },
                );
            }
            return;
        }
        if let Some(rest) = rhs.strip_prefix("icmp eq ptr ")
            && let Some(ptr_op) = rest.strip_suffix(", null")
            && let Some(ValOrigin::Node(cand)) = val_origins.get(ptr_op.trim())
        {
            cond_origins.insert(
                lhs.to_owned(),
                CondOrigin::PtrNull {
                    cand: *cand,
                    is_eq: true,
                },
            );
            return;
        }
        if let Some(rest) = rhs.strip_prefix("icmp ne ptr ")
            && let Some(ptr_op) = rest.strip_suffix(", null")
            && let Some(ValOrigin::Node(cand)) = val_origins.get(ptr_op.trim())
        {
            cond_origins.insert(
                lhs.to_owned(),
                CondOrigin::PtrNull {
                    cand: *cand,
                    is_eq: false,
                },
            );
        }
        return;
    }

    if let Some(rest) = inst.strip_prefix("store ")
        && let Some((val_part, dst_ptr)) = rest.rsplit_once(", ptr ")
    {
        let val_part = val_part.trim();
        let dst_ptr = dst_ptr.trim();
        let is_zero = val_part == "ptr null"
            || val_part == "ptr zeroinitializer"
            || val_part.ends_with(" zeroinitializer");

        for (c_idx, src) in candidates.iter().enumerate() {
            match src {
                ReuseSource::Scalar { slot, .. } if slot == dst_ptr => {
                    loaded_values.retain(|_, (owner, _)| *owner != c_idx);
                    if !is_zero {
                        reinit_here[c_idx] = true;
                    }
                    state[c_idx] = if is_zero {
                        SlotState::Null
                    } else {
                        SlotState::Unknown
                    };
                    return;
                }
                ReuseSource::TupleElem { slot, .. } if slot == dst_ptr => {
                    loaded_values.retain(|_, (owner, _)| *owner != c_idx);
                    if !is_zero {
                        reinit_here[c_idx] = true;
                    }
                    state[c_idx] = if is_zero {
                        SlotState::Null
                    } else {
                        SlotState::Unknown
                    };
                }
                _ => {}
            }
        }
        if let Some(ValOrigin::ElemSlot(c_idx)) = val_origins.get(dst_ptr).cloned() {
            loaded_values.retain(|_, (owner, _)| *owner != c_idx);
            if !is_zero {
                reinit_here[c_idx] = true;
            }
            state[c_idx] = if is_zero {
                SlotState::Null
            } else {
                SlotState::Unknown
            };
            return;
        }
        if is_zero
            && let Some(ValOrigin::PayloadPath(c_idx, path)) = val_origins.get(dst_ptr).cloned()
        {
            if let SlotState::Matched {
                case_id,
                mut moved_mask,
            } = state[c_idx]
                && let Some(Some(spec)) = metas[c_idx].specs.get(case_id)
            {
                for (bit, leaf) in spec.leaves.iter().enumerate() {
                    if leaf.path.starts_with(&path) {
                        moved_mask |= 1u64 << bit;
                    }
                }
                if moved_mask == spec.required_mask {
                    state[c_idx] = SlotState::EmptyShell {
                        case_id: Some(case_id),
                        guaranteed_nonnull: (!backedge_here || reinit_here[c_idx])
                            && !loop_enclosed[c_idx],
                    };
                } else {
                    state[c_idx] = SlotState::Matched {
                        case_id,
                        moved_mask,
                    };
                }
            }
            return;
        }
        if let Some((_, val_ssa)) = val_part.rsplit_once(' ') {
            let val_ssa = val_ssa.trim();
            if let Some(origin) = field_val_origins.get(val_ssa).cloned() {
                val_slot_forwards
                    .entry(dst_ptr.to_owned())
                    .and_modify(|slot| {
                        if slot.as_ref() != Some(&origin) {
                            *slot = None;
                        }
                    })
                    .or_insert(Some(origin));
            } else {
                val_slot_forwards.insert(dst_ptr.to_owned(), None);
            }
        }
        if let Some(src_ptr) = val_part.strip_prefix("ptr ") {
            let src_ptr = src_ptr.trim();
            let mut cleared = false;
            for (c_idx, src) in candidates.iter().enumerate() {
                let matches_slot = match src {
                    ReuseSource::Scalar { slot, .. } | ReuseSource::TupleElem { slot, .. } => {
                        slot == src_ptr
                    }
                };
                if matches_slot
                    || matches!(val_origins.get(src_ptr), Some(ValOrigin::ElemSlot(idx)) if *idx == c_idx)
                {
                    state[c_idx] = SlotState::Unknown;
                    loaded_values.retain(|_, (owner, _)| *owner != c_idx);
                    cleared = true;
                }
            }
            if cleared {
                ptr_forwards.insert(dst_ptr.to_owned(), None);
                return;
            }
            if let Some(origin @ ValOrigin::PayloadPath(..)) = val_origins.get(src_ptr) {
                let origin = origin.clone();
                ptr_forwards
                    .entry(dst_ptr.to_owned())
                    .and_modify(|slot| {
                        if slot.as_ref() != Some(&origin) {
                            *slot = None;
                        }
                    })
                    .or_insert(Some(origin));
            } else {
                ptr_forwards.insert(dst_ptr.to_owned(), None);
            }
        }
    }
}

fn expr_constructs_matching(expr: &TypedExpr, matches_ty: &impl Fn(&Type) -> bool) -> bool {
    let mut found = matches!(expr.kind, TypedExprKind::Construct { .. }) && matches_ty(&expr.ty);
    if !found {
        let _ = expr.try_for_each_child(&mut |child| {
            if expr_constructs_matching(child, matches_ty) {
                found = true;
            }
            Ok(())
        });
    }
    found
}

fn arm_matched_cases(arm: &crate::check::TypedMatchArm, subject_id: usize) -> Option<Vec<usize>> {
    let mut cases = Vec::new();
    for alt in &arm.alternatives {
        let mut alt_case = None;
        for step in &alt.steps {
            if let crate::check::PatternStep::Test(cond) = step
                && let TypedExprKind::Binary(BinaryOp::Equal, left, right) = &cond.kind
                && let TypedExprKind::UnionTag(inner) = &left.kind
                && matches!(inner.kind, TypedExprKind::Local(id) if id == subject_id)
                && let TypedExprKind::Int(case_id) = right.kind
                && let Ok(case_idx) = usize::try_from(case_id)
            {
                alt_case = Some(case_idx);
                break;
            }
        }
        cases.push(alt_case?);
    }
    (!cases.is_empty()).then_some(cases)
}

fn expr_has_try(expr: &TypedExpr) -> bool {
    let mut found = matches!(expr.kind, TypedExprKind::Try(_));
    if !found {
        let _ = expr.try_for_each_child(&mut |child| {
            if expr_has_try(child) {
                found = true;
            }
            Ok(())
        });
    }
    found
}

fn compute_dominators(num_blocks: usize, succs: &[Vec<usize>]) -> Vec<Vec<bool>> {
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
    for (b, targets) in succs.iter().enumerate() {
        for &t in targets {
            preds[t].push(b);
        }
    }
    // BFS reachability from entry block 0.
    let mut reachable = vec![false; num_blocks];
    if num_blocks > 0 {
        let mut queue = std::collections::VecDeque::from([0usize]);
        reachable[0] = true;
        while let Some(b) = queue.pop_front() {
            for &s in &succs[b] {
                if !reachable[s] {
                    reachable[s] = true;
                    queue.push_back(s);
                }
            }
        }
    }
    let mut dom: Vec<Vec<bool>> = (0..num_blocks)
        .map(|b| {
            if b == 0 {
                let mut row = vec![false; num_blocks];
                row[0] = true;
                row
            } else {
                vec![reachable[b]; num_blocks]
            }
        })
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for b in 1..num_blocks {
            if !reachable[b] {
                continue;
            }
            let mut next = vec![true; num_blocks];
            let mut any_pred = false;
            for &p in &preds[b] {
                if !reachable[p] {
                    continue;
                }
                any_pred = true;
                for i in 0..num_blocks {
                    next[i] &= dom[p][i];
                }
            }
            if !any_pred {
                continue;
            }
            next[b] = true;
            if next != dom[b] {
                dom[b] = next;
                changed = true;
            }
        }
    }
    dom
}

fn ssa_token_in(text: &str, needle: &str) -> bool {
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        let after_ok = bytes
            .get(end)
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-')));
        if after_ok {
            return true;
        }
        cursor = start + 1;
    }
    false
}

fn paths_overlap(a: &[usize], b: &[usize]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DeferredInsertPoint {
    BeforeDropCall { line_idx: usize, node_ssa: String },
    BeforeJump { line_idx: usize, slot: String },
}

/// PM41 (FP-E04): removes eager moved-field null-clear stores from headerless recursive-union
/// match decompositions on hot reuse/fast-free paths, and emits deferred null-clears immediately
/// before any reachable fallback generic destructor (`@"tz.drop.rec.*"` / `@tz.rec.drop`), such as
/// when `MAX_REUSE_IR_LINES` is exceeded or an early exit skips cell reuse.
pub(super) fn defer_moved_field_null_clears(
    module: &CheckedModule,
    function: &CheckedFunction,
    allocas: &[String],
    lines: &mut [String],
    globals: &Globals,
) {
    const MAX_DEFER_LINES: usize = 20_000;
    if globals.drop_plan == DropPlanMode::Audit
        || globals.debug.is_some()
        || !crate::check::domain_calls(module).is_empty()
        || lines.len() > MAX_DEFER_LINES
        || lines.iter().any(|l| l.contains('\n'))
        || !lines.iter().any(|l| l.contains("%\"tz.rec.node."))
        || !lines
            .iter()
            .any(|l| l.contains("zeroinitializer") || l.contains("store ptr null,"))
        || expr_has_try(&function.body)
    {
        return;
    }

    // Collect headerless `!user_drop` recursive union node types and their payload field index.
    let mut headerless_nodes: BTreeMap<String, usize> = BTreeMap::new();
    for ty in &globals.recursive_types {
        let Type::Union(id, _) = ty else { continue };
        if module.unions[*id].user_drop {
            continue;
        }
        let payload_field = match node_layout(ty, module) {
            NodeLayout::HeaderlessTagless { .. } => 0usize,
            NodeLayout::HeaderlessTagged { .. } => 1usize,
            NodeLayout::Generic => continue,
        };
        headerless_nodes.insert(node_type(ty, module), payload_field);
    }
    if headerless_nodes.is_empty() {
        return;
    }

    // Identify unescaped `alloca ptr` slots that only ever appear in `load ptr, ptr %slot`
    // and `store ptr <val>, ptr %slot` (with `<val> != %slot`).
    let mut candidate_slots: BTreeSet<String> = BTreeSet::new();
    for alloca in allocas {
        if let Some((lhs, rhs)) = alloca.split_once(" = ")
            && rhs.trim().starts_with("alloca ptr")
        {
            candidate_slots.insert(lhs.trim().to_owned());
        }
    }
    if candidate_slots.is_empty() {
        return;
    }
    for raw in lines.iter() {
        let inst = clean_ir_inst(raw);
        if !inst.contains('%') {
            continue;
        }
        // Fast filter: only check slots actually mentioned on this line.
        let mut to_remove = Vec::new();
        for slot in &candidate_slots {
            if !ssa_token_in(inst, slot) {
                continue;
            }
            let ok = if let Some((_, rhs)) = inst.split_once(" = ") {
                rhs.trim() == format!("load ptr, ptr {slot}")
            } else if let Some(rest) = inst.strip_prefix("store ptr ")
                && let Some((val, dst)) = rest.rsplit_once(", ptr ")
            {
                dst.trim() == slot && val.trim() != slot
            } else {
                false
            };
            if !ok {
                to_remove.push(slot.clone());
            }
        }
        for slot in to_remove {
            candidate_slots.remove(&slot);
        }
        if candidate_slots.is_empty() {
            return;
        }
    }

    let (blocks, block_index) = parse_ir_blocks(lines);
    let num_blocks = blocks.len();
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); num_blocks];
    for (b_idx, block) in blocks.iter().enumerate() {
        match &block.term {
            IrTerm::Open | IrTerm::Exit => {}
            IrTerm::Jump(target) => {
                if let Some(&t) = block_index.get(target) {
                    succs[b_idx].push(t);
                }
            }
            IrTerm::Cond { yes, no, .. } => {
                if let Some(&t) = block_index.get(yes) {
                    succs[b_idx].push(t);
                }
                if let Some(&t) = block_index.get(no)
                    && !succs[b_idx].contains(&t)
                {
                    succs[b_idx].push(t);
                }
            }
            IrTerm::Switch { default, cases, .. } => {
                if let Some(&t) = block_index.get(default) {
                    succs[b_idx].push(t);
                }
                for &(_, target) in cases {
                    if let Some(&t) = block_index.get(target)
                        && !succs[b_idx].contains(&t)
                    {
                        succs[b_idx].push(t);
                    }
                }
            }
        }
    }
    let dom = compute_dominators(num_blocks, &succs);

    // Build global SSA origins across the whole function for loads from `candidate_slots` and
    // GEPs into headerless recursive union nodes.
    #[derive(Clone)]
    struct GepInfo {
        slot: String,
        node_ty: String,
        payload_field: usize,
        path: Vec<usize>,
        steps: Vec<(String, String)>,
    }

    let mut load_slot: BTreeMap<String, String> = BTreeMap::new();
    let mut gep_info: BTreeMap<String, GepInfo> = BTreeMap::new();
    let mut tag_gep_slot: BTreeMap<String, String> = BTreeMap::new();
    let mut zero_stores: Vec<(usize, usize, usize, String, String, GepInfo)> = Vec::new();

    for (b_idx, block) in blocks.iter().enumerate() {
        for (inst_pos, &(line_idx, inst)) in block.insts.iter().enumerate() {
            if let Some((lhs, rhs)) = inst.split_once(" = ") {
                let lhs = lhs.trim();
                let rhs = rhs.trim();
                if let Some(ptr_op) = rhs.strip_prefix("load ptr, ptr ") {
                    let ptr_op = ptr_op.trim();
                    if candidate_slots.contains(ptr_op) {
                        load_slot.insert(lhs.to_owned(), ptr_op.to_owned());
                    }
                } else if let Some(after_inbounds) = rhs.strip_prefix("getelementptr inbounds ") {
                    if let Some((ty_part, rest)) = after_inbounds.rsplit_once(", ptr ")
                        && let Some((base_ptr, idx_part)) = rest.split_once(", ")
                    {
                        let ty_part = ty_part.trim();
                        let base_ptr = base_ptr.trim();
                        if let Some(&payload_field) = headerless_nodes.get(ty_part)
                            && let Some(slot) = load_slot.get(base_ptr)
                        {
                            let expected_payload = format!("i32 0, i32 {payload_field}");
                            if idx_part.trim() == expected_payload {
                                gep_info.insert(
                                    lhs.to_owned(),
                                    GepInfo {
                                        slot: slot.clone(),
                                        node_ty: ty_part.to_owned(),
                                        payload_field,
                                        path: Vec::new(),
                                        steps: vec![(
                                            ty_part.to_owned(),
                                            format!(", i32 0, i32 {payload_field}"),
                                        )],
                                    },
                                );
                            } else if payload_field == 1 && idx_part.trim() == "i32 0, i32 0" {
                                tag_gep_slot.insert(lhs.to_owned(), slot.clone());
                            }
                        } else if let Some(parent) = gep_info.get(base_ptr).cloned()
                            && let Some(step_idx) = parse_last_gep_index(rhs, base_ptr)
                        {
                            let mut next = parent;
                            next.path.push(step_idx);
                            next.steps
                                .push((ty_part.to_owned(), format!(", {}", idx_part.trim())));
                            gep_info.insert(lhs.to_owned(), next);
                        }
                    }
                }
            } else if let Some(rest) = inst.strip_prefix("store ")
                && let Some((val_part, dst_ptr)) = rest.rsplit_once(", ptr ")
            {
                let val_part = val_part.trim();
                let dst_ptr = dst_ptr.trim();
                let stored_ty = if val_part == "ptr null" || val_part == "ptr zeroinitializer" {
                    Some("ptr")
                } else {
                    val_part.strip_suffix(" zeroinitializer")
                };
                if let Some(stored_ty) = stored_ty
                    && let Some(info) = gep_info.get(dst_ptr)
                    && !info.path.is_empty()
                {
                    zero_stores.push((
                        b_idx,
                        inst_pos,
                        line_idx,
                        dst_ptr.to_owned(),
                        stored_ty.trim().to_owned(),
                        info.clone(),
                    ));
                }
            }
        }
    }

    if zero_stores.is_empty() {
        return;
    }

    let mut lines_to_clear: Vec<usize> = Vec::new();
    let mut deferred_emits: BTreeMap<DeferredInsertPoint, Vec<DeferredNullClear>> = BTreeMap::new();

    for (b_l, pos_l, line_l, field_ptr, stored_ty, info) in zero_stores {
        // Forward CFG analysis starting right after `line_l` in `b_l`.
        // State per block entry: `(slot_live, live_aliases)`.
        let mut safe = true;
        let mut targets: Vec<DeferredInsertPoint> = Vec::new();

        // Map `alias_ssa -> root_alias_set` so phi nodes joining a node alias with a fresh alloc
        // clear all underlying aliases when the phi's whole payload is overwritten.
        let mut alias_gep_path: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
        let mut alias_tag_gep: BTreeMap<String, String> = BTreeMap::new();
        let mut phi_parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut cond_is_null: BTreeMap<String, (String, bool)> = BTreeMap::new();

        let mut in_slot_live = vec![false; num_blocks];
        let mut in_aliases: Vec<BTreeSet<String>> = vec![BTreeSet::new(); num_blocks];
        let mut visited_entry = vec![false; num_blocks];
        let mut worklist: std::collections::VecDeque<(usize, usize, bool, BTreeSet<String>)> =
            std::collections::VecDeque::new();

        worklist.push_back((b_l, pos_l + 1, true, BTreeSet::new()));

        let mut step_budget = 4_096usize;
        while let Some((b_idx, start_pos, mut slot_live, mut live_aliases)) = worklist.pop_front() {
            if step_budget == 0 {
                safe = false;
                break;
            }
            step_budget -= 1;

            for &(line_idx, inst) in &blocks[b_idx].insts[start_pos..] {
                if !slot_live && live_aliases.is_empty() {
                    break;
                }
                if ssa_token_in(inst, &field_ptr) {
                    safe = false;
                    break;
                }

                if let Some((lhs, rhs)) = inst.split_once(" = ") {
                    let lhs = lhs.trim();
                    let rhs = rhs.trim();
                    if let Some(ptr_op) = rhs.strip_prefix("load ptr, ptr ") {
                        let ptr_op = ptr_op.trim();
                        if ptr_op == info.slot {
                            if slot_live {
                                live_aliases.insert(lhs.to_owned());
                            }
                            continue;
                        }
                        if let Some((owner, path)) = alias_gep_path.get(ptr_op) {
                            if live_aliases.contains(owner) && paths_overlap(path, &info.path) {
                                safe = false;
                                break;
                            }
                            continue;
                        }
                        if let Some(g) = gep_info.get(ptr_op) {
                            if slot_live
                                && g.slot == info.slot
                                && paths_overlap(&g.path, &info.path)
                            {
                                safe = false;
                                break;
                            }
                            continue;
                        }
                    } else if rhs.starts_with("load ")
                        && let Some((_, ptr_op)) = rhs.rsplit_once(", ptr ")
                    {
                        let ptr_op = ptr_op.trim();
                        if alias_tag_gep.contains_key(ptr_op)
                            || tag_gep_slot.get(ptr_op) == Some(&info.slot)
                        {
                            continue;
                        }
                        if let Some((owner, path)) = alias_gep_path.get(ptr_op) {
                            if live_aliases.contains(owner) && paths_overlap(path, &info.path) {
                                safe = false;
                                break;
                            }
                            continue;
                        }
                        if let Some(g) = gep_info.get(ptr_op) {
                            if slot_live
                                && g.slot == info.slot
                                && paths_overlap(&g.path, &info.path)
                            {
                                safe = false;
                                break;
                            }
                            continue;
                        }
                    } else if let Some(after_inbounds) = rhs.strip_prefix("getelementptr inbounds ")
                        && let Some((ty_part, rest)) = after_inbounds.rsplit_once(", ptr ")
                        && let Some((base_ptr, idx_part)) = rest.split_once(", ")
                    {
                        let ty_part = ty_part.trim();
                        let base_ptr = base_ptr.trim();
                        if live_aliases.contains(base_ptr) {
                            if ty_part == info.node_ty {
                                let expected_payload = format!("i32 0, i32 {}", info.payload_field);
                                if idx_part.trim() == expected_payload {
                                    alias_gep_path
                                        .insert(lhs.to_owned(), (base_ptr.to_owned(), Vec::new()));
                                    continue;
                                } else if info.payload_field == 1
                                    && idx_part.trim() == "i32 0, i32 0"
                                {
                                    alias_tag_gep.insert(lhs.to_owned(), base_ptr.to_owned());
                                    continue;
                                }
                            }
                            safe = false;
                            break;
                        }
                        if let Some((owner, base_path)) = alias_gep_path.get(base_ptr).cloned() {
                            if let Some(step_idx) = parse_last_gep_index(rhs, base_ptr) {
                                let mut next_path = base_path;
                                next_path.push(step_idx);
                                alias_gep_path.insert(lhs.to_owned(), (owner, next_path));
                                continue;
                            }
                            safe = false;
                            break;
                        }
                    } else if let Some(rest) = rhs.strip_prefix("phi ptr ") {
                        let mut parents = Vec::new();
                        for alias in &live_aliases {
                            if ssa_token_in(rest, alias) {
                                parents.push(alias.clone());
                            }
                        }
                        if !parents.is_empty() {
                            live_aliases.insert(lhs.to_owned());
                            phi_parents.insert(lhs.to_owned(), parents);
                        }
                        continue;
                    } else if let Some(rest) = rhs.strip_prefix("icmp eq ptr ")
                        && let Some(op) = rest.strip_suffix(", null")
                        && live_aliases.contains(op.trim())
                    {
                        cond_is_null.insert(lhs.to_owned(), (op.trim().to_owned(), true));
                        continue;
                    } else if let Some(rest) = rhs.strip_prefix("icmp ne ptr ")
                        && let Some(op) = rest.strip_suffix(", null")
                        && live_aliases.contains(op.trim())
                    {
                        cond_is_null.insert(lhs.to_owned(), (op.trim().to_owned(), false));
                        continue;
                    }

                    // Any other instruction referencing a live alias or its GEPs is unsafe.
                    if live_aliases.iter().any(|a| ssa_token_in(rhs, a))
                        || alias_gep_path
                            .iter()
                            .any(|(g, (o, _))| live_aliases.contains(o) && ssa_token_in(rhs, g))
                    {
                        safe = false;
                        break;
                    }
                } else if let Some(rest) = inst.strip_prefix("store ")
                    && let Some((val_part, dst_ptr)) = rest.rsplit_once(", ptr ")
                {
                    let val_part = val_part.trim();
                    let dst_ptr = dst_ptr.trim();
                    if dst_ptr == info.slot {
                        if live_aliases.iter().any(|a| ssa_token_in(val_part, a)) {
                            safe = false;
                            break;
                        }
                        slot_live = false;
                        continue;
                    }
                    if live_aliases.iter().any(|a| ssa_token_in(val_part, a))
                        || alias_gep_path.iter().any(|(g, (o, _))| {
                            live_aliases.contains(o) && ssa_token_in(val_part, g)
                        })
                    {
                        safe = false;
                        break;
                    }
                    if alias_tag_gep.contains_key(dst_ptr) {
                        continue;
                    }
                    if let Some((owner, path)) = alias_gep_path.get(dst_ptr).cloned()
                        && live_aliases.contains(&owner)
                    {
                        if path.is_empty() || path == info.path {
                            // Whole payload or exact field overwritten on `owner`.
                            live_aliases.remove(&owner);
                            if let Some(parents) = phi_parents.get(&owner) {
                                for p in parents {
                                    live_aliases.remove(p);
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(g) = gep_info.get(dst_ptr)
                        && g.slot == info.slot
                    {
                        continue;
                    }
                } else if inst.starts_with("call ") {
                    let mut handled = false;
                    if let Some(arg) = inst
                        .strip_prefix("call void @tz.free(ptr ")
                        .and_then(|s| s.strip_suffix(')'))
                        .or_else(|| {
                            inst.strip_prefix("call void @tz.free.sized(ptr ")
                                .and_then(|s| s.split(',').next())
                        })
                    {
                        let arg = arg.trim();
                        if live_aliases.remove(arg) {
                            if let Some(parents) = phi_parents.get(arg) {
                                for p in parents {
                                    live_aliases.remove(p);
                                }
                            }
                            handled = true;
                        }
                    } else if let Some(arg) = inst
                        .strip_prefix("call void @\"tz.drop.rec.")
                        .and_then(|s| s.split_once("(ptr "))
                        .and_then(|(_, rest)| rest.strip_suffix(')'))
                        .or_else(|| {
                            inst.strip_prefix("call void @tz.rec.drop(ptr ")
                                .and_then(|s| s.strip_suffix(')'))
                        })
                    {
                        let arg = arg.trim();
                        if live_aliases.remove(arg) {
                            if let Some(parents) = phi_parents.get(arg) {
                                for p in parents {
                                    live_aliases.remove(p);
                                }
                            }
                            if dom[b_idx][b_l] {
                                targets.push(DeferredInsertPoint::BeforeDropCall {
                                    line_idx,
                                    node_ssa: arg.to_owned(),
                                });
                                handled = true;
                            } else {
                                safe = false;
                                break;
                            }
                        }
                    }
                    if !handled
                        && (live_aliases.iter().any(|a| ssa_token_in(inst, a))
                            || alias_gep_path.iter().any(|(g, (o, _))| {
                                live_aliases.contains(o) && ssa_token_in(inst, g)
                            }))
                    {
                        safe = false;
                        break;
                    }
                } else if live_aliases.iter().any(|a| ssa_token_in(inst, a)) {
                    safe = false;
                    break;
                }
            }
            if !safe {
                break;
            }
            if !slot_live && live_aliases.is_empty() {
                continue;
            }
            match &blocks[b_idx].term {
                IrTerm::Open => {
                    safe = false;
                    break;
                }
                IrTerm::Exit => {
                    let is_unreachable = blocks[b_idx]
                        .term_line
                        .is_some_and(|l| clean_ir_inst(&lines[l]) == "unreachable");
                    if !is_unreachable {
                        // A `ret` reached while `%slot` or an alias is still live without being
                        // overwritten/freed is conservatively unsafe.
                        safe = false;
                        break;
                    }
                }
                IrTerm::Jump(target) => {
                    let Some(&t_idx) = block_index.get(target) else {
                        safe = false;
                        break;
                    };
                    if t_idx == b_l {
                        safe = false;
                        break;
                    }
                    // If jumping unconditionally from a block dominated by `b_l` into a shared
                    // merge block NOT dominated by `b_l`, flush the deferred null-clear on this
                    // cold edge before entering the merge block!
                    if slot_live && live_aliases.is_empty() && dom[b_idx][b_l] && !dom[t_idx][b_l] {
                        if let Some(term_line) = blocks[b_idx].term_line {
                            targets.push(DeferredInsertPoint::BeforeJump {
                                line_idx: term_line,
                                slot: info.slot.clone(),
                            });
                            continue;
                        }
                    }
                    let mut changed = !visited_entry[t_idx];
                    visited_entry[t_idx] = true;
                    if slot_live && !in_slot_live[t_idx] {
                        in_slot_live[t_idx] = true;
                        changed = true;
                    }
                    for a in &live_aliases {
                        if in_aliases[t_idx].insert(a.clone()) {
                            changed = true;
                        }
                    }
                    if changed {
                        worklist.push_back((
                            t_idx,
                            0,
                            in_slot_live[t_idx],
                            in_aliases[t_idx].clone(),
                        ));
                    }
                }
                IrTerm::Cond { cond, yes, no } => {
                    let null_branch = cond_is_null.get(*cond).cloned();
                    for (branch_is_yes, target) in [(true, *yes), (false, *no)] {
                        let Some(&t_idx) = block_index.get(target) else {
                            safe = false;
                            break;
                        };
                        if t_idx == b_l {
                            safe = false;
                            break;
                        }
                        let mut branch_aliases = live_aliases.clone();
                        let mut branch_slot_live = slot_live;
                        if let Some((ref checked_alias, is_eq_null)) = null_branch
                            && branch_is_yes == is_eq_null
                        {
                            // On the branch where `checked_alias == null`, both the alias and the
                            // slot holding it are null.
                            branch_aliases.remove(checked_alias);
                            branch_slot_live = false;
                        }
                        if !branch_slot_live && branch_aliases.is_empty() {
                            continue;
                        }
                        let mut changed = !visited_entry[t_idx];
                        visited_entry[t_idx] = true;
                        if branch_slot_live && !in_slot_live[t_idx] {
                            in_slot_live[t_idx] = true;
                            changed = true;
                        }
                        for a in &branch_aliases {
                            if in_aliases[t_idx].insert(a.clone()) {
                                changed = true;
                            }
                        }
                        if changed {
                            worklist.push_back((
                                t_idx,
                                0,
                                in_slot_live[t_idx],
                                in_aliases[t_idx].clone(),
                            ));
                        }
                    }
                }
                IrTerm::Switch { default, cases, .. } => {
                    let mut all_targets = vec![*default];
                    for &(_, target) in cases {
                        if !all_targets.contains(&target) {
                            all_targets.push(target);
                        }
                    }
                    for target in all_targets {
                        let Some(&t_idx) = block_index.get(target) else {
                            safe = false;
                            break;
                        };
                        if t_idx == b_l {
                            safe = false;
                            break;
                        }
                        let mut changed = !visited_entry[t_idx];
                        visited_entry[t_idx] = true;
                        if slot_live && !in_slot_live[t_idx] {
                            in_slot_live[t_idx] = true;
                            changed = true;
                        }
                        for a in &live_aliases {
                            if in_aliases[t_idx].insert(a.clone()) {
                                changed = true;
                            }
                        }
                        if changed {
                            worklist.push_back((
                                t_idx,
                                0,
                                in_slot_live[t_idx],
                                in_aliases[t_idx].clone(),
                            ));
                        }
                    }
                }
            }
        }

        if safe {
            lines_to_clear.push(line_l);
            for target in targets {
                let entry = deferred_emits.entry(target).or_default();
                let item = (stored_ty.clone(), info.steps.clone());
                if !entry.contains(&item) {
                    entry.push(item);
                }
            }
        }
    }

    for line_idx in lines_to_clear {
        lines[line_idx].clear();
    }

    let mut dnc_counter = 0usize;
    for (target, items) in deferred_emits {
        let mut prefix = String::new();
        let (target_line, base_node) = match target {
            DeferredInsertPoint::BeforeDropCall { line_idx, node_ssa } => (line_idx, node_ssa),
            DeferredInsertPoint::BeforeJump { line_idx, slot } => {
                let loaded = format!("%tz.dnc.{dnc_counter}");
                dnc_counter += 1;
                let _ = writeln!(prefix, "  {loaded} = load ptr, ptr {slot}");
                (line_idx, loaded)
            }
        };
        for (stored_ty, steps) in items {
            let mut cur_ptr = base_node.clone();
            for (agg_ty, idx_suffix) in steps {
                let next_ptr = format!("%tz.dnc.{dnc_counter}");
                dnc_counter += 1;
                let _ = writeln!(
                    prefix,
                    "  {next_ptr} = getelementptr inbounds {agg_ty}, ptr {cur_ptr}{idx_suffix}"
                );
                cur_ptr = next_ptr;
            }
            let _ = writeln!(prefix, "  store {stored_ty} zeroinitializer, ptr {cur_ptr}");
        }
        prefix.push_str(&lines[target_line]);
        lines[target_line] = prefix;
    }
}

fn is_ast_place(expression: &TypedExpr) -> bool {
    match &expression.kind {
        TypedExprKind::Local(_) | TypedExprKind::Dereference(_) => true,
        TypedExprKind::Field(value, _)
        | TypedExprKind::ListTail(value, _)
        | TypedExprKind::UnionPayload { value, .. } => is_ast_place(value),
        TypedExprKind::Index(value, _) => {
            matches!(
                value.ty,
                Type::Array(_) | Type::List(_) | Type::Vec(_) | Type::FixedArray(..)
            ) && is_ast_place(value)
        }
        _ => false,
    }
}

fn count_local_in(expr: &TypedExpr, target: usize) -> usize {
    let mut count = usize::from(matches!(expr.kind, TypedExprKind::Local(id) if id == target));
    let _ = expr.try_for_each_child(&mut |child| {
        count += count_local_in(child, target);
        Ok(())
    });
    count
}

fn expr_has_borrow_or_slice(expr: &TypedExpr) -> bool {
    let mut found = matches!(
        expr.kind,
        TypedExprKind::Borrow(..) | TypedExprKind::Slice { .. }
    );
    if !found {
        let _ = expr.try_for_each_child(&mut |child| {
            if expr_has_borrow_or_slice(child) {
                found = true;
            }
            Ok(())
        });
    }
    found
}

fn proj_touches_tuple_field(expr: &TypedExpr, subject: usize, field_idx: usize) -> bool {
    let mut found = matches!(
        &expr.kind,
        TypedExprKind::Field(inner, idx)
            if *idx == field_idx && matches!(inner.kind, TypedExprKind::Local(id) if id == subject)
    );
    if !found {
        let _ = expr.try_for_each_child(&mut |child| {
            if proj_touches_tuple_field(child, subject, field_idx) {
                found = true;
            }
            Ok(())
        });
    }
    found
}

fn collect_ast_facts<'a>(
    expr: &'a TypedExpr,
    loop_depth: usize,
    use_counts: &mut BTreeMap<usize, usize>,
    def_depths: &mut BTreeMap<usize, usize>,
    matches: &mut Vec<(&'a crate::check::TypedMatch, usize)>,
) {
    match &expr.kind {
        TypedExprKind::Local(id) => {
            *use_counts.entry(*id).or_insert(0) += 1;
        }
        TypedExprKind::While { condition, body } => {
            collect_ast_facts(condition, loop_depth + 1, use_counts, def_depths, matches);
            collect_ast_facts(body, loop_depth + 1, use_counts, def_depths, matches);
        }
        TypedExprKind::ForRange(fr) => {
            collect_ast_facts(&fr.start, loop_depth, use_counts, def_depths, matches);
            collect_ast_facts(&fr.step, loop_depth, use_counts, def_depths, matches);
            collect_ast_facts(&fr.finish, loop_depth, use_counts, def_depths, matches);
            if !fr.local.mutable {
                def_depths.insert(fr.local.id, loop_depth + 1);
            }
            collect_ast_facts(&fr.body, loop_depth + 1, use_counts, def_depths, matches);
        }
        TypedExprKind::ForEach(fe) => {
            collect_ast_facts(&fe.source, loop_depth, use_counts, def_depths, matches);
            if !fe.local.mutable {
                def_depths.insert(fe.local.id, loop_depth + 1);
            }
            collect_ast_facts(&fe.body, loop_depth + 1, use_counts, def_depths, matches);
        }
        TypedExprKind::Block { bindings, result } => {
            for (local, init) in bindings {
                collect_ast_facts(init, loop_depth, use_counts, def_depths, matches);
                if !local.mutable {
                    def_depths.insert(local.id, loop_depth);
                }
            }
            collect_ast_facts(result, loop_depth, use_counts, def_depths, matches);
        }
        TypedExprKind::Match(m) => {
            collect_ast_facts(&m.value, loop_depth, use_counts, def_depths, matches);
            if !m.local.mutable {
                def_depths.insert(m.local.id, loop_depth);
            }
            matches.push((m, loop_depth));
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    for step in &alt.steps {
                        if let crate::check::PatternStep::Bind(local, _) = step
                            && !local.mutable
                        {
                            def_depths.insert(local.id, loop_depth);
                        }
                        collect_ast_facts(
                            step.expression(),
                            loop_depth,
                            use_counts,
                            def_depths,
                            matches,
                        );
                    }
                    for (local, proj) in &alt.bindings {
                        collect_ast_facts(proj, loop_depth, use_counts, def_depths, matches);
                        if !local.mutable {
                            def_depths.insert(local.id, loop_depth);
                        }
                    }
                }
                if let Some(guard) = &arm.guard {
                    collect_ast_facts(guard, loop_depth, use_counts, def_depths, matches);
                }
                collect_ast_facts(&arm.body, loop_depth, use_counts, def_depths, matches);
            }
        }
        _ => {
            let _ = expr.try_for_each_child(&mut |child| {
                collect_ast_facts(child, loop_depth, use_counts, def_depths, matches);
                Ok(())
            });
        }
    }
}
