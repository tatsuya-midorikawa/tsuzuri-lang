use super::control::Arms;
use super::drop_plan::{Exit, Owned};
use super::inplace::{Convention, PreparedCall};
use super::*;
use crate::optimization_report::{self, Exclusion};

/// Inline stack capacity (in elements) for `WrapSlots::Defer` before spilling to heap (PS25).
const DEFER_INLINE_CAP: u64 = 32;

/// GE35: resolved debug intrinsic binding for a substituted inlined parameter.
enum ParamDebugBinding {
    Declare(String),
    Value { operand: String, expr: &'static str },
}

/// Where a function whose wrapped self calls jump (PS02, PS25) keeps what its rounds set aside. No
/// `return` leaves such a function and a trap runs no drop, so nothing else owns the values here.
#[derive(Clone)]
pub(in crate::llvm) enum WrapSlots {
    /// The slot of the operands that the rounds have folded with `opcode`.
    Accumulate { opcode: &'static str, slot: String },
    /// PS25 Phase 1: the slot of the operands folded with `@llvm.{s|u}{min|max}.{ty}`.
    MinMax { intrinsic: String, slot: String },
    /// PS25 Phase 2: order-preserving deferred operand buffer (inline stack buffer spilling to a
    /// capacity-doubling heap buffer, replayed LIFO at the exit).
    Defer {
        kind: crate::self_tail::DeferKind,
        op: BinaryOp,
        call_on_right: bool,
        site: Option<(Span, usize, usize)>,
        inline: String,
        buf: String,
        len: String,
        cap: String,
        elem_bytes: u64,
    },
    /// The slot of the `Vec` of the heads that wait, in the order of the rounds.
    Cons(String),
    /// The slot of the first node, and the slot of the address that the next node or the value of
    /// the last round goes to: the first slot, then the open field of the newest node.
    Construct { root: String, open: String },
}

/// Shared context for deciding whether a tail-position direct call is a guaranteed `musttail` call
/// (PM09 D1, GE31). Used by both [`FunctionEmitter`] and quadratic-copy analysis (`llvm_quadratic`)
/// so the adoption predicate never diverges from code generation.
pub(in crate::llvm) struct GuaranteedTailContext<'a> {
    pub(in crate::llvm) module: &'a CheckedModule,
    pub(in crate::llvm) tail_groups: &'a [usize],
    pub(in crate::llvm) tail_reusable_byval: &'a BTreeSet<(usize, usize)>,
    pub(in crate::llvm) tail_scratch: &'a tail_scratch::TailScratchPlan,
    pub(in crate::llvm) multiversion: bool,
}

impl<'a> GuaranteedTailContext<'a> {
    fn is_tail_reusable_byval(&self, function: usize, param: usize) -> bool {
        self.tail_reusable_byval.contains(&(function, param))
    }

    /// Whether any jumping self-tail call in `function`'s body rebinds promoted parameter
    /// `param_index` to a local self-tail slot (making `%p{param_index}` point into this stack
    /// frame and therefore unsafe to forward through `musttail`).
    pub(in crate::llvm) fn body_rebinds_promoted_param(
        &self,
        function_id: usize,
        self_tail: Option<&crate::self_tail::Plan>,
        borrowed: &[bool],
        param_index: usize,
    ) -> bool {
        let Some(plan) = self_tail else {
            return false;
        };
        let function = &self.module.functions[function_id];
        let types = self.module.types();
        let param_id = function.parameters[param_index].id;
        let param_mutable = function.parameters[param_index].mutable;
        let mut stack = vec![&function.body];
        while let Some(expr) = stack.pop() {
            let args = plan
                .is_jump_for(expr, function, &types, borrowed)
                .then(|| crate::self_tail::self_call_args(expr, function_id))
                .flatten()
                .map(|(args, _)| args);
            if let Some(args) = args
                && args.len() == function.parameters.len()
            {
                let arg = args[param_index];
                let caller_owned = matches!(arg.kind, TypedExprKind::Static(_))
                    || (!param_mutable
                        && matches!(arg.kind, TypedExprKind::Local(id) if id == param_id));
                if !caller_owned {
                    return true;
                }
            }
            let _ = expr.try_for_each_child(&mut |child| {
                stack.push(child);
                Ok(())
            });
        }
        false
    }

    pub(in crate::llvm) fn guaranteed_tail(
        &self,
        function_id: usize,
        self_tail: Option<&crate::self_tail::Plan>,
        borrowed: &[bool],
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<usize> {
        let count = arguments.len();
        let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
            return None;
        };
        // A call of the function itself is a jump to its loop, or an ordinary call if it holds a borrow.
        if id == function_id || self.tail_groups.is_empty() {
            return None;
        }
        let function = &self.module.functions[function_id];
        let target = &self.module.functions[id];
        let types = self.module.types();
        let (own, other) = (&function.signature, &target.signature);
        let result = llvm_type(&own.result, self.module);
        let same_parameters = own.parameters.len() == other.parameters.len()
            && own
                .parameters
                .iter()
                .zip(&other.parameters)
                .all(|(own, other)| {
                    facts::param_llvm_type(own, self.module)
                        == facts::param_llvm_type(other, self.module)
                });
        let in_tail_scratch = self.tail_scratch.same_group(function_id, id).is_some();
        // PR20 / PR57 UAR safety: `musttail` tears down this stack frame before entering the callee,
        // so any promoted `ptr` argument must be proven to outlive this frame. A read-only one is a
        // static global or an unmodified caller-owned promoted parameter of this function. An owned
        // one is written into the memory that this function got its own parameter in, which the
        // caller of this function keeps until it returns, so both parameters have to be of one type.
        // GD04: groups planned in `tail_scratch` pass scalarized fields in registers and write new
        // aggregate arguments into caller-allocated `%tz.scratch` compartments.
        let promoted_safe = in_tail_scratch
            || other
                .parameters
                .iter()
                .enumerate()
                .all(|(index, param_ty)| {
                    if facts::promoted_param(param_ty, self.module).is_none() {
                        return true;
                    }
                    if facts::promoted_owned_param(param_ty, self.module).is_some() {
                        return own.parameters.get(index) == Some(param_ty);
                    }
                    if self.is_tail_reusable_byval(id, index) {
                        return self.is_tail_reusable_byval(function_id, index)
                            && own.parameters.get(index) == Some(param_ty);
                    }
                    let Some(argument) = arguments.get(index) else {
                        return false;
                    };
                    match argument.kind {
                        TypedExprKind::Static(_) => true,
                        TypedExprKind::Local(local_id) => function
                            .parameters
                            .iter()
                            .enumerate()
                            .any(|(param_index, param)| {
                                param.id == local_id
                                    && !param.mutable
                                    && facts::promoted_byval_param(&param.ty, self.module).is_some()
                                    && !self.is_tail_reusable_byval(function_id, param_index)
                                    && !self.body_rebinds_promoted_param(
                                        function_id,
                                        self_tail,
                                        borrowed,
                                        param_index,
                                    )
                            }),
                        _ => false,
                    }
                });
        // `@cpu` functions become stubs that call a version, which no `musttail` can reach through.
        let dispatched = self.multiversion && (function.origin.cpu != 0 || target.origin.cpu != 0);
        let ok = self.tail_groups[id] == self.tail_groups[function_id]
            && count == target.parameters.len()
            && same_parameters
            && promoted_safe
            && function.capture_count == 0
            && target.capture_count == 0
            && !function.is_once
            && !target.is_once
            && !dispatched
            && !own
                .parameters
                .iter()
                .chain(&other.parameters)
                .any(|ty| ty.carries_loans(&types))
            && !other.result.carries_loans(&types)
            && result == llvm_type(&other.result, self.module)
            && escape::guaranteed_result(&own.result)
            && escape::guaranteed_result(&other.result);
        if ok {
            debug_assert!(
                matches!(
                    result.as_str(),
                    "i1" | "i8" | "i16" | "i32" | "i64" | "float" | "double"
                ),
                "a guaranteed result is a scalar: {result}"
            );
        }
        ok.then_some(id)
    }

    pub(in crate::llvm) fn has_guaranteed_tail_in(
        &self,
        function_id: usize,
        self_tail: Option<&crate::self_tail::Plan>,
        borrowed: &[bool],
        expression: &TypedExpr,
    ) -> bool {
        match &expression.kind {
            TypedExprKind::Block { result, .. } => {
                self.has_guaranteed_tail_in(function_id, self_tail, borrowed, result)
            }
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.has_guaranteed_tail_in(function_id, self_tail, borrowed, then_branch)
                    || self.has_guaranteed_tail_in(function_id, self_tail, borrowed, else_branch)
            }
            TypedExprKind::Match(m) => m.arms.iter().any(|arm| {
                self.has_guaranteed_tail_in(function_id, self_tail, borrowed, &arm.body)
            }),
            TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, _, right) => {
                self.has_guaranteed_tail_in(function_id, self_tail, borrowed, right)
            }
            TypedExprKind::Call(callee, arguments) => self
                .guaranteed_tail(function_id, self_tail, borrowed, callee, arguments)
                .is_some(),
            TypedExprKind::Binary(BinaryOp::Pipe, argument, callee) => self
                .guaranteed_tail(
                    function_id,
                    self_tail,
                    borrowed,
                    callee,
                    std::slice::from_ref(argument.as_ref()),
                )
                .is_some(),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(in crate::llvm) struct OwnedCallArgs {
    staged_slots: Vec<String>,
    staged_drop_entries: Vec<(usize, String)>,
    direct_locals: Vec<(usize, String)>,
    borrowed_slots: Vec<String>,
    /// The slots made for arguments that come back in them (PR64).
    pub(in crate::llvm) made: Vec<String>,
}

impl<'a, 'b> FunctionEmitter<'a, 'b> {
    pub(in crate::llvm) fn new(
        module: &'a CheckedModule,
        function: &'a CheckedFunction,
        function_id: usize,
        builtins: &'b mut Builtins,
        intrinsics: &'b mut BTreeSet<String>,
        globals: &'b mut Globals,
        specializations: &'b mut Specializations,
    ) -> Self {
        let saved_body = specializations.begin_body(function_id);
        let counted = globals.coverage.is_some() && crate::coverage::counted(function);
        let overflow_body = globals
            .overflow
            .as_ref()
            .is_some_and(|report| report.covers(function));
        // PB57: the copy of a function that the report covers keeps its sites in a body that the
        // report does not cover.
        let overflow_counted = overflow_body
            || globals.overflow.as_ref().is_some_and(|report| {
                module
                    .inlined
                    .has_copy_of(&function.body, |id| report.covers(&module.functions[id]))
            });
        let native_windows = !globals.wasm && crate::target::current_platform().windows();
        let symbol = format!(
            "@tz.fn.{}",
            globals
                .function_names
                .get(function_id)
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || std::borrow::Cow::Owned(function.qualified_name()),
                    |name| std::borrow::Cow::Borrowed(name.as_str()),
                )
        );
        Self {
            module,
            function,
            function_id,
            native_windows,
            symbol,
            specializations,
            saved_body,
            known_closures: BTreeMap::new(),
            known_field_closures: BTreeMap::new(),
            // An owned function's environment outlives each call (B07).
            borrowed_locals: if function.owned_captures {
                function.parameters[..function.capture_count]
                    .iter()
                    .map(|parameter| parameter.id)
                    .collect()
            } else {
                BTreeSet::new()
            },
            loop_items: BTreeSet::new(),
            lent_closures: Vec::new(),
            borrowed_field_paths: BTreeMap::new(),
            borrowed_slot_paths: BTreeMap::new(),
            owned_callback_captures: BTreeMap::new(),
            preserve_borrowed_fields: false,
            readonly_byval_locals: BTreeSet::new(),
            mutable_locals: BTreeSet::new(),
            self_tail_slots: BTreeMap::new(),
            mutated_locals: BTreeSet::new(),
            single_use: BTreeSet::new(),
            last_uses: last_use::LastUses::default(),
            moving_bindings: BTreeSet::new(),
            staying: BTreeSet::new(),
            staying_arrays: BTreeSet::new(),
            staying_vecs: BTreeMap::new(),
            buffer_bytes: 0,
            frame_bytes_used: 0,
            unmarked_frames: 0,
            heap_initializer: false,
            array_heap_initializer: false,
            vec_max_pushes: None,
            ranges: crate::ranges::RangeFacts::default(),
            self_tail: None,
            wrap: None,
            two_level_list: None,
            array_bases: BTreeMap::new(),
            borrowed_worker: false,
            join_sink: false,
            builtins,
            intrinsics,
            globals,
            current_span: module.inlined.body_span(function_id, function.body.span),
            debug_span: None,
            trap_kind: None,
            drop_pending: None,
            clone_pending: None,
            outlined_drop_root: None,
            outlined_clone_root: None,
            lines: Vec::new(),
            allocas: Vec::new(),
            return_exits: return_slot::Exits::default(),
            debug_declarations: Vec::new(),
            debug_scope: None,
            debug_switch: false,
            debug_allocas: BTreeSet::new(),
            debug_local_types: BTreeMap::new(),
            emitted_debug_instances: BTreeSet::new(),
            emitted_inlined_chains: BTreeSet::new(),
            declared_inlined_params: BTreeSet::new(),
            locals: BTreeMap::new(),
            ssa_locals: BTreeMap::new(),
            scalar_param_values: BTreeMap::new(),
            has_loop_prologue: true,
            unowned_ssa: BTreeSet::new(),
            unowned_slots: BTreeSet::new(),
            moved_slots: BTreeSet::new(),
            assumed_nonneg_entry: BTreeSet::new(),
            assumed_nonneg_block: BTreeSet::new(),
            drop_plan: drop_plan::DropPlan::default(),
            written_moves: BTreeMap::new(),
            match_arm_dead: std::cell::OnceCell::new(),
            audited_moves: BTreeMap::new(),
            auditing: false,
            hands_over: true,
            plan_failed: false,
            givers: BTreeSet::new(),
            assign_back: None,
            meeting_slots: BTreeSet::new(),
            part_slots: BTreeMap::new(),
            homes: BTreeMap::new(),
            homes_written: false,
            part_spots: BTreeMap::new(),
            ends_body: false,
            convention: None,
            entry_lines: Vec::new(),
            deferred_splits: BTreeMap::new(),
            deferred_split_lengths: BTreeMap::new(),
            deferred_joins: BTreeMap::new(),
            virtual_concats: BTreeMap::new(),
            immutable_inits: BTreeMap::new(),
            addressed_locals: None,
            next_value: 0,
            next_block: 0,
            block: "entry".into(),
            back_edges: Vec::new(),
            scopes: vec![Vec::new()],
            loop_targets: Vec::new(),
            try_targets: Vec::new(),
            has_early_return: crate::ranges::body_has_early_return(&function.body),
            ensures_target: None,
            caught: Vec::new(),
            temporaries: Vec::new(),
            frame_slots: BTreeMap::new(),
            frame_locals: BTreeMap::new(),
            counted,
            overflow_counted,
            overflow_body,
            #[cfg(debug_assertions)]
            note_copies: false,
        }
    }

    pub(in crate::llvm) fn specialized(mut self, id: usize, key: &Specialization) -> Self {
        self.symbol = format!("@tz.specialized.{id}");
        self.borrowed_worker = key.borrowed != 0;
        // The caller retains these immutable payloads; owning temporaries still use normal drops.
        for parameter in &self.function.parameters[..key.borrowed] {
            self.borrowed_locals.insert(parameter.id);
        }
        let owned_map: BTreeMap<call_specialization::CallbackSlot, Vec<usize>> =
            key.owned_captures.iter().cloned().collect();
        for (slot, target) in &key.callbacks {
            let local = self.function.parameters[slot.param].id;
            let owned = owned_map.get(slot).cloned().unwrap_or_default();
            if slot.path.is_empty() {
                self.known_closures.insert(local, *target);
                if owned.is_empty() {
                    self.borrowed_locals.insert(local);
                } else {
                    self.owned_callback_captures
                        .insert((local, Vec::new()), (*target, owned));
                }
            } else {
                self.known_field_closures
                    .insert((local, slot.path.clone()), *target);
                if owned.is_empty() {
                    self.borrowed_field_paths
                        .entry(local)
                        .or_default()
                        .push(slot.path.clone());
                } else {
                    self.owned_callback_captures
                        .insert((local, slot.path.clone()), (*target, owned));
                }
            }
        }
        self
    }

    pub(in crate::llvm) fn join_worker(mut self, borrowed: usize) -> Self {
        self.symbol = format!(
            "@tz.specialized.join.{}.{borrowed}",
            self.globals.function_name(self.function_id)
        );
        self.borrowed_worker = borrowed != 0;
        self.join_sink = true;
        for parameter in &self.function.parameters[..borrowed] {
            self.borrowed_locals.insert(parameter.id);
        }
        self
    }

    pub(in crate::llvm) fn auxiliary(self, signature: &str) -> String {
        self.auxiliary_with(signature, "nounwind")
    }

    pub(in crate::llvm) fn auxiliary_with(self, signature: &str, attributes: &str) -> String {
        let mut output = format!("define internal {signature} {attributes} {{\nentry:\n");
        for line in &self.allocas {
            let _ = writeln!(output, "  {line}");
        }
        for line in &self.lines {
            let _ = writeln!(output, "{line}");
        }
        output.push_str("}\n\n");
        output
    }

    pub(in crate::llvm) fn emit(mut self) -> String {
        let again = forward::Again::new(&self);
        // Workers clone their borrowed parameters, which `copies::sites` does not list.
        #[cfg(debug_assertions)]
        {
            self.note_copies = !self.symbol.starts_with("@tz.specialized.");
        }
        self.debug_scope = self.globals.debug_subprogram(
            self.module,
            self.function,
            self.function_id,
            &self.symbol,
            false,
        );
        self.mutated_locals = call_specialization::mutated_locals(self.function);
        self.single_use = call_specialization::single_use_locals(&self.function.body);
        self.last_uses =
            last_use::LastUses::analyze(self.function, self.module, self.globals.consuming_calls);
        if self.globals.consuming_calls {
            self.last_uses.called_in_place = self.closures_called_in_place();
        }
        let no_loop = self.join_sink
            || matches!(self.function.body.kind, TypedExprKind::DynDispatch { .. })
            || (self.globals.cpu_dispatch && cpu_kernel(self.function).is_some())
            || compact_replacement(self.function).is_some();
        self.self_tail = if no_loop {
            None
        } else {
            crate::self_tail::plan(self.function_id, self.function, &self.module.types())
        };
        if !no_loop && let Some(plan) = self.wrap_plan() {
            self.self_tail = Some(plan);
        }
        let is_recursive = self
            .globals
            .recursive_functions
            .get(self.function_id)
            .copied()
            .unwrap_or(false);
        let recursive_components = std::sync::Arc::clone(&self.globals.recursive_components);
        let cycle = is_recursive
            .then(|| {
                recursive_components
                    .get(self.function_id)
                    .copied()
                    .map(|caller_component| escape::CycleScope {
                        caller_component,
                        components: &recursive_components,
                    })
            })
            .flatten();
        self.staying_arrays =
            escape::staying_array_locals_in(&self.function.body, self.module, cycle);
        self.staying_vecs = escape::staying_vec_locals_in(&self.function.body, self.module, cycle);
        self.plan_drops();
        // With debug information every binding keeps its slot, which `llvm.dbg.declare` describes
        // and whose store is the line that a debugger stops at (G16 D7).
        if self.globals.debug.is_none() {
            self.addressed_locals = Some(escape::addressed_locals(&self.function.body));
        }
        self.staying = escape::staying_locals_in(
            &self.function.body,
            self.module,
            &self.specializations.eligible,
            cycle,
        );
        // The overflow report asks the intervals too, of the bodies that it covers (A23).
        let entry = self.globals.entry_facts.get(self.function_id);
        let static_entry = self.module.refinement_entries.get(&self.function_id);
        self.ranges = crate::ranges::analyze_with_static_entry(
            self.module,
            self.function,
            self.globals.range_flags != RangeFlags::Off || self.overflow_counted,
            self.self_tail.as_ref(),
            entry,
            static_entry,
        );
        self.convention = self.own_convention();
        let two_level = self.detect_list_two_level();
        let two_level_unchanged: Option<Vec<bool>> = two_level.as_ref().map(|tl| {
            let plan = self.self_tail.as_ref().expect("two-level requires plan");
            (0..self.function.parameters.len())
                .map(|i| {
                    i != tl.list_param
                        && plan.param_role(i) == crate::self_tail::ParamRole::Invariant
                })
                .collect()
        });
        self.has_loop_prologue =
            two_level.is_none() && (self.debug_scope.is_some() || self.may_self_tail_call());
        self.open_wrap();
        self.block = if self.has_loop_prologue {
            "loop".into()
        } else {
            "entry".into()
        };
        if let Some(plan) = two_level {
            self.emit_list_two_level_body(plan);
        } else if let TypedExprKind::DynDispatch { slot, slots } = self.function.body.kind {
            // A14: the parameters pass on to the slot, which owns them; nothing drops here.
            self.dyn_dispatch(slot, slots);
        } else {
            if self.globals.range_flags == RangeFlags::Audit {
                self.emit_entry_audit_checks();
            }
            self.assume_parameter_lengths();
            let passed_on = self.parameters_passed_on();
            for (index, parameter) in self.function.parameters.iter().enumerate() {
                if self.comes_back(index) {
                    self.bind_in_place(parameter, index);
                    continue;
                }
                if let Some(spec) = self.own_scalar_param(index).cloned() {
                    for (slot_idx, path) in spec.paths.iter().enumerate() {
                        self.scalar_param_values.insert(
                            (parameter.id, path.clone()),
                            format!("%arg{index}.s{slot_idx}"),
                        );
                    }
                    continue;
                }
                match facts::promoted_param(&parameter.ty, self.module) {
                    Some(facts::PromotedParam::ReadOnlyByVal { .. }) => {
                        self.bind_promoted_parameter(parameter, index);
                    }
                    Some(facts::PromotedParam::OwnedMove { .. }) => {
                        self.bind_owned_promoted_parameter(parameter, index);
                    }
                    None if passed_on.contains(&index) && self.bind_home(parameter, index) => {}
                    None if self.bind_list_view(parameter, index) => {}
                    None if self.bind_array_view(parameter, index) => {}
                    None => {
                        let pname = self.param_name(index);
                        let is_aggregate = match &parameter.ty {
                            Type::Record(..) | Type::Tuple(..) | Type::FixedArray(..) => true,
                            Type::Union(..) => self.union_layout(&parameter.ty).is_aggregate(),
                            _ => false,
                        };
                        let bound = if !self.has_loop_prologue
                            && is_aggregate
                            && storage_layout(&parameter.ty, self.module).0 == 4
                        {
                            // SelectionDAG's tryToElideArgumentCopy collapses a 4-byte aggregate
                            // parameter store to its first leaf's slot; pass an equivalent SSA
                            // value instead so all leaves are stored (GA98).
                            let llvm_ty = self.ty(&parameter.ty);
                            self.value(format!(
                                "select i1 true, {llvm_ty} {pname}, {llvm_ty} {pname}"
                            ))
                        } else {
                            pname
                        };
                        self.bind_local(parameter, &bound);
                    }
                }
            }
            self.cover_body(self.function);
            self.emit_body();
        }
        if forward::Again::needed(&self) {
            return again.emit(self);
        }
        debug_assert!(self.has_loop_prologue || self.back_edges.is_empty());
        self.remove_dead_stores();
        let unchanged_params: Vec<bool> = if let Some(flags) = two_level_unchanged {
            flags
        } else if self.back_edges.is_empty() {
            Vec::new()
        } else {
            (0..self.function.parameters.len())
                .map(|index| {
                    let pname = self.param_name(index);
                    self.back_edges
                        .iter()
                        .all(|(_, values)| values[index] == pname)
                })
                .collect()
        };
        let mut facts = facts::apply(
            self.module,
            self.function_id,
            self.borrowed_worker || self.symbol.starts_with("@tz.specialized."),
            self.function,
            &self.allocas,
            &mut self.lines,
            (!unchanged_params.is_empty()).then_some(unchanged_params.as_slice()),
            self.globals,
            self.intrinsics,
        );
        self.entry_lines
            .extend(std::mem::take(&mut facts.entry_lines));
        if self.convention.is_some() || self.join_sink {
            // Part of the result goes to the storage of the caller (or into `%tz.join.sink`).
            facts.result = "";
            facts.memory.clear();
        }
        self.apply_return_slot();
        // What the function returns, unless all of it comes back in the storage of its parameters.
        let returned = if self.join_sink {
            None
        } else {
            match &self.convention {
                Some(convention) => convention.rest().cloned(),
                None => Some(self.function.signature.result.clone()),
            }
        };
        let sret = returned
            .as_ref()
            .and_then(|returned| facts::uses_sret_return(returned, self.module));
        let mut param_list =
            Vec::with_capacity(self.function.parameters.len() + usize::from(sret.is_some()));
        let returned = returned.map_or_else(|| "void".to_owned(), |returned| self.ty(&returned));
        if let Some((_, align)) = sret {
            param_list.push(format!(
                "ptr noalias nonnull sret({returned}) align {align} %tz.sret"
            ));
        }
        param_list.extend(self.made_storage_parameters());
        for (index, parameter) in self.function.parameters.iter().enumerate() {
            if self.comes_back(index) {
                param_list.push(self.storage_parameter(&parameter.ty, &format!("%arg{index}")));
                continue;
            }
            if let Some(spec) = self.own_scalar_param(index).cloned() {
                for (slot_idx, scalar_ty) in spec.slot_tys.iter().enumerate() {
                    param_list.push(format!("{scalar_ty} noundef %arg{index}.s{slot_idx}"));
                }
                continue;
            }
            param_list.push(format!(
                "{}{} %arg{index}",
                facts::param_llvm_type(&parameter.ty, self.module),
                facts.parameters[index]
            ));
        }
        if self.own_tail_scratch_bytes().is_some() {
            param_list.push("ptr noundef nonnull align 16 %tz.scratch".to_owned());
        }
        if self.join_sink {
            param_list.push("ptr noundef nonnull align 8 %tz.join.sink".to_owned());
        }
        let parameters = param_list.join(", ");
        let debug = self
            .debug_scope
            .map_or_else(String::new, |scope| format!(" !dbg !{scope}"));
        // `cpu::multiversion` replaces the marked function with versions and a stub (F08 Phase 3).
        let cpu = if self.globals.multiversion && self.function.origin.cpu != 0 {
            format!(
                " {}\"{}:{}\"",
                cpu::MARK,
                self.function.origin.cpu,
                self.function_id
            )
        } else {
            String::new()
        };
        // Unicode table reads inline into every caller, so that LLVM resolves the table switch where
        // the table number is constant and keeps only the tables that a program reads (D09).
        // The worker of a lambda is called by its adapter, which inlines into the call of a known
        // closure (`inline_closures`); the adapter that stays for the descriptor would otherwise keep
        // the worker from being the last call of a local function. A debugger still steps into the
        // worker of an unoptimized build.
        let inline = if self.function.module == "$builtin"
            && self.function.name.starts_with("Unicode.__table_")
            || self.function.module == "$lambda"
                && (self.symbol.starts_with("@tz.fn.") || self.join_sink)
                && inline_closures(self.globals)
                && !self.globals.debug_unoptimized()
        {
            " alwaysinline"
        } else if self.symbol.starts_with("@tz.fn.") || self.symbol.starts_with("@tz.specialized.")
        {
            match self.function.origin.inline {
                Some(crate::syntax::InlineHint::Always) => {
                    if self.globals.debug_unoptimized() || !self.globals.closure_inlining {
                        ""
                    } else if self
                        .globals
                        .recursive_functions
                        .get(self.function_id)
                        .copied()
                        .unwrap_or(false)
                    {
                        " inlinehint"
                    } else {
                        " alwaysinline"
                    }
                }
                Some(crate::syntax::InlineHint::Hint) => {
                    if self.globals.debug_unoptimized() {
                        ""
                    } else {
                        " inlinehint"
                    }
                }
                Some(crate::syntax::InlineHint::Never) => " noinline",
                None if self
                    .globals
                    .wasm_noinline
                    .get(self.function_id)
                    .copied()
                    .unwrap_or(false)
                    && self.symbol.starts_with("@tz.fn.") =>
                {
                    " noinline"
                }
                None => "",
            }
        } else {
            ""
        };
        let cold = if self.function.origin.cold
            && !self.globals.debug_unoptimized()
            && (self.symbol.starts_with("@tz.fn.") || self.symbol.starts_with("@tz.specialized."))
        {
            " cold"
        } else {
            ""
        };
        let ret_header = if sret.is_some() {
            "void".to_owned()
        } else {
            format!("{}{returned}", facts.result)
        };
        let mut output = format!(
            "define internal fastcc {ret_header} {}({parameters}) nounwind{}{inline}{cold}{cpu}{debug} {{\nentry:\n",
            self.symbol, facts.memory,
        );
        for alloca in &self.allocas {
            let _ = writeln!(output, "  {alloca}");
        }
        for declaration in &self.debug_declarations {
            let _ = writeln!(output, "  {declaration}");
        }
        for line in &self.entry_lines {
            let _ = writeln!(output, "  {line}");
        }
        let mut latch = String::new();
        if self.has_loop_prologue {
            output.push_str("  br label %loop\nloop:\n");
            // LLVM makes a loop of its own out of the rounds that leave some parameters alone, and the
            // other rounds then go through the start of the outer one. Where all of the state stays in
            // place, the rounds differ in scalars only, and one way back is better.
            let meet = !self.homes.is_empty() && !self.homes_written && self.back_edges.len() > 1;
            for (index, parameter) in self.function.parameters.iter().enumerate() {
                if self.homes.contains_key(&index) {
                    continue;
                }
                let ty = facts::param_llvm_type(&parameter.ty, self.module);
                let mut incoming = self
                    .back_edges
                    .iter()
                    .map(|(block, values)| format!("[ {}, %{block} ]", values[index]))
                    .collect::<Vec<_>>()
                    .join(", ");
                if meet {
                    let _ = writeln!(latch, "  %p{index}.next = phi {ty} {incoming}");
                    incoming = format!("[ %p{index}.next, %tz.latch ]");
                }
                let separator = if incoming.is_empty() { "" } else { ", " };
                let _ = writeln!(
                    output,
                    "  %p{index} = phi {ty} [ %arg{index}, %entry ]{separator}{incoming}"
                );
            }
            if meet {
                latch = format!("tz.latch:\n{latch}  br label %loop\n");
            }
        }
        for line in &self.lines {
            if !latch.is_empty() && line == "  br label %loop" {
                output.push_str("  br label %tz.latch\n");
                continue;
            }
            output.push_str(line);
            output.push('\n');
        }
        output.push_str(&latch);
        output.push_str("}\n\n");
        output
    }

    /// Binds parameter `index`, a `ref [|T|]` that a self tail call passes a suffix of its list
    /// (PS02), to one slot of this frame that holds the descriptor of every round: the entry copies
    /// the caller's descriptor there and each such jump writes the suffix. The reads of a round then
    /// go through an `alloca` that no `phi` carries, which LLVM promotes to registers.
    fn bind_list_view(&mut self, parameter: &Local, index: usize) -> bool {
        if !self.has_loop_prologue
            || !self
                .self_tail
                .as_ref()
                .is_some_and(|plan| plan.passes(index, crate::self_tail::ParamPass::ListView))
        {
            return false;
        }
        let list = parameter
            .ty
            .dereferenced()
            .expect("a list view is passed by reference");
        let ty = self.ty(&list);
        let slot = self.slot_aligned(&list, 16);
        let descriptor = self.fresh();
        self.entry_lines
            .push(format!("{descriptor} = load {ty}, ptr %arg{index}"));
        self.entry_lines
            .push(format!("store {ty} {descriptor}, ptr {slot}"));
        self.self_tail_slots.insert(index, slot.clone());
        self.bind_local(parameter, &slot);
        true
    }

    /// Binds parameter `index`, an owned array of which self tail calls pass parts on (PS03), to
    /// two slots. One holds the part that the round reads and owns nothing. The other keeps the
    /// whole array for the exits of the function to free: a jump that passes a part leaves it
    /// alone, and any other jump drops it and stores the array of the next round.
    fn bind_array_view(&mut self, parameter: &Local, index: usize) -> bool {
        if !self.has_loop_prologue
            || self.borrows_parameter(parameter)
            || !self
                .self_tail
                .as_ref()
                .is_some_and(|plan| plan.passes(index, crate::self_tail::ParamPass::ArrayView))
        {
            return false;
        }
        let whole = self.slot(&parameter.ty);
        self.entry_lines.push(format!(
            "store {} %arg{index}, ptr {whole}",
            self.ty(&parameter.ty)
        ));
        self.own_slot(parameter.id, whole.clone(), &parameter.ty);
        let pname = self.param_name(index);
        self.bind_slot(parameter, &pname);
        let part = self.locals[&parameter.id].clone();
        self.unowned_slots.insert(part);
        self.array_bases.insert(index, whole);
        true
    }

    pub(in crate::llvm) fn param_name(&self, index: usize) -> String {
        if self.has_loop_prologue {
            format!("%p{index}")
        } else {
            format!("%arg{index}")
        }
    }

    fn audit_param_length(&mut self, index: usize) -> Option<String> {
        let ty = self.function.parameters[index].ty.clone();
        let comes_back = self.comes_back(index);
        let raw = if comes_back {
            Self::lent_storage(index)
        } else {
            self.param_name(index)
        };
        let inner = match &ty {
            Type::Reference(inner, _) => inner.as_ref(),
            other => other,
        };
        let needs_load =
            comes_back || (matches!(ty, Type::Reference(..)) && !ty.is_descriptor_ref());
        let desc = if needs_load {
            let desc_ty = self.ty(inner);
            self.value(format!("load {desc_ty}, ptr {raw}"))
        } else {
            raw
        };
        match inner {
            Type::String | Type::Utf8String => Some(self.string_length(inner, &desc)),
            Type::Array(_) | Type::ArrayView(_) => {
                Some(self.value(format!("extractvalue %tz.array {desc}, 1")))
            }
            Type::Vec(_) => Some(self.value(format!("extractvalue %tz.vec {desc}, 1"))),
            _ => None,
        }
    }

    /// Emits runtime checks for every entry fact applied to this function in audit mode (PR72 D5).
    fn emit_entry_audit_checks(&mut self) {
        let applied = self.ranges.applied_entry().clone();
        let loop_candidates: Vec<(usize, u16)> = self
            .ranges
            .loop_non_negative()
            .iter()
            .map(|&(index, _, bits)| (index, bits))
            .collect();
        let mut checked_non_neg = BTreeSet::new();
        for (index, iv) in &applied.intervals {
            let Some(param) = self.function.parameters.get(*index) else {
                continue;
            };
            let Type::Integer(bits, signed) = param.ty else {
                continue;
            };
            let Some(int_ty) = crate::interval::Int::new(bits, signed) else {
                continue;
            };
            let pname = self.param_name(*index);
            if iv.low > int_ty.min() {
                let op = if signed { "sge" } else { "uge" };
                let ok = self.value(format!("icmp {op} i{bits} {pname}, {}", iv.low));
                self.guard(&ok, TrapKind::Overflow);
                if signed && iv.low >= 0 {
                    checked_non_neg.insert(*index);
                }
            }
            if iv.high < int_ty.max() {
                let op = if signed { "sle" } else { "ule" };
                let ok = self.value(format!("icmp {op} i{bits} {pname}, {}", iv.high));
                self.guard(&ok, TrapKind::Overflow);
            }
        }
        for (index, bits) in loop_candidates {
            if checked_non_neg.insert(index) {
                let pname = self.param_name(index);
                let non_negative = self.value(format!("icmp sge i{bits} {pname}, 0"));
                self.guard(&non_negative, TrapKind::Overflow);
            }
        }
        let mut lengths: BTreeMap<usize, String> = BTreeMap::new();
        let mut get_len = |this: &mut Self, k: usize| -> Option<String> {
            if let Some(cached) = lengths.get(&k) {
                return Some(cached.clone());
            }
            let len = this.audit_param_length(k)?;
            lengths.insert(k, len.clone());
            Some(len)
        };
        for &(p, k) in &applied.in_bounds {
            if checked_non_neg.insert(p) {
                let pname = self.param_name(p);
                let non_negative = self.value(format!("icmp sge i64 {pname}, 0"));
                self.guard(&non_negative, TrapKind::Overflow);
            }
            if let Some(len) = get_len(self, k) {
                let pname = self.param_name(p);
                let within = self.value(format!("icmp slt i64 {pname}, {len}"));
                self.guard(&within, TrapKind::Overflow);
            }
        }
        for &(p, k) in &applied.upper_bounds {
            if let Some(len) = get_len(self, k) {
                let pname = self.param_name(p);
                let within = self.value(format!("icmp sle i64 {pname}, {len}"));
                self.guard(&within, TrapKind::Overflow);
            }
        }
        for (&k, &min_len) in &applied.min_lengths {
            if let Some(len) = get_len(self, k) {
                let enough = self.value(format!("icmp uge i64 {len}, {min_len}"));
                self.guard(&enough, TrapKind::Overflow);
            }
        }
        // A60: audit static refinement entry facts (`non_zero`, `not_minus_one`, `eq_lengths`, `windows`).
        let applied_static = self.ranges.applied_static().clone();
        for &index in &applied_static.non_zero {
            let Some(param) = self.function.parameters.get(index) else {
                continue;
            };
            let pname = self.param_name(index);
            match param.ty {
                Type::Integer(bits, _) | Type::FixedPoint(bits, _) => {
                    let nz = self.value(format!("icmp ne i{bits} {pname}, 0"));
                    self.guard(&nz, TrapKind::Overflow);
                }
                Type::Rational(bits) => {
                    let pair_ty = format!("{{ i{bits}, i{bits} }}");
                    let num = self.value(format!("extractvalue {pair_ty} {pname}, 0"));
                    let nz = self.value(format!("icmp ne i{bits} {num}, 0"));
                    self.guard(&nz, TrapKind::Overflow);
                }
                _ => {}
            }
        }
        for &index in &applied_static.not_minus_one {
            let Some(param) = self.function.parameters.get(index) else {
                continue;
            };
            let pname = self.param_name(index);
            if let Type::Integer(bits, true) | Type::FixedPoint(bits, _) = param.ty {
                let nm1 = self.value(format!("icmp ne i{bits} {pname}, -1"));
                self.guard(&nm1, TrapKind::Overflow);
            }
        }
        for &(a, b) in &applied_static.eq_lengths {
            if let (Some(la), Some(lb)) = (get_len(self, a), get_len(self, b)) {
                let eq = self.value(format!("icmp eq i64 {la}, {lb}"));
                self.guard(&eq, TrapKind::Overflow);
            }
        }
        for &(p, k, width) in &applied_static.windows {
            if let Some(len) = get_len(self, k) {
                let pname = self.param_name(p);
                let non_neg = self.value(format!("icmp sge i64 {pname}, 0"));
                self.guard(&non_neg, TrapKind::Overflow);
                let rem = self.value(format!("sub i64 {len}, {pname}"));
                let fits = self.value(format!("icmp sge i64 {rem}, {width}"));
                self.guard(&fits, TrapKind::Overflow);
            }
        }
    }

    pub(in crate::llvm) fn mark_unowned_ssa(&mut self, value: &str) {
        if self.debug_scope.is_none() && value.starts_with('%') {
            self.unowned_ssa.insert(value.to_owned());
        }
    }

    pub(in crate::llvm) fn is_unowned_ssa(&self, ty: &Type, value: &str) -> bool {
        self.debug_scope.is_none()
            && drop_flag(ty, self.module).is_none()
            && match ty {
                Type::String | Type::Utf8String => {
                    value == "zeroinitializer" || self.unowned_ssa.contains(value)
                }
                Type::Array(element) | Type::Vec(element)
                    if !element.needs_drop(&self.module.types()) =>
                {
                    value == "zeroinitializer" || self.unowned_ssa.contains(value)
                }
                _ => false,
            }
    }

    pub(super) fn may_self_tail_call(&self) -> bool {
        let Some(plan) = &self.self_tail else {
            return false;
        };
        let borrowed = self.borrowed_param_flags();
        let types = self.module.types();
        plan.has_jump_for(self.function, &types, &borrowed)
    }

    /// The body of an ordinary function, whose parameters are bound. A native build with CPU
    /// dispatch replaces the body of a std kernel function with a call to its kernel (F08).
    pub(in crate::llvm) fn emit_body(&mut self) {
        if let Some(symbol) = self
            .globals
            .cpu_dispatch
            .then(|| cpu_kernel(self.function))
            .flatten()
        {
            let p0 = self.param_name(0);
            let result = self.ty(&self.function.signature.result);
            let data = self.value(format!("extractvalue %tz.array {p0}, 0"));
            let length = self.value(format!("extractvalue %tz.array {p0}, 1"));
            let base = self.function.name.split(".$mono.").next().unwrap_or("");
            if matches!(base, "min" | "max") {
                let empty = self.value(format!("icmp eq i64 {length}, 0"));
                let trap_block = self.label();
                let fast_block = self.label();
                self.branch(&empty, &trap_block, &fast_block);
                self.begin(&fast_block);
                let idx = self.value(format!("call i64 @{symbol}(ptr {data}, i64 {length})"));
                let ptr = self.value(format!(
                    "getelementptr inbounds {result}, ptr {data}, i64 {idx}"
                ));
                let elem = self.value(format!("load {result}, ptr {ptr}"));
                self.instruction(format!("ret {result} {elem}"));
                self.begin(&trap_block);
                self.tail(&self.function.body);
            } else {
                let value =
                    self.value(format!("call {result} @{symbol}(ptr {data}, i64 {length})"));
                self.instruction(format!("ret {result} {value}"));
            }
        } else if !self.array_specialized_body() && !self.compact_body() {
            self.tail(&self.function.body);
        }
    }

    /// The body of a method of a generated `dyn` instance (A14 D4): reads slot `slot` of the
    /// receiver's vtable and calls it with the receiver's data and the other parameters. The
    /// slot's adapter converts the data to the method's receiver, so the call has the same
    /// type for every stored type, as WASM's indirect calls require.
    pub(in crate::llvm) fn dyn_dispatch(&mut self, slot: u32, slots: u32) {
        let p0 = self.param_name(0);
        let (data, vtable) = match &self.function.signature.parameters[0] {
            Type::Reference(..) => {
                // PM19 D1: pass `%p0` (address of `%tz.dyn` field 0 in caller storage) so inline
                // payloads are borrowed or mutated in place without a stack copy or dangling ref,
                // while heap adapters dereference `%p0` once to load the cell pointer.
                let vtable_slot = self.value(format!(
                    "getelementptr inbounds %tz.dyn, ptr {p0}, i32 0, i32 1"
                ));
                let vtable = self.value(format!("load ptr, ptr {vtable_slot}"));
                (p0, vtable)
            }
            _ => {
                let data = self.value(format!("extractvalue %tz.dyn {p0}, 0"));
                let vtable = self.value(format!("extractvalue %tz.dyn {p0}, 1"));
                (data, vtable)
            }
        };
        let pointer = self.value(format!(
            "getelementptr inbounds {}, ptr {vtable}, i32 0, i32 {DYN_SLOTS}, i64 {slot}",
            dyn_vtable_prefix(slots as usize)
        ));
        let method = self.value(format!("load ptr, ptr {pointer}"));
        let mut arguments = vec![format!("ptr {data}")];
        for (index, ty) in self
            .function
            .signature
            .parameters
            .iter()
            .enumerate()
            .skip(1)
        {
            let pname = self.param_name(index);
            if self.comes_back(index) {
                let name = format!("%arg{index}");
                let loaded = self.value(format!("load {}, ptr {name}", self.ty(ty)));
                arguments.push(format!("{} {loaded}", self.ty(ty)));
            } else if facts::promoted_param(ty, self.module).is_some() {
                let llvm = self.ty(ty);
                let loaded = self.value(format!("load {llvm}, ptr {pname}"));
                if facts::promoted_owned_param(ty, self.module).is_some()
                    && ty.needs_drop(&self.module.types())
                {
                    self.instruction(format!("store {llvm} zeroinitializer, ptr {pname}"));
                }
                arguments.push(format!("{llvm} {loaded}"));
            } else {
                arguments.push(format!("{} {pname}", self.ty(ty)));
            }
        }
        let result = self.ty(&self.function.signature.result);
        let arg_list = arguments.join(", ");
        // PR53: closed-world devirtualization. Compare the loaded slot pointer against each
        // reachable slot adapter `@"tz.dyn.slot.*"` (never vtable addresses, which codegen unit
        // splitting duplicates across units) up to the candidate cap, keeping the indirect call
        // as fallback.
        const DYN_DEVIRT_MAX_CANDIDATES: usize = 4;
        let receiver_ty = match &self.function.signature.parameters[0] {
            Type::Reference(inner, _) => inner.as_ref(),
            other => other,
        };
        let candidates: Vec<String> = if let Type::Dyn(dyn_ty) = receiver_ty {
            let key = dyn_ty.vtable_key();
            let mut seen = BTreeSet::new();
            let mut symbols = Vec::new();
            for vt in self.globals.emitted_vtables.iter() {
                if vt.key == key
                    && let Some(&fn_id) = vt.functions.get(slot as usize)
                    && seen.insert(fn_id)
                {
                    symbols.push(format!(
                        "@\"tz.dyn.slot.{}\"",
                        self.globals.function_name(fn_id)
                    ));
                }
            }
            symbols
        } else {
            Vec::new()
        };
        if !candidates.is_empty() && candidates.len() <= DYN_DEVIRT_MAX_CANDIDATES {
            for symbol in &candidates {
                let matches = self.value(format!("icmp eq ptr {method}, {symbol}"));
                let direct = self.label();
                let next = self.label();
                self.branch(&matches, &direct, &next);
                self.begin(&direct);
                let value = self.value(format!("call {result} {symbol}({arg_list})"));
                self.return_dispatched(&result, &value);
                self.begin(&next);
            }
        }
        let value = self.value(format!("call {result} {method}({arg_list})"));
        self.return_dispatched(&result, &value);
    }

    /// Returns `value`, of the LLVM type `ty`, which the slot of the vtable has returned.
    fn return_dispatched(&mut self, ty: &str, value: &str) {
        if let Some(convention) = self.convention.clone() {
            self.return_value_by_convention(&convention, value);
        } else if self.uses_sret() {
            self.instruction(format!("store {ty} {value}, ptr %tz.sret"));
            self.instruction("ret void");
        } else {
            self.instruction(format!("ret {ty} {value}"));
        }
    }

    pub(in crate::llvm) fn ty(&self, ty: &Type) -> String {
        llvm_type(ty, self.module)
    }

    pub(in crate::llvm) fn fresh(&mut self) -> String {
        let value = format!("%v{}", self.next_value);
        self.next_value += 1;
        value
    }

    pub(in crate::llvm) fn instruction(&mut self, text: impl Into<String>) {
        let mut text = text.into();
        if text.trim_start().starts_with("switch ") && text.trim_end().ends_with('[') {
            self.debug_switch = true;
        } else if text.trim() == "]" {
            self.debug_switch = false;
        }
        if let Some(scope) = self.debug_scope
            && !self.debug_switch
            && let Some(location) = self.globals.debug_location(
                self.module,
                scope,
                self.debug_span.unwrap_or(self.current_span),
            )
        {
            let _ = write!(text, ", !dbg !{location}");
        }
        if text.contains("call ") && self.globals.traps.is_some() {
            let (span, own) = self.module.inlined.trap_position(self.current_span);
            let mark = traps::Mark {
                span,
                kind: self.trap_kind,
                own,
            };
            if let Some(id) = self.globals.trap_site(mark) {
                let _ = write!(text, ", !tz.site !{id}");
            }
        }
        self.lines.push(format!("  {text}"));
    }

    pub(in crate::llvm) fn value(&mut self, instruction: impl Into<String>) -> String {
        let value = self.fresh();
        self.instruction(format!("{value} = {}", instruction.into()));
        value
    }

    pub(in crate::llvm) fn label(&mut self) -> String {
        let block = format!("b{}", self.next_block);
        self.next_block += 1;
        block
    }

    pub(in crate::llvm) fn begin(&mut self, block: &str) {
        self.lines.push(format!("{block}:"));
        self.block = block.to_owned();
        self.moved_slots.clear();
        self.assumed_nonneg_block.clear();
    }

    /// Counts one entry into the coverage region of `kind` at `span`, if the plan has it.
    pub(in crate::llvm) fn cover(&mut self, kind: crate::coverage::RegionKind, span: Span) {
        if self.counted {
            self.count_region(kind, span);
        }
    }

    /// Counts one entry into the `Body` region of `function` when this body is counted.
    pub(in crate::llvm) fn cover_body(&mut self, function: &CheckedFunction) {
        if self.counted {
            self.count_body(function);
        }
    }

    /// Counts one entry into the body of user function `id` where this body replaced a call of it
    /// by the call's effect (an identity call, an inline `x + y` helper), whether or not this
    /// body is counted: the callee ran, as far as the program can tell.
    pub(in crate::llvm) fn cover_call(&mut self, id: usize) {
        let function = &self.module.functions[id];
        if self.globals.coverage.is_some() && crate::coverage::counted(function) {
            self.count_body(function);
        }
    }

    pub(in crate::llvm) fn count_region(&mut self, kind: crate::coverage::RegionKind, span: Span) {
        let Some(plan) = &self.globals.coverage else {
            return;
        };
        let Some(region) = plan.region(kind, span) else {
            return;
        };
        self.increment_coverage(plan.len(), region);
    }

    pub(in crate::llvm) fn count_body(&mut self, function: &CheckedFunction) {
        let Some(plan) = &self.globals.coverage else {
            return;
        };
        let Some(region) = plan.body_region(function) else {
            return;
        };
        self.increment_coverage(plan.len(), region);
    }

    fn increment_coverage(&mut self, count: usize, region: usize) {
        self.value(format!(
            "atomicrmw add ptr getelementptr inbounds ([{count} x i64], ptr @tsuzuri_coverage_counters, i64 0, i64 {region}), i64 1 monotonic"
        ));
    }

    /// `call_specialization::transparent`, counting each identity function that it looks through
    /// because the generated code uses the argument instead of calling the function.
    pub(in crate::llvm) fn skip_identity_calls<'e>(
        &mut self,
        expression: &'e TypedExpr,
    ) -> &'e TypedExpr {
        if self.globals.coverage.is_none() {
            return call_specialization::transparent(expression, self.module);
        }
        let mut skipped = Vec::new();
        let expression =
            call_specialization::transparent_calls(expression, self.module, |id| skipped.push(id));
        for id in skipped {
            self.cover_call(id);
        }
        expression
    }

    pub(in crate::llvm) fn jump(&mut self, block: &str) {
        self.instruction(format!("br label %{block}"));
    }

    pub(in crate::llvm) fn branch(&mut self, condition: &str, yes: &str, no: &str) {
        self.instruction(format!("br i1 {condition}, label %{yes}, label %{no}"));
    }

    /// Asks LLVM to unroll the loop whose back edge is the last line (`llvm.loop.unroll.enable`),
    /// when LLVM can unroll it and does not vectorize it (F16). LLVM reports a hint that it cannot
    /// honor (`-Wpass-failed`), and it unrolls a hinted loop before it tries to vectorize it. The
    /// caller is a `for` over an i64 range with the step 1 or -1, so the loop has a trip count.
    /// The hint goes to a small integer reduction over a table lookup (a `match` on an integer)
    /// whose body cannot leave the loop: the latch stays the only exit.
    pub(in crate::llvm) fn hint_loop(&mut self, body: &TypedExpr) {
        fn uses(expression: &TypedExpr, id: usize) -> bool {
            matches!(expression.kind, TypedExprKind::Local(local) if local == id)
                || expression
                    .children()
                    .into_iter()
                    .any(|child| uses(child, id))
        }
        fn reduction(expression: &TypedExpr, module: &CheckedModule) -> bool {
            if let TypedExprKind::Assign(place, value) = &expression.kind {
                if let (TypedExprKind::Local(id), Some((operator, left, right, _))) = (
                    &place.kind,
                    call_specialization::binary_operation(value, module),
                ) {
                    if matches!(
                        operator,
                        BinaryOp::Add
                            | BinaryOp::Multiply
                            | BinaryOp::BitAnd
                            | BinaryOp::BitOr
                            | BinaryOp::BitXor
                    ) && value.ty.is_integer()
                        && ((matches!(left.kind, TypedExprKind::Local(local) if local == *id)
                            && !uses(right, *id))
                            || (matches!(right.kind, TypedExprKind::Local(local) if local == *id)
                                && !uses(left, *id)))
                    {
                        return true;
                    }
                }
            }
            expression
                .children()
                .into_iter()
                .any(|child| reduction(child, module))
        }
        fn assignments(expression: &TypedExpr) -> usize {
            usize::from(matches!(expression.kind, TypedExprKind::Assign(..)))
                + expression
                    .children()
                    .into_iter()
                    .map(assignments)
                    .sum::<usize>()
        }
        fn small(expression: &TypedExpr, remaining: &mut usize) -> bool {
            if *remaining == 0 {
                return false;
            }
            *remaining -= 1;
            expression
                .children()
                .into_iter()
                .all(|child| small(child, remaining))
        }
        // Whether `expression` has a `match` on an integer, when it is made only of what neither
        // traps nor loops, also after LLVM inlines its calls: integer operators that do not trap,
        // integer casts, locals, literals, assignments and, in the loop body itself, calls of
        // functions made of the same (`inlined` is the body of one). `None` for anything else.
        fn lookups(expression: &TypedExpr, module: &CheckedModule, inlined: bool) -> Option<bool> {
            use TypedExprKind::*;
            if let Some((operator, left, right, _)) =
                call_specialization::binary_operation(expression, module)
            {
                use BinaryOp::*;
                return (matches!(
                    operator,
                    Add | Subtract
                        | Multiply
                        | BitAnd
                        | BitOr
                        | BitXor
                        | Equal
                        | NotEqual
                        | Less
                        | LessEqual
                        | Greater
                        | GreaterEqual
                ) && left.ty.is_integer()
                    && right.ty.is_integer())
                .then(|| all(false, [left, right], module, inlined))?;
            }
            match &expression.kind {
                Int(_) | Bool(_) | Local(_) => Some(false),
                Cast(value) if expression.ty.is_integer() && value.ty.is_integer() => {
                    lookups(value, module, inlined)
                }
                Assign(..) | Block { .. } => all(false, expression.children(), module, inlined),
                // The children include what the patterns evaluate: an active recognizer is a call.
                Match(m) if m.value.ty.is_integer() => {
                    all(true, expression.children(), module, inlined)
                }
                Call(function, arguments) if !inlined => {
                    let Function(FunctionRef::User(id)) = function.kind else {
                        return None;
                    };
                    let found = lookups(&module.functions[id].body, module, true)?;
                    all(found, arguments, module, inlined)
                }
                _ => None,
            }
        }
        fn all<'a>(
            found: bool,
            children: impl IntoIterator<Item = &'a TypedExpr>,
            module: &CheckedModule,
            inlined: bool,
        ) -> Option<bool> {
            children.into_iter().try_fold(found, |found, child| {
                Some(found | lookups(child, module, inlined)?)
            })
        }
        // The counting of the overflow report (A23) keeps LLVM from unrolling the loop on wasm32.
        if !self.globals.unroll_hints
            || self.globals.overflow.is_some()
            || !small(body, &mut 64)
            || assignments(body) != 1
            || !reduction(body, self.module)
            || lookups(body, self.module, false) != Some(true)
        {
            return;
        }
        let id = self.globals.loop_unroll_metadata();
        let branch = self.lines.last_mut().expect("loop back edge");
        debug_assert!(branch.trim_start().starts_with("br "));
        let _ = write!(branch, ", !llvm.loop !{id}");
    }

    pub(in crate::llvm) fn guard(&mut self, valid: &str, kind: TrapKind) {
        let success = self.label();
        let failure = self.label();
        self.branch(valid, &success, &failure);
        let weights = self.globals.trap_branch_weights();
        let branch = self.lines.last_mut().expect("guard branch");
        debug_assert!(branch.trim_start().starts_with("br "));
        let _ = write!(branch, ", !prof !{weights}");
        self.begin(&failure);
        self.emit_trap(kind);
        self.instruction("unreachable");
        self.begin(&success);
    }

    pub(in crate::llvm) fn emit_trap(&mut self, kind: TrapKind) {
        let previous = self.trap_kind.replace(kind);
        self.instruction("call void @llvm.trap()");
        self.trap_kind = previous;
    }

    pub(in crate::llvm) fn slot(&mut self, ty: &Type) -> String {
        let slot = self.fresh();
        self.allocas
            .push(format!("{slot} = alloca {}, align 16", self.ty(ty)));
        slot
    }

    pub(in crate::llvm) fn slot_aligned(&mut self, ty: &Type, align: usize) -> String {
        let align = align.max(16);
        let slot = self.fresh();
        self.allocas
            .push(format!("{slot} = alloca {}, align {align}", self.ty(ty)));
        if self.debug_scope.is_some() {
            self.debug_allocas.insert(slot.clone());
        }
        slot
    }

    pub(in crate::llvm) fn uses_sret(&self) -> bool {
        !self.join_sink
            && facts::uses_sret_return(&self.function.signature.result, self.module).is_some()
    }

    pub(in crate::llvm) fn emit_lifetime_start_unsized(&mut self, address: &str) {
        self.intrinsics
            .insert("declare void @llvm.lifetime.start.p0(i64 immarg, ptr)".into());
        self.lines.push(format!(
            "  call void @llvm.lifetime.start.p0(i64 -1, ptr {address})"
        ));
    }

    pub(in crate::llvm) fn emit_lifetime_end_unsized(&mut self, address: &str) {
        self.intrinsics
            .insert("declare void @llvm.lifetime.end.p0(i64 immarg, ptr)".into());
        self.lines.push(format!(
            "  call void @llvm.lifetime.end.p0(i64 -1, ptr {address})"
        ));
    }

    pub(in crate::llvm) fn copy_slot_bytes(&mut self, ty: &Type, dst: &str, src: &str) {
        let llvm_ty = self.ty(ty);
        let wasm32 = self.globals.wasm && !self.globals.memory64;
        let width = if wasm32 { "i32" } else { "i64" };
        self.intrinsics.insert(format!(
            "declare void @llvm.memcpy.p0.p0.{width}(ptr noalias writeonly, ptr noalias readonly, {width}, i1 immarg)"
        ));
        let bytes = match layout::exact_memcpy_size(ty, self.module, wasm32) {
            Some(size) => size.to_string(),
            None => format!("ptrtoint (ptr getelementptr ({llvm_ty}, ptr null, i32 1) to {width})"),
        };
        self.instruction(format!(
            "call void @llvm.memcpy.p0.p0.{width}(ptr {dst}, ptr {src}, {width} {bytes}, i1 false)"
        ));
    }

    /// Zeroes `needs_drop` fields of `slot` via field-level GEP stores (instead of an opaque
    /// `ptrtoint` `memset`), allowing LLVM GVN/DSE to forward `null` directly into any subsequent
    /// field-level `drop_slot` checks on pointer parameters (`OwnedMove`) and large records.
    pub(in crate::llvm) fn zero_slot_fields(&mut self, ty: &Type, slot: &str) {
        if !ty.needs_drop(&self.module.types()) {
            return;
        }
        if !ty.has_user_drop(&self.module.types()) {
            match ty {
                Type::Record(id, args)
                    if self.packed_layout(ty).is_none()
                        && ty.objc_weak_target(&self.module.types()).is_none()
                        && !ty.is_objc_block(&self.module.types()) =>
                {
                    let rec_ty = self.ty(ty);
                    let fields = self.module.types().record_fields(*id, args);
                    for (index, field) in fields.iter().enumerate() {
                        if field.needs_drop(&self.module.types()) {
                            let llvm_slot = self.field_slot(ty, index);
                            let ptr = self.value(format!(
                                "getelementptr inbounds {rec_ty}, ptr {slot}, i32 0, i32 {llvm_slot}"
                            ));
                            self.zero_slot_fields(field, &ptr);
                        }
                    }
                    return;
                }
                Type::Tuple(elements) => {
                    let tup_ty = self.ty(ty);
                    for (index, elem) in elements.iter().enumerate() {
                        if elem.needs_drop(&self.module.types()) {
                            let ptr = self.value(format!(
                                "getelementptr inbounds {tup_ty}, ptr {slot}, i32 0, i32 {index}"
                            ));
                            self.zero_slot_fields(elem, &ptr);
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        self.instruction(format!("store {} zeroinitializer, ptr {slot}", self.ty(ty)));
    }

    /// Calls an internal `fastcc` function (`@tz.fn.*` / `@tz.specialized.*`) that returns
    /// `result_ty`, automatically using PR57 `sret` destination-passing when `result_ty` exceeds
    /// `SRET_THRESHOLD`. When `dest_sret` is `Some(ptr)`, the callee writes directly into `ptr` and
    /// this returns `String::new()`. `emit_fastcc_call` is the call for the result of a function.
    pub(in crate::llvm) fn emit_returning_call(
        &mut self,
        result_ty: &Type,
        symbol: &str,
        args: &[String],
        dest_sret: Option<&str>,
    ) -> String {
        if let Some((_, align)) = facts::uses_sret_return(result_ty, self.module) {
            let ret_llvm = self.ty(result_ty);
            let mut all_args = Vec::with_capacity(args.len() + 1);
            if let Some(dest) = dest_sret {
                all_args.push(format!("ptr sret({ret_llvm}) align {align} {dest}"));
                all_args.extend(args.iter().cloned());
                self.instruction(format!(
                    "call fastcc void {symbol}({})",
                    all_args.join(", ")
                ));
                return String::new();
            }
            let slot = self.slot_aligned(result_ty, align);
            self.emit_lifetime_start_unsized(&slot);
            all_args.push(format!("ptr sret({ret_llvm}) align {align} {slot}"));
            all_args.extend(args.iter().cloned());
            self.instruction(format!(
                "call fastcc void {symbol}({})",
                all_args.join(", ")
            ));
            let value = self.value(format!("load {ret_llvm}, ptr {slot}"));
            self.emit_lifetime_end_unsized(&slot);
            return value;
        }
        let ret_llvm = self.ty(result_ty);
        self.value(format!(
            "call fastcc {ret_llvm} {symbol}({})",
            args.join(", ")
        ))
    }

    /// PS09 (FP-D19): normalizes integer `min`/`max` `if`-expressions and `if v > m then m = v`
    /// updates to `@llvm.smax`/`@llvm.smin`/`@llvm.umax`/`@llvm.umin`, and simple pure
    /// non-trapping integer/bool `if` expressions to branchless `select` so LLVM auto-vectorizes
    /// reduction loops cleanly. Floating-point types are excluded to preserve exact NaN and `-0.0`
    /// semantics.
    fn try_emit_int_minmax_or_select(
        &mut self,
        expression: &TypedExpr,
        condition: &TypedExpr,
        then_branch: &TypedExpr,
        else_branch: &TypedExpr,
    ) -> Option<String> {
        if self.globals.debug.is_some() {
            return None;
        }
        fn unwrap_block(mut expr: &TypedExpr) -> &TypedExpr {
            while let TypedExprKind::Block { bindings, result } = &expr.kind
                && bindings.is_empty()
            {
                expr = result;
            }
            expr
        }
        fn is_pure_leaf(expr: &TypedExpr) -> bool {
            matches!(
                unwrap_block(expr).kind,
                TypedExprKind::Local(_) | TypedExprKind::Int(_) | TypedExprKind::Bool(_)
            )
        }
        fn same_int_leaf(a: &TypedExpr, b: &TypedExpr) -> bool {
            match (&unwrap_block(a).kind, &unwrap_block(b).kind) {
                (TypedExprKind::Local(x), TypedExprKind::Local(y)) => x == y,
                (TypedExprKind::Int(x), TypedExprKind::Int(y)) => x == y && a.ty == b.ty,
                _ => false,
            }
        }
        fn is_pure_non_trapping_scalar(expr: &TypedExpr, budget: &mut usize) -> bool {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            let expr = unwrap_block(expr);
            if !matches!(expr.ty, Type::Integer(..) | Type::Bool) {
                return false;
            }
            match &expr.kind {
                TypedExprKind::Local(_) | TypedExprKind::Int(_) | TypedExprKind::Bool(_) => true,
                TypedExprKind::Unary(UnaryOp::Negate | UnaryOp::Not | UnaryOp::BitNot, inner) => {
                    is_pure_non_trapping_scalar(inner, budget)
                }
                TypedExprKind::Binary(
                    BinaryOp::Add
                    | BinaryOp::Subtract
                    | BinaryOp::Multiply
                    | BinaryOp::BitAnd
                    | BinaryOp::BitOr
                    | BinaryOp::BitXor
                    | BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual,
                    lhs,
                    rhs,
                ) => {
                    is_pure_non_trapping_scalar(lhs, budget)
                        && is_pure_non_trapping_scalar(rhs, budget)
                }
                _ => false,
            }
        }

        let then_inner = unwrap_block(then_branch);
        let else_inner = unwrap_block(else_branch);

        // 1. Value-producing integer min/max: `if a < b then a else b`, etc.
        if let Type::Integer(bits, signed) = expression.ty
            && let TypedExprKind::Binary(
                op @ (BinaryOp::Less
                | BinaryOp::LessEqual
                | BinaryOp::Greater
                | BinaryOp::GreaterEqual),
                lhs,
                rhs,
            ) = &unwrap_block(condition).kind
            && lhs.ty == expression.ty
            && rhs.ty == expression.ty
            && is_pure_leaf(lhs)
            && is_pure_leaf(rhs)
        {
            let kind = if same_int_leaf(lhs, then_inner) && same_int_leaf(rhs, else_inner) {
                match op {
                    BinaryOp::Less | BinaryOp::LessEqual => Some("min"),
                    BinaryOp::Greater | BinaryOp::GreaterEqual => Some("max"),
                    _ => None,
                }
            } else if same_int_leaf(rhs, then_inner) && same_int_leaf(lhs, else_inner) {
                match op {
                    BinaryOp::Less | BinaryOp::LessEqual => Some("max"),
                    BinaryOp::Greater | BinaryOp::GreaterEqual => Some("min"),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(kind) = kind {
                let va = self.expression(lhs);
                let vb = self.expression(rhs);
                let prefix = if signed { "s" } else { "u" };
                let ty = format!("i{bits}");
                let name = format!("@llvm.{prefix}{kind}.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {name}({ty}, {ty})"));
                return Some(self.value(format!("call {ty} {name}({ty} {va}, {ty} {vb})")));
            }
        }

        // 2. Statement-form integer min/max update: `if v > m then m = v` / `if v < m then m = v`.
        if expression.ty == Type::Unit
            && matches!(else_inner.kind, TypedExprKind::Unit)
            && let TypedExprKind::Assign(place, value) = &then_inner.kind
            && let TypedExprKind::Local(m_id) = place.kind
            && let Type::Integer(bits, signed) = place.ty
            && value.ty == place.ty
            && is_pure_leaf(value)
            && !matches!(unwrap_block(value).kind, TypedExprKind::Local(v_id) if v_id == m_id)
            && self.locals.contains_key(&m_id)
            && !self.ssa_locals.contains_key(&m_id)
            && !self.borrowed_locals.contains(&m_id)
            && let TypedExprKind::Binary(
                op @ (BinaryOp::Less
                | BinaryOp::LessEqual
                | BinaryOp::Greater
                | BinaryOp::GreaterEqual),
                lhs,
                rhs,
            ) = &unwrap_block(condition).kind
            && lhs.ty == place.ty
            && rhs.ty == place.ty
        {
            let kind = if same_int_leaf(lhs, value)
                && matches!(unwrap_block(rhs).kind, TypedExprKind::Local(id) if id == m_id)
            {
                match op {
                    BinaryOp::Less | BinaryOp::LessEqual => Some("min"),
                    BinaryOp::Greater | BinaryOp::GreaterEqual => Some("max"),
                    _ => None,
                }
            } else if matches!(unwrap_block(lhs).kind, TypedExprKind::Local(id) if id == m_id)
                && same_int_leaf(rhs, value)
            {
                match op {
                    BinaryOp::Less | BinaryOp::LessEqual => Some("max"),
                    BinaryOp::Greater | BinaryOp::GreaterEqual => Some("min"),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(kind) = kind {
                let slot = self.locals[&m_id].clone();
                let ty = format!("i{bits}");
                let cur = self.value(format!("load {ty}, ptr {slot}"));
                let val = self.expression(value);
                let prefix = if signed { "s" } else { "u" };
                let name = format!("@llvm.{prefix}{kind}.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {name}({ty}, {ty})"));
                let next = self.value(format!("call {ty} {name}({ty} {cur}, {ty} {val})"));
                self.instruction(format!("store {ty} {next}, ptr {slot}"));
                return Some("0".into());
            }
        }

        // 3. Branchless `select` for small pure non-trapping integer/bool `if` expressions.
        if matches!(expression.ty, Type::Integer(..) | Type::Bool) {
            let mut then_budget = 8usize;
            let mut else_budget = 8usize;
            if is_pure_non_trapping_scalar(then_inner, &mut then_budget)
                && is_pure_non_trapping_scalar(else_inner, &mut else_budget)
            {
                let test = self.with_temp_scope(|this| this.expression(condition));
                let then_val = self.expression(then_inner);
                let else_val = self.expression(else_inner);
                let ty = self.ty(&expression.ty);
                return Some(self.value(format!(
                    "select i1 {test}, {ty} {then_val}, {ty} {else_val}"
                )));
            }
        }

        None
    }

    fn is_int_minmax_or_select_candidate(
        &self,
        expression: &TypedExpr,
        condition: &TypedExpr,
        then_branch: &TypedExpr,
        else_branch: &TypedExpr,
    ) -> bool {
        if self.globals.debug.is_some() {
            return false;
        }
        fn unwrap_block(mut expr: &TypedExpr) -> &TypedExpr {
            while let TypedExprKind::Block { bindings, result } = &expr.kind
                && bindings.is_empty()
            {
                expr = result;
            }
            expr
        }
        fn is_pure_leaf(expr: &TypedExpr) -> bool {
            matches!(
                unwrap_block(expr).kind,
                TypedExprKind::Local(_) | TypedExprKind::Int(_) | TypedExprKind::Bool(_)
            )
        }
        if !matches!(expression.ty, Type::Integer(..) | Type::Bool) {
            return false;
        }
        let cond_ok = matches!(
            unwrap_block(condition).kind,
            TypedExprKind::Binary(
                BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual
                    | BinaryOp::Equal
                    | BinaryOp::NotEqual,
                _,
                _
            ) | TypedExprKind::Local(_)
                | TypedExprKind::Bool(_)
        );
        cond_ok && is_pure_leaf(then_branch) && is_pure_leaf(else_branch)
    }

    /// PM39 (FP-F03 / FP-M01): leaf `(extract/insert index path, llvm type)` descriptors for a
    /// small non-packed aggregate (`<= 32 B`, `<= 4` leaves, no live flag) whose `If` join should
    /// emit per-field scalar `phi` instructions rather than a whole-aggregate `phi`.
    pub(in crate::llvm) fn scalar_phi_paths(&self, ty: &Type) -> Option<Vec<(String, String)>> {
        fn collect(
            emitter: &FunctionEmitter<'_, '_>,
            ty: &Type,
            prefix: &str,
            out: &mut Vec<(String, String)>,
        ) -> bool {
            let push_path = |prefix: &str, step: &str| {
                if prefix.is_empty() {
                    step.to_owned()
                } else {
                    format!("{prefix}, {step}")
                }
            };
            let small_agg = storage_layout(ty, emitter.module).0 <= facts::PROMOTED_BYVAL_THRESHOLD
                && drop_flag(ty, emitter.module).is_none();
            match ty {
                Type::Record(id, args)
                    if small_agg
                        && emitter.packed_layout(ty).is_none()
                        && !emitter.module.records[*id].is_layout_opaque()
                        && emitter.module.records[*id].com_methods_for.is_none()
                        && layout::packed_c_layout(ty, emitter.module).is_none() =>
                {
                    let fields = emitter.module.types().record_fields(*id, args);
                    if fields.is_empty() || fields.len() > 4 {
                        return false;
                    }
                    for (index, field) in fields.iter().enumerate() {
                        let step = emitter.record_val_indices(ty, index);
                        let path = push_path(prefix, &step);
                        if !collect(emitter, field, &path, out) {
                            return false;
                        }
                    }
                    true
                }
                Type::Tuple(elements)
                    if small_agg && !elements.is_empty() && elements.len() <= 4 =>
                {
                    for (index, element) in elements.iter().enumerate() {
                        let path = push_path(prefix, &index.to_string());
                        if !collect(emitter, element, &path, out) {
                            return false;
                        }
                    }
                    true
                }
                Type::Union(..)
                    if small_agg
                        && !emitter.module.types().recursive(ty)
                        && matches!(emitter.union_layout(ty), UnionLayout::Common(_)) =>
                {
                    let UnionLayout::Common(payload) = emitter.union_layout(ty) else {
                        unreachable!()
                    };
                    if out.len() >= 4 {
                        return false;
                    }
                    out.push((
                        push_path(prefix, "0"),
                        tag_type(ty, emitter.module).to_owned(),
                    ));
                    let payload_path = push_path(prefix, "1");
                    collect(emitter, &payload, &payload_path, out)
                }
                _ => {
                    if prefix.is_empty() || out.len() >= 4 {
                        return false;
                    }
                    out.push((prefix.to_owned(), emitter.ty(ty)));
                    true
                }
            }
        }
        if storage_layout(ty, self.module).0 > facts::PROMOTED_BYVAL_THRESHOLD
            || drop_flag(ty, self.module).is_some()
        {
            return None;
        }
        let is_aggregate = match ty {
            Type::Record(..) | Type::Tuple(..) => true,
            Type::Union(..) => {
                !self.module.types().recursive(ty)
                    && matches!(self.union_layout(ty), UnionLayout::Common(_))
            }
            _ => false,
        };
        if !is_aggregate {
            return None;
        }
        let mut leaves = Vec::new();
        (collect(self, ty, "", &mut leaves) && !leaves.is_empty() && leaves.len() <= 4)
            .then_some(leaves)
    }

    pub(in crate::llvm) fn extract_phi_leaves(
        &mut self,
        ty: &Type,
        value: &str,
        leaves: &[(String, String)],
    ) -> Vec<String> {
        if value == "poison" {
            return vec!["poison".to_owned(); leaves.len()];
        }
        let llvm = self.ty(ty);
        leaves
            .iter()
            .map(|(path, _)| self.value(format!("extractvalue {llvm} {value}, {path}")))
            .collect()
    }

    pub(in crate::llvm) fn join_phi_leaves(
        &mut self,
        ty: &Type,
        leaves: &[(String, String)],
        then_leaves: &[String],
        then_end: &str,
        else_leaves: &[String],
        else_end: &str,
    ) -> String {
        // Emit all `phi` instructions grouped at the top of the merge block before any
        // `insertvalue` instructions.
        let merged: Vec<String> = leaves
            .iter()
            .zip(then_leaves.iter().zip(else_leaves.iter()))
            .map(|((_, leaf_ty), (then_v, else_v))| {
                self.value(format!(
                    "phi {leaf_ty} [ {then_v}, %{then_end} ], [ {else_v}, %{else_end} ]"
                ))
            })
            .collect();
        let llvm = self.ty(ty);
        let mut result = "zeroinitializer".to_owned();
        for ((path, leaf_ty), value) in leaves.iter().zip(&merged) {
            result = self.value(format!(
                "insertvalue {llvm} {result}, {leaf_ty} {value}, {path}"
            ));
        }
        result
    }

    /// Scalar/register leaf count for types kept directly as SSA values without stack slots
    /// (PB16, PR17): single-register scalars/references/SIMD, plus non-dropping flat aggregates
    /// (slices `ref [T]` / `ref mut [T..]`, `Rational`, and tuples/records of 1..=4 direct-SSA
    /// leaves within the 32-byte `PROMOTED_BYVAL_THRESHOLD`).
    pub(in crate::llvm) fn direct_ssa_leaves(ty: &Type, module: &CheckedModule) -> Option<usize> {
        match ty {
            Type::Integer(..)
            | Type::Binary(_)
            | Type::Decimal(_)
            | Type::FixedPoint(..)
            | Type::Simd(_)
            | Type::Bool
            | Type::Unit
            | Type::Char
            | Type::Utf8Char
            | Type::FnPtr(_) => Some(1),
            Type::Reference(..) => Some(if ty.is_descriptor_ref() { 2 } else { 1 }),
            Type::Handle(..) => (!ty.needs_drop(&module.types())).then_some(1),
            Type::Rational(_) => {
                (storage_layout(ty, module).0 <= facts::PROMOTED_BYVAL_THRESHOLD).then_some(2)
            }
            Type::Tuple(elements)
                if !elements.is_empty()
                    && elements.len() <= 4
                    && storage_layout(ty, module).0 <= facts::PROMOTED_BYVAL_THRESHOLD =>
            {
                let mut total = 0usize;
                for element in elements {
                    total += Self::direct_ssa_leaves(element, module)?;
                    if total > 4 {
                        return None;
                    }
                }
                Some(total)
            }
            Type::Record(id, _) if module.records[*id].packed.is_some() => Some(1),
            Type::Record(id, arguments)
                if !module.records[*id].is_layout_opaque()
                    && module.records[*id].com_methods_for.is_none()
                    && !ty.needs_drop(&module.types())
                    && storage_layout(ty, module).0 <= facts::PROMOTED_BYVAL_THRESHOLD =>
            {
                let fields = module.types().record_fields(*id, arguments);
                if fields.is_empty() || fields.len() > 4 {
                    return None;
                }
                let mut total = 0usize;
                for field in &fields {
                    total += Self::direct_ssa_leaves(field, module)?;
                    if total > 4 {
                        return None;
                    }
                }
                Some(total)
            }
            _ => None,
        }
    }

    /// Whether a binding of `local` is its SSA value, with no slot (PB16, PR17): the local is
    /// immutable, the body never names its storage and no closure captures it
    /// (`escape::addressed_locals`), and its type is a non-dropping scalar or small flat aggregate.
    pub(in crate::llvm) fn holds_value(&self, local: &Local) -> bool {
        !local.mutable
            && self
                .addressed_locals
                .as_ref()
                .is_some_and(|addressed| !addressed.contains(&local.id))
            && Self::direct_ssa_leaves(&local.ty, self.module).is_some()
    }

    pub(in crate::llvm) fn ssa_place_value(&mut self, expression: &TypedExpr) -> Option<String> {
        match &expression.kind {
            TypedExprKind::Local(id) => self.ssa_locals.get(id).cloned(),
            TypedExprKind::Field(record, index) => {
                let aggregate = self.ssa_place_value(record)?;
                if self.packed_layout(&record.ty).is_some() {
                    return Some(self.extract_packed_field(
                        &record.ty,
                        *index,
                        &aggregate,
                        &expression.ty,
                    ));
                }
                let indices = self.record_val_indices(&record.ty, *index);
                Some(self.value(format!(
                    "extractvalue {} {aggregate}, {indices}",
                    self.ty(&record.ty)
                )))
            }
            _ => None,
        }
    }

    /// Binds `local` to `value`: as the value itself (`holds_value`), or in a new slot.
    pub(in crate::llvm) fn bind_local(&mut self, local: &Local, value: &str) {
        if local.mutable {
            self.mutable_locals.insert(local.id);
        }
        if self.holds_value(local) {
            debug_assert!(!local.ty.needs_drop(&self.module.types()));
            self.locals.remove(&local.id);
            self.ssa_locals.insert(local.id, value.to_owned());
        } else {
            self.bind_slot(local, value);
        }
    }

    /// Binds a PR20 promoted large `Copy` parameter (`%p{index}` is `ptr` to caller storage).
    /// Immutable parameters read directly through `%p{index}` with zero copy; mutable parameters
    /// materialize a private stack copy so writes never touch the `readonly` pointer.
    fn bind_promoted_parameter(&mut self, parameter: &Local, index: usize) {
        let pname = self.param_name(index);
        if parameter.mutable {
            self.mutable_locals.insert(parameter.id);
            let loaded = self.value(format!("load {}, ptr {pname}", self.ty(&parameter.ty)));
            self.bind_slot(parameter, &loaded);
            return;
        }
        self.readonly_byval_locals.insert(parameter.id);
        self.bind_storage(parameter.id, pname.clone());
        self.declare_debug_pointer(parameter, index, &pname);
    }

    /// Binds a PR57 promoted large `own` parameter (`%p{index}` is `ptr noalias` to caller's
    /// slot, ownership transferred to this callee). When this parameter is borrowed by a
    /// `@tz.specialized.*` `borrowed_worker`, the caller keeps ownership and drops it; otherwise
    /// this function owns and drops the slot (leaving it zeroed before returning).
    fn bind_owned_promoted_parameter(&mut self, parameter: &Local, index: usize) {
        let pname = self.param_name(index);
        if parameter.mutable {
            self.mutable_locals.insert(parameter.id);
            if self.borrowed_locals.contains(&parameter.id) {
                let loaded = self.value(format!("load {}, ptr {pname}", self.ty(&parameter.ty)));
                self.bind_slot(parameter, &loaded);
                return;
            }
        }
        self.bind_storage(parameter.id, pname.clone());
        if parameter.ty.needs_drop(&self.module.types())
            && !self.borrowed_locals.contains(&parameter.id)
        {
            if let Some(paths) = self.borrowed_field_paths.get(&parameter.id) {
                self.borrowed_slot_paths
                    .insert(pname.clone(), paths.clone());
            }
            self.own_slot(parameter.id, pname.clone(), &parameter.ty);
            let extra = self.owned_callback_frames(parameter.id);
            if !extra.is_empty() {
                self.bind_frames(parameter, extra);
            }
        }
        self.declare_debug_pointer(parameter, index, &pname);
    }

    /// Declares parameter `index`, whose value is in the memory that `pointer` names, for a
    /// debugger: a slot holds the pointer, and the variable is what the pointer leads to.
    pub(in crate::llvm) fn declare_debug_pointer(
        &mut self,
        parameter: &Local,
        index: usize,
        pointer: &str,
    ) {
        if let Some(scope) = self.debug_scope {
            self.debug_local_types
                .insert(parameter.id, parameter.ty.clone());
            if parameter.provenance == crate::syntax::Provenance::User
                && parameter.name != "_"
                && let Some((_, _, variable, location)) =
                    self.globals
                        .debug_variable(self.module, scope, parameter, Some(index + 1))
            {
                let dbg_slot = self.fresh();
                self.allocas
                    .push(format!("{dbg_slot} = alloca ptr, align 8"));
                self.lines
                    .push(format!("  store ptr {pointer}, ptr {dbg_slot}"));
                self.intrinsics
                    .insert("declare void @llvm.dbg.declare(metadata, metadata, metadata)".into());
                self.debug_declarations.push(format!(
                    "call void @llvm.dbg.declare(metadata ptr {dbg_slot}, metadata !{variable}, metadata !DIExpression(DW_OP_deref)), !dbg !{location}"
                ));
            }
        }
    }

    /// GE35: returns the 1-based parameter position when `local` is a bound parameter of an
    /// inlined callee (placed in the callee's copy instance).
    fn inlined_parameter_index(&self, local: &Local) -> Option<usize> {
        let crate::inlined::Origin::Function(callee_id) = self.module.inlined.origin(local.span)
        else {
            return None;
        };
        let written = self.module.inlined.written(local.span);
        if written == Span::default() {
            return None;
        }
        let callee = self.module.functions.get(callee_id)?;
        callee
            .parameters
            .iter()
            .enumerate()
            .find(|(_, param)| {
                param.provenance == crate::syntax::Provenance::User
                    && param.name != "_"
                    && param.name == local.name
                    && param.span == written
                    && codegen_identity(&param.ty) == codegen_identity(&local.ty)
            })
            .map(|(index, _)| index + 1)
    }

    /// Declares `local`, whose value is in `slot`, for a debugger.
    pub(in crate::llvm) fn declare_debug_slot(&mut self, local: &Local, slot: &str) {
        let Some(scope) = self.debug_scope else {
            return;
        };
        self.debug_local_types.insert(local.id, local.ty.clone());
        if local.name == "_" {
            return;
        }
        let parameter = if self.module.inlined.is_instance(local.span) {
            match self.inlined_parameter_index(local) {
                Some(arg) => Some(arg),
                None if local.provenance == crate::syntax::Provenance::User => None,
                None => return,
            }
        } else if local.provenance == crate::syntax::Provenance::User {
            self.function
                .parameters
                .iter()
                .position(|parameter| parameter.id == local.id)
                .map(|index| index + 1)
        } else {
            return;
        };
        if let Some((frame_scope, inlined_at, variable, location)) =
            self.globals
                .debug_variable(self.module, scope, local, parameter)
        {
            if let Some(arg) = parameter
                && inlined_at.is_some()
                && !self
                    .declared_inlined_params
                    .insert((frame_scope, inlined_at, arg))
            {
                return;
            }
            self.intrinsics
                .insert("declare void @llvm.dbg.declare(metadata, metadata, metadata)".into());
            self.debug_declarations.push(format!(
                "call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{variable}, metadata !DIExpression()), !dbg !{location}"
            ));
        }
    }

    /// GE35: emits `llvm.dbg.declare` / `llvm.dbg.value` for any substituted parameters recorded
    /// on the inlined frames surrounding `span` when first entering that copy instance.
    fn emit_inlined_debug_args(&mut self, span: Span) {
        let Some(scope) = self.debug_scope else {
            return;
        };
        if !self.module.inlined.has_params() {
            return;
        }
        let Some(instance) = span
            .source
            .filter(|_| self.module.inlined.is_instance(span))
        else {
            return;
        };
        if !self.emitted_debug_instances.insert(instance) {
            return;
        }
        let frames = self.module.inlined.frames(span);
        for start in (0..frames.len()).rev() {
            let suffix = &frames[start..];
            let chain: Vec<usize> = suffix.iter().map(|frame| frame.copy).collect();
            let Some(params) = self.module.inlined.params_for(&chain) else {
                continue;
            };
            if !self.emitted_inlined_chains.insert(chain) {
                continue;
            }
            for param in params {
                let Some(binding) = self.resolve_param_debug_binding(param) else {
                    continue;
                };
                let Some((frame_scope, inlined_at, variable, location)) = self
                    .globals
                    .debug_inlined_param(self.module, scope, suffix, param)
                else {
                    continue;
                };
                if !self
                    .declared_inlined_params
                    .insert((frame_scope, inlined_at, param.arg))
                {
                    continue;
                }
                match binding {
                    ParamDebugBinding::Declare(slot) => {
                        self.intrinsics.insert(
                            "declare void @llvm.dbg.declare(metadata, metadata, metadata)".into(),
                        );
                        self.debug_declarations.push(format!(
                            "call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{variable}, metadata !DIExpression()), !dbg !{location}"
                        ));
                    }
                    ParamDebugBinding::Value { operand, expr } => {
                        self.intrinsics.insert(
                            "declare void @llvm.dbg.value(metadata, metadata, metadata)".into(),
                        );
                        self.lines.push(format!(
                            "  call void @llvm.dbg.value(metadata {operand}, metadata !{variable}, metadata !DIExpression({expr})), !dbg !{location}"
                        ));
                    }
                }
            }
        }
    }

    fn current_block_terminated(&self) -> bool {
        self.lines.last().is_some_and(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("br ")
                || trimmed.starts_with("ret ")
                || trimmed.starts_with("unreachable")
                || trimmed.starts_with("switch ")
        })
    }

    fn resolve_param_debug_binding(
        &self,
        param: &crate::inlined::InlinedParam,
    ) -> Option<ParamDebugBinding> {
        let value_binding = |operand: String, expr: &'static str| {
            (!self.current_block_terminated()).then_some(ParamDebugBinding::Value { operand, expr })
        };
        match &param.value {
            crate::inlined::ParamValue::Local(id) => {
                if let Some(outer_ty) = self.debug_local_types.get(id)
                    && codegen_identity(outer_ty) != codegen_identity(&param.ty)
                {
                    return None;
                }
                if let Some(slot) = self.locals.get(id).cloned() {
                    if self.debug_allocas.contains(&slot) {
                        Some(ParamDebugBinding::Declare(slot))
                    } else {
                        value_binding(format!("ptr {slot}"), "DW_OP_deref")
                    }
                } else {
                    let val = self.ssa_locals.get(id)?.clone();
                    let ty = self.ty(&param.ty);
                    value_binding(format!("{ty} {val}"), "")
                }
            }
            crate::inlined::ParamValue::BorrowLocal { id, pointee } => {
                if let Some(outer_ty) = self.debug_local_types.get(id)
                    && codegen_identity(outer_ty) != codegen_identity(pointee)
                {
                    return None;
                }
                if param.ty.is_descriptor_ref() && *pointee == Type::Utf8String && self.uses_sso() {
                    return None;
                }
                let slot = self.locals.get(id)?.clone();
                if param.ty.is_descriptor_ref() {
                    if self.debug_allocas.contains(&slot) {
                        Some(ParamDebugBinding::Declare(slot))
                    } else {
                        value_binding(format!("ptr {slot}"), "DW_OP_deref")
                    }
                } else {
                    value_binding(format!("ptr {slot}"), "")
                }
            }
            crate::inlined::ParamValue::Int(value) => {
                let ty = self.ty(&param.ty);
                value_binding(format!("{ty} {value}"), "")
            }
            crate::inlined::ParamValue::Float(value) => {
                let ty = self.ty(&param.ty);
                value_binding(format!("{ty} {value}"), "")
            }
            crate::inlined::ParamValue::Bool(value) => {
                let lit = if *value { "1" } else { "0" };
                value_binding(format!("i1 {lit}"), "")
            }
            crate::inlined::ParamValue::Unit => value_binding("i8 0".into(), ""),
        }
    }

    /// Binds `local` to a new slot that holds `value`.
    pub(in crate::llvm) fn bind_slot(&mut self, local: &Local, value: &str) {
        if local.mutable {
            self.mutable_locals.insert(local.id);
        }
        self.forget_temporary(value);
        let slot = self.slot(&local.ty);
        self.declare_debug_slot(local, &slot);
        let store = format!("store {} {value}, ptr {slot}", self.ty(&local.ty));
        if self.debug_scope.is_some()
            && self
                .function
                .parameters
                .iter()
                .any(|parameter| parameter.id == local.id)
        {
            // As in Clang, the parameters' stores have no location: they belong to the prologue,
            // so a breakpoint on the function stops where the parameters have their values (G16 D7).
            self.lines.push(format!("  {store}"));
        } else if self.module.inlined.written(local.span) == Span::default() {
            self.instruction(store);
        } else {
            // A binding's store is located at its declaration, so stepping does not go back to
            // the start of the enclosing block (G16 D7).
            let previous = std::mem::replace(&mut self.current_span, local.span);
            self.instruction(store);
            self.current_span = previous;
        }
        self.bind_storage(local.id, slot.clone());
        if local.ty.needs_drop(&self.module.types()) && !self.borrowed_locals.contains(&local.id) {
            if let Some(paths) = self.borrowed_field_paths.get(&local.id) {
                self.borrowed_slot_paths.insert(slot.clone(), paths.clone());
                self.make_dynamic(local.id);
            }
            self.own_slot_staged(
                local.id,
                slot,
                &local.ty,
                local.is_pipe_temp().then_some(self.temporaries.len()),
            );
            let extra = self.owned_callback_frames(local.id);
            if !extra.is_empty() {
                self.bind_frames(local, extra);
            }
        }
    }

    fn owned_callback_frames(&self, local_id: usize) -> Vec<Frame> {
        fn insert_path(map: &mut BTreeMap<usize, Vec<Frame>>, path: &[usize], frame: Frame) {
            if path.len() == 1 {
                map.entry(path[0]).or_default().push(frame);
                return;
            }
            let entry = map.entry(path[0]).or_default();
            if let Some(Frame::Aggregate(inner)) = entry
                .iter_mut()
                .find(|existing| matches!(existing, Frame::Aggregate(_)))
            {
                insert_path(inner, &path[1..], frame);
            } else {
                let mut inner = BTreeMap::new();
                insert_path(&mut inner, &path[1..], frame);
                entry.push(Frame::Aggregate(inner));
            }
        }
        let mut direct = Vec::new();
        let mut fields = BTreeMap::new();
        for ((id, path), (target, captures)) in &self.owned_callback_captures {
            if *id != local_id {
                continue;
            }
            let frame = Frame::OwnedCaptures {
                function: target.function,
                count: target.bound,
                captures: captures.clone(),
            };
            if path.is_empty() {
                direct.push(frame);
            } else {
                insert_path(&mut fields, path, frame);
            }
        }
        if !fields.is_empty() {
            direct.push(Frame::Aggregate(fields));
        }
        direct
    }

    /// Makes `pointer` the storage of the local `id`.
    pub(in crate::llvm) fn bind_storage(&mut self, id: usize, pointer: String) {
        self.moved_slots.remove(&pointer);
        self.ssa_locals.remove(&id);
        self.locals.insert(id, pointer);
    }

    /// Makes the local `id` another name of `place`: of its value, if that is a local or flat
    /// field projection without a slot, and of its storage otherwise.
    pub(in crate::llvm) fn bind_alias(&mut self, id: usize, place: &TypedExpr) {
        if let Some(value) = self.ssa_place_value(place) {
            if self
                .addressed_locals
                .as_ref()
                .is_some_and(|addressed| !addressed.contains(&id))
                && Self::direct_ssa_leaves(&place.ty, self.module).is_some()
            {
                self.locals.remove(&id);
                self.ssa_locals.insert(id, value);
            } else {
                let slot = self.spill(&place.ty, &value);
                self.bind_storage(id, slot);
            }
        } else {
            let pointer = self.place(place);
            self.bind_storage(id, pointer);
        }
    }

    pub(in crate::llvm) fn bind_with_next(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
    ) -> Vec<usize> {
        let at_end = std::mem::take(&mut self.ends_body);
        for (local, expression) in bindings {
            if !local.mutable && !self.mutated_locals.contains(&local.id) {
                self.immutable_inits.insert(local.id, expression.clone());
            }
        }
        let virtual_plan = self.plan_virtual_concats(bindings, block_result);
        let mut created_virtual = Vec::new();
        for (bind_index, (local, expression)) in bindings.iter().enumerate() {
            if self.counted
                && let Some((_, prev)) = bind_index.checked_sub(1).and_then(|i| bindings.get(i))
                && crate::coverage::may_exit_early(prev)
            {
                self.cover(crate::coverage::RegionKind::Continuation, prev.span);
            }
            if let Some(&(peel_lhs, peel_rhs)) = virtual_plan.get(&local.id) {
                let vc = self.emit_virtual_concat_binding(expression, peel_lhs, peel_rhs);
                self.virtual_concats.insert(local.id, vc);
                created_virtual.push(local.id);
                self.emit_early_frees(local.id);
                continue;
            }
            if let Some(deferred) = self.try_defer_split_loop(
                local,
                expression,
                &bindings[bind_index + 1..],
                block_result,
            ) {
                if let Some(len_slot) = &deferred.len_slot {
                    self.deferred_split_lengths
                        .insert(local.id, len_slot.clone());
                }
                self.deferred_splits.insert(local.id, deferred);
                self.emit_early_frees(local.id);
                continue;
            }
            if self.try_emit_stack_split_views(
                local,
                expression,
                &bindings[bind_index + 1..],
                block_result,
            ) {
                self.emit_early_frees(local.id);
                continue;
            }
            if let Some(deferred) = self.try_defer_join_producer(
                local,
                expression,
                &bindings[bind_index + 1..],
                block_result,
            ) {
                self.deferred_joins.insert(local.id, deferred);
                self.emit_early_frees(local.id);
                continue;
            }
            if local.provenance == crate::syntax::Provenance::Generated
                && let Some(rest) = local.name.strip_prefix("$cover.body.")
                && let Ok(lambda_id) = rest.parse::<usize>()
            {
                if self.counted {
                    self.cover_body(&self.module.functions[lambda_id]);
                }
                continue;
            }
            if local.name == "$contract.result"
                && local.provenance == crate::syntax::Provenance::Generated
            {
                let result_slot = self.slot(&local.ty);
                let ensures_exit = self.label();
                let outer_target = self.ensures_target.replace(EnsuresTarget {
                    slot: result_slot.clone(),
                    exit: ensures_exit.clone(),
                    scope_base: self.scopes.len(),
                    temporary_base: self.temporaries.len(),
                });
                let value = self.with_temp_scope(|this| this.expression(expression));
                self.forget_temporary(&value);
                self.ensures_target = outer_target;
                self.instruction(format!(
                    "store {} {value}, ptr {result_slot}",
                    self.ty(&local.ty)
                ));
                self.jump(&ensures_exit);
                self.begin(&ensures_exit);
                if self.holds_value(local) {
                    let loaded =
                        self.value(format!("load {}, ptr {result_slot}", self.ty(&local.ty)));
                    self.bind_local(local, &loaded);
                } else {
                    self.bind_storage(local.id, result_slot.clone());
                    if local.ty.needs_drop(&self.module.types())
                        && !self.borrowed_locals.contains(&local.id)
                    {
                        self.own_slot_staged(
                            local.id,
                            result_slot,
                            &local.ty,
                            local.is_pipe_temp().then_some(self.temporaries.len()),
                        );
                    }
                }
                continue;
            }
            let target = (!local.mutable)
                .then(|| call_specialization::target(expression, &self.known_closures, self.module))
                .flatten();
            let borrowed_callback_alias = !local.mutable
                && !self.mutated_locals.contains(&local.id)
                && matches!(
                    expression.kind,
                    TypedExprKind::Local(src_id)
                        if self.borrowed_locals.contains(&src_id)
                            && self.known_closures.contains_key(&src_id)
                );
            let mut field_targets = Vec::new();
            if !local.mutable && !self.mutated_locals.contains(&local.id) {
                self.collect_binding_field_closures(
                    expression,
                    &mut Vec::new(),
                    &mut field_targets,
                );
            }
            if borrowed_callback_alias {
                let value = self.expression_mode(expression, false);
                self.borrowed_locals.insert(local.id);
                self.bind_local(local, &value);
                if let Some(target) = target {
                    self.known_closures.insert(local.id, target);
                }
                self.emit_early_frees(local.id);
                continue;
            }
            let previous = std::mem::replace(
                &mut self.heap_initializer,
                !self.staying.contains(&local.id),
            );
            let stays_array = self.staying_arrays.contains(&local.id);
            let stays_vec_max_pushes = self.staying_vecs.get(&local.id).copied();
            let previous_array = std::mem::replace(&mut self.array_heap_initializer, !stays_array);
            let previous_vec = std::mem::replace(&mut self.vec_max_pushes, stays_vec_max_pushes);
            // An assignment ends the lifetime of the frame before the binding is done with it,
            // except `staying_arrays` / `staying_vecs` bindings, which are proven never reassigned
            // as whole descriptors (PM12 / PM29).
            let unmarked =
                usize::from(local.mutable && !stays_array && stays_vec_max_pushes.is_none());
            self.unmarked_frames += unmarked;
            self.scopes.push(Vec::new());
            let temp_base = self.temporaries.len();
            let kept = self.value_in_slot(expression, local.id, at_end);
            self.temporaries.truncate(temp_base);
            let direct_slot = if kept.is_some() {
                kept
            } else if !self.holds_value(local)
                && let Some((init_ty, initializer)) = Self::direct_fixed_array_init(expression)
                && init_ty == local.ty
            {
                let previous_span = std::mem::replace(&mut self.current_span, expression.span);
                let temp_base = self.temporaries.len();
                let slot = self.emit_fixed_array_init_slot(&local.ty, initializer);
                self.temporaries.truncate(temp_base);
                self.current_span = previous_span;
                Some((slot, Vec::new()))
            } else if !self.holds_value(local)
                && let Some((_, align)) = facts::uses_sret_return(&local.ty, self.module)
                && self.can_direct_sret_expr(expression, &local.ty)
            {
                let previous_span = std::mem::replace(&mut self.current_span, expression.span);
                let temp_base = self.temporaries.len();
                let slot = self.slot_aligned(&local.ty, align);
                self.emit_expr_into_sret(expression, &slot);
                self.temporaries.truncate(temp_base);
                self.current_span = previous_span;
                Some((slot, Vec::new()))
            } else {
                None
            };
            let preserve_borrowed = matches!(
                expression.kind,
                TypedExprKind::Local(src_id) if self.borrowed_field_paths.contains_key(&src_id)
            );
            let prev_preserve_borrowed =
                std::mem::replace(&mut self.preserve_borrowed_fields, preserve_borrowed);
            let value_and_frames = direct_slot.is_none().then(|| {
                if self.globals.coverage.is_none()
                    && let Some(vec_val) =
                        self.try_emit_inplace_vec_builder(bindings, block_result, bind_index)
                {
                    (vec_val, Vec::new())
                } else if self.globals.coverage.is_none()
                    && matches!(expression.kind, TypedExprKind::If { .. })
                    && matches!(expression.ty, Type::Unit | Type::Integer(..) | Type::Bool)
                {
                    (self.expression(expression), Vec::new())
                } else {
                    self.frame_value(expression)
                }
            });
            self.preserve_borrowed_fields = prev_preserve_borrowed;
            let temp_scope = self.scopes.pop().unwrap();
            self.unmarked_frames -= unmarked;
            self.vec_max_pushes = previous_vec;
            self.array_heap_initializer = previous_array;
            self.heap_initializer = previous;
            if let Some((slot, frames)) = direct_slot {
                if local.mutable {
                    self.mutable_locals.insert(local.id);
                }
                self.declare_debug_slot(local, &slot);
                self.bind_storage(local.id, slot.clone());
                if local.ty.needs_drop(&self.module.types())
                    && !self.borrowed_locals.contains(&local.id)
                {
                    self.own_slot_staged(
                        local.id,
                        slot,
                        &local.ty,
                        local.is_pipe_temp().then_some(self.temporaries.len()),
                    );
                }
                self.ranges.bind(self.module, local, expression);
                self.bind_frames(local, frames);
            } else {
                let (value, frames) = value_and_frames.unwrap();
                if !frames.is_empty()
                    && let Some(placed) = &mut self.globals.placed_frame_locals
                {
                    placed.insert(local.id);
                }
                if let TypedExprKind::Local(src_id) = expression.kind {
                    if let Some(paths) = self.borrowed_field_paths.get(&src_id).cloned() {
                        for path in &paths {
                            if let Some(&target) =
                                self.known_field_closures.get(&(src_id, path.clone()))
                            {
                                self.known_field_closures
                                    .insert((local.id, path.clone()), target);
                            }
                        }
                        self.borrowed_field_paths.insert(local.id, paths);
                    }
                }
                self.bind_local(local, &value);
                self.ranges.bind(self.module, local, expression);
                let vec_stack_unowned = stays_vec_max_pushes.is_some()
                    && self.is_unowned_ssa(&local.ty, &value)
                    && self.try_targets.is_empty()
                    && !frames.is_empty()
                    && frames
                        .iter()
                        .all(|frame| matches!(frame, Frame::Vec { .. }));
                self.bind_frames(local, frames);
                if (vec_stack_unowned
                    || (!local.mutable
                        && !self.mutated_locals.contains(&local.id)
                        && self.is_unowned_ssa(&local.ty, &value)
                        && (!matches!(local.ty, Type::Array(_))
                            || (stays_array && self.try_targets.is_empty()))))
                    && let Some(slot) = self.locals.get(&local.id)
                {
                    self.unowned_slots.insert(slot.clone());
                }
            }
            self.drop_scope(&temp_scope);
            if let Some(target) = target {
                self.known_closures.insert(local.id, target);
            }
            for (path, field_target) in field_targets {
                self.known_field_closures
                    .insert((local.id, path), field_target);
            }
            self.emit_early_frees(local.id);
        }
        if self.counted
            && let Some((_, last)) = bindings.last()
            && crate::coverage::may_exit_early(last)
        {
            self.cover(crate::coverage::RegionKind::Continuation, last.span);
        }
        created_virtual
    }

    /// Whether `expression` is a self-tail call that jumps back to `%loop` according to
    /// `self.self_tail` and this worker's borrowed parameters (PR69 D2/D3).
    pub(in crate::llvm) fn is_self_expr(&self, expression: &TypedExpr) -> bool {
        let Some(plan) = &self.self_tail else {
            return false;
        };
        let borrowed = self.borrowed_param_flags();
        let types = self.module.types();
        plan.is_jump_for(expression, self.function, &types, &borrowed)
    }

    fn has_self_tail_in(&self, expression: &TypedExpr) -> bool {
        let Some(plan) = &self.self_tail else {
            return false;
        };
        let borrowed = self.borrowed_param_flags();
        let types = self.module.types();
        plan.has_jump_in_for(expression, self.function, &types, &borrowed)
    }

    /// Per-parameter mask of whether this worker borrows the parameter (or a function value in a
    /// field of it) from its caller (`specialized`).
    pub(in crate::llvm) fn borrowed_param_flags(&self) -> Vec<bool> {
        self.function
            .parameters
            .iter()
            .map(|parameter| self.borrows_parameter(parameter))
            .collect()
    }

    /// Whether this worker borrows `parameter`, or a function value in a field of it, from its caller
    /// (`specialized`), which keeps that value and drops it after the call.
    fn borrows_parameter(&self, parameter: &Local) -> bool {
        self.borrowed_locals.contains(&parameter.id)
            || self.borrowed_field_paths.contains_key(&parameter.id)
    }

    fn contains_mutable_ref(ty: &Type, module: &CheckedModule) -> bool {
        match ty {
            Type::Reference(_, true) => true,
            Type::Array(inner)
            | Type::List(inner)
            | Type::Vec(inner)
            | Type::FixedArray(inner, _)
            | Type::Shared(inner, _)
            | Type::Reference(inner, false) => Self::contains_mutable_ref(inner, module),
            Type::Record(id, arguments) => module
                .types()
                .record_fields(*id, arguments)
                .iter()
                .any(|field| Self::contains_mutable_ref(field, module)),
            Type::Tuple(elements) => elements
                .iter()
                .any(|element| Self::contains_mutable_ref(element, module)),
            Type::Union(id, arguments) => {
                let types = module.types();
                !types.recursive(ty)
                    && (0..module.unions[*id].cases.len()).any(|case| {
                        types
                            .union_payload(*id, arguments, case)
                            .is_some_and(|payload| Self::contains_mutable_ref(&payload, module))
                    })
            }
            _ => false,
        }
    }

    /// Whether `expression` is a place rooted in static storage or an immutable, non-aliased,
    /// non-dropping local, reached only through inline projections (fields, union payloads,
    /// fixed-length arrays). Such storage cannot be mutated, moved, or freed before the call ends.
    fn is_frozen_stack_place(&self, mut expression: &TypedExpr) -> bool {
        let types = self.module.types();
        loop {
            match &expression.kind {
                TypedExprKind::Static(_) => return true,
                TypedExprKind::Local(id) => {
                    return !self.mutable_locals.contains(id)
                        && !self.borrowed_locals.contains(id)
                        && !expression.ty.needs_drop(&types);
                }
                TypedExprKind::Field(inner, _)
                | TypedExprKind::UnionPayload { value: inner, .. } => expression = inner,
                TypedExprKind::Index(inner, _) if matches!(inner.ty, Type::FixedArray(..)) => {
                    expression = inner;
                }
                _ => return false,
            }
        }
    }

    /// Whether `expression` is a pure read with no side effects, no mutation, no function call,
    /// and no move of any dropping value.
    fn is_pure_read_expr(&self, expression: &TypedExpr) -> bool {
        let types = self.module.types();
        match &expression.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Rational(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit => true,
            TypedExprKind::Static(_) | TypedExprKind::Local(_) => !expression.ty.needs_drop(&types),
            TypedExprKind::Borrow(inner, false) => {
                matches!(
                    inner.kind,
                    TypedExprKind::Local(_) | TypedExprKind::Static(_)
                )
            }
            TypedExprKind::Length(inner) | TypedExprKind::StringLength(inner) => {
                matches!(
                    inner.kind,
                    TypedExprKind::Local(_) | TypedExprKind::Static(_)
                ) || self.is_pure_read_expr(inner)
            }
            TypedExprKind::Field(inner, _)
            | TypedExprKind::UnionTag(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::Cast(inner)
            | TypedExprKind::Unary(_, inner) => {
                !expression.ty.needs_drop(&types) && self.is_pure_read_expr(inner)
            }
            TypedExprKind::Binary(op, left, right) if *op != BinaryOp::Pipe => {
                !expression.ty.needs_drop(&types)
                    && self.is_pure_read_expr(left)
                    && self.is_pure_read_expr(right)
            }
            TypedExprKind::Index(base, index) => {
                !expression.ty.needs_drop(&types)
                    && self.is_pure_read_expr(base)
                    && self.is_pure_read_expr(index)
            }
            _ => false,
        }
    }

    /// Evaluates `argument` for a PR20 promoted `ptr readonly nocapture` parameter at `index` of
    /// a direct call with arguments `arguments`, returning an LLVM `ptr` while preserving
    /// left-to-right evaluation order and value-snapshot semantics.
    fn eval_promoted_argument(
        &mut self,
        argument: &TypedExpr,
        index: usize,
        arguments: &[TypedExpr],
    ) -> String {
        let refs: Vec<&TypedExpr> = arguments.iter().collect();
        let order: Vec<usize> = (0..arguments.len()).collect();
        self.eval_promoted_argument_ordered(argument, index, index, &refs, &order)
    }

    fn eval_promoted_argument_ordered(
        &mut self,
        argument: &TypedExpr,
        param_index: usize,
        eval_step: usize,
        arguments: &[&TypedExpr],
        eval_order: &[usize],
    ) -> String {
        if self.is_place(argument) {
            let safe_direct = if self.is_frozen_stack_place(argument) {
                true
            } else {
                let later_pure = eval_order[eval_step + 1..]
                    .iter()
                    .all(|&later| self.is_pure_read_expr(arguments[later]));
                let other_has_mut_ref = arguments.iter().enumerate().any(|(other, arg)| {
                    other != param_index
                        && (Self::contains_mutable_ref(&arg.ty, self.module)
                            || matches!(arg.kind, TypedExprKind::Borrow(_, true)))
                });
                later_pure && !other_has_mut_ref
            };
            if safe_direct {
                return self.place(argument);
            }
        }
        let value = self.expression(argument);
        self.spill(&argument.ty, &value)
    }

    /// Evaluates `argument` for a PR20 parameter in `tail_reusable_byval`, storing it into a
    /// fresh aligned writable stack slot whose lifetime lasts until `end_owned_call_args`.
    fn eval_tail_reusable_byval_argument(
        &mut self,
        argument: &TypedExpr,
        align: usize,
        owned_args: &mut OwnedCallArgs,
    ) -> String {
        let value = self.expression(argument);
        let slot = self.slot_aligned(&argument.ty, align);
        self.emit_lifetime_start_unsized(&slot);
        self.instruction(format!(
            "store {} {value}, ptr {slot}",
            self.ty(&argument.ty)
        ));
        self.forget_temporary(&value);
        owned_args.staged_slots.push(slot.clone());
        slot
    }

    fn begin_owned_call_args(&mut self) -> OwnedCallArgs {
        OwnedCallArgs::default()
    }

    fn stage_owned_call_slot(
        &mut self,
        owned_args: &mut OwnedCallArgs,
        slot: &str,
        ty: &Type,
        borrowed_paths: Option<Vec<Vec<usize>>>,
    ) {
        if let Some(paths) = borrowed_paths
            && !paths.is_empty()
        {
            self.borrowed_slot_paths.insert(slot.to_owned(), paths);
            owned_args.borrowed_slots.push(slot.to_owned());
        }
        self.own_until_call(owned_args, slot, ty);
        owned_args.staged_slots.push(slot.to_owned());
    }

    /// Lets the innermost scope own the argument of type `ty` in `slot` until
    /// `disarm_owned_call_args`, so that a jump out of a later argument drops it, among the
    /// finished temporaries in the order of making (`drop_on_jump`).
    pub(in crate::llvm) fn own_until_call(
        &mut self,
        owned_args: &mut OwnedCallArgs,
        slot: &str,
        ty: &Type,
    ) {
        if ty.needs_drop(&self.module.types()) {
            let scope_idx = self.scopes.len() - 1;
            let made_after = self.temporaries.len();
            self.scopes[scope_idx].push(Owned::staged(slot, ty, made_after));
            owned_args
                .staged_drop_entries
                .push((scope_idx, slot.to_owned()));
        }
    }

    fn disarm_owned_call_args(&mut self, owned_args: &OwnedCallArgs) {
        for (scope_idx, slot) in owned_args.staged_drop_entries.iter().rev() {
            if let Some(pos) = self.scopes[*scope_idx]
                .iter()
                .rposition(|owned| &owned.slot == slot)
            {
                self.scopes[*scope_idx].remove(pos);
            }
        }
        for slot in &owned_args.borrowed_slots {
            self.borrowed_slot_paths.remove(slot);
        }
        for (scope_idx, slot) in &owned_args.direct_locals {
            if let Some(pos) = self.scopes[*scope_idx]
                .iter()
                .rposition(|owned| &owned.slot == slot)
            {
                self.scopes[*scope_idx].remove(pos);
            }
        }
    }

    fn end_owned_call_args(&mut self, owned_args: &OwnedCallArgs) {
        for slot in owned_args.staged_slots.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
    }

    /// Evaluates `argument` for a PR57 promoted large `own` parameter (`ptr noalias noundef`) at
    /// `param_index`, returning an LLVM `ptr` to storage whose ownership transfers to the callee.
    /// Moves an unaliased local slot directly with zero copy (deferring scope removal until all
    /// later arguments succeed so early `return`/`break`/`continue`/`raise` still drops it);
    /// otherwise stages into a lifetime-bracketed temporary slot registered on the active enclosing
    /// scope until `disarm_owned_call_args` runs right before the call.
    fn eval_owned_promoted_argument(
        &mut self,
        arguments: &[&TypedExpr],
        eval_order: &[usize],
        param_index: usize,
        align: usize,
        owned_args: &mut OwnedCallArgs,
    ) -> String {
        let argument = arguments[param_index];
        if let Some(slot) = self.lent_slot(arguments, eval_order, param_index)
            && !self.meeting_slots.contains(&slot)
        {
            self.leave_in_slot(argument, &slot);
            return slot;
        }
        if let TypedExprKind::Local(id) = argument.kind
            && !self.borrowed_locals.contains(&id)
            && !self.readonly_byval_locals.contains(&id)
            && !self.borrowed_field_paths.contains_key(&id)
            && !self.mutated_locals.contains(&id)
            && !self.clones_on_take(argument)
            && let Some(slot) = self.locals.get(&id).cloned()
            && !self.unowned_slots.contains(&slot)
            && !self.frame_slots.contains_key(&slot)
            && self.try_targets.is_empty()
            && !arguments.iter().enumerate().any(|(other, arg)| {
                other != param_index && call_specialization::mentions_local(arg, id)
            })
            && !self.scopes.is_empty()
            && !owned_args.direct_locals.iter().any(|(_, s)| s == &slot)
            && self.scopes[self.scopes.len() - 1]
                .iter()
                .any(|owned| owned.slot == slot)
        {
            // Keep caller drop responsibility armed while later arguments evaluate;
            // `disarm_owned_call_args` removes it immediately before emitting the call. A jump
            // drops it as the finished argument that it is, where it was made, and a scope lists
            // such items in the order of making, so it goes to the end of its scope.
            let scope_idx = self.scopes.len() - 1;
            let made_after = self.temporaries.len();
            if let Some(position) = self.scopes[scope_idx]
                .iter()
                .rposition(|owned| owned.slot == slot)
            {
                let mut owned = self.scopes[scope_idx].remove(position);
                owned.staged = Some(made_after);
                self.scopes[scope_idx].push(owned);
            }
            owned_args.direct_locals.push((scope_idx, slot.clone()));
            return slot;
        }
        let slot = self.slot_aligned(&argument.ty, align);
        self.emit_lifetime_start_unsized(&slot);
        if self.keeps_slots() {
            let mut storage = forward::Storage::Whole(forward::Slot::new(slot.clone()));
            self.store(argument, &mut storage, false);
        } else if self.can_direct_sret_expr(argument, &argument.ty) {
            self.emit_expr_into_sret(argument, &slot);
        } else if let Some(src_slot) = self.movable_local_slot(argument) {
            self.copy_slot_bytes(&argument.ty, &slot, &src_slot);
            if argument.ty.needs_drop(&self.module.types()) {
                let zeroed = self.lines.len();
                self.zero_slot_fields(&argument.ty, &src_slot);
                self.note_moved(argument, zeroed);
                if self.try_targets.is_empty() {
                    self.moved_slots.insert(src_slot);
                }
            }
        } else {
            let value = self.expression(argument);
            self.instruction(format!(
                "store {} {value}, ptr {slot}",
                self.ty(&argument.ty)
            ));
            self.forget_temporary(&value);
        }
        self.stage_owned_call_slot(owned_args, &slot, &argument.ty, None);
        slot
    }

    fn tail_context(&self) -> GuaranteedTailContext<'_> {
        GuaranteedTailContext {
            module: self.module,
            tail_groups: &self.globals.tail_groups,
            tail_reusable_byval: &self.globals.tail_reusable_byval,
            tail_scratch: &self.globals.tail_scratch,
            multiversion: self.globals.multiversion,
        }
    }

    /// Whether any self-tail-call in `self.function.body` rebinds promoted parameter `param_index`
    /// to a local self-tail slot (making `%p{param_index}` point into this stack frame and therefore
    /// unsafe to forward through `musttail`).
    fn body_rebinds_promoted_param(&self, param_index: usize) -> bool {
        let borrowed = self.borrowed_param_flags();
        self.tail_context().body_rebinds_promoted_param(
            self.function_id,
            self.self_tail.as_ref(),
            &borrowed,
            param_index,
        )
    }

    /// The callee of a call at the end of this function that the language guarantees to be a tail
    /// call (PM09 D1), or `None`. It is a full call of a function of the same direct-call group
    /// (the cycle of a mutual recursion), by name; neither function has captures or is a tzroutine body or
    /// takes a value that may hold a borrow, since the callee must not reach this frame; both take the
    /// same parameters; and the result is, by its language type, a flag, a character, `unit` or a
    /// number of at most 64 bits (`escape::guaranteed_result`), which stays in a register on every
    /// target. Every call that this does not cover is an ordinary call that returns here, and a call
    /// that it covers is always a `musttail` call, never an ordinary one.
    pub(in crate::llvm) fn guaranteed_tail(
        &self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<usize> {
        if !self.globals.tail_calls
            || self.borrowed_worker
            || self.symbol.starts_with("@tz.specialized.")
        {
            return None;
        }
        let borrowed = self.borrowed_param_flags();
        self.tail_context().guaranteed_tail(
            self.function_id,
            self.self_tail.as_ref(),
            &borrowed,
            callee,
            arguments,
        )
    }

    /// Calls function `id`, which `guaranteed_tail` accepted, as the last thing that this function
    /// does: the arguments are evaluated from left to right, what the function still owns is dropped,
    /// and the `musttail` call and the `ret` follow without a line between them, so that the callee
    /// takes the place of this frame. The drops come before the call, as they do before the jump of a
    /// tail call to the function itself. An owned argument that is passed in memory goes into the
    /// memory that this function got its own parameter in, after the old value there has been
    /// dropped; the parameter that is passed on as it is stays where it is.
    pub(in crate::llvm) fn guaranteed_call(&mut self, id: usize, arguments: &[TypedExpr]) {
        if let Some(group) = self
            .globals
            .tail_scratch
            .same_group(self.function_id, id)
            .cloned()
        {
            self.guaranteed_call_tail_scratch(id, arguments, &group);
            return;
        }
        enum Passed {
            Value(String),
            /// The value of the argument, for the memory of this function's parameter of this number.
            Stored(usize, Type, String),
            /// This function's parameter of this number, which the callee takes over as it is.
            Forwarded(usize),
        }
        let target_params = self.module.functions[id].signature.parameters.clone();
        let mut forwarded = BTreeSet::new();
        let mut passed = Vec::with_capacity(arguments.len());
        for (index, (argument, param_ty)) in arguments.iter().zip(&target_params).enumerate() {
            if self.globals.is_tail_reusable_byval(id, index) {
                let parameter = &self.function.parameters[index];
                if !self.has_loop_prologue
                    && !parameter.mutable
                    && matches!(argument.kind, TypedExprKind::Local(local) if local == parameter.id)
                {
                    passed.push(Passed::Forwarded(index));
                } else {
                    let value = self.expression(argument);
                    passed.push(Passed::Stored(index, argument.ty.clone(), value));
                }
            } else if facts::promoted_byval_param(param_ty, self.module).is_some() {
                passed.push(Passed::Value(match argument.kind {
                    TypedExprKind::Static(_) => self.place(argument),
                    TypedExprKind::Local(local_id) => self.locals[&local_id].clone(),
                    _ => unreachable!("guaranteed_tail verified caller-owned promoted arg"),
                }));
            } else if facts::promoted_owned_param(param_ty, self.module).is_some() {
                // With a loop prologue the parameter may be in a slot of the frame, which is gone.
                let parameter = &self.function.parameters[index];
                let alone = !arguments.iter().enumerate().any(|(other, arg)| {
                    other != index && call_specialization::mentions_local(arg, parameter.id)
                });
                if !self.has_loop_prologue
                    && !parameter.mutable
                    && alone
                    && matches!(argument.kind, TypedExprKind::Local(local) if local == parameter.id)
                    && !arguments[index + 1..].iter().any(Self::expr_contains_jump)
                {
                    forwarded.insert(self.param_name(index));
                    passed.push(Passed::Forwarded(index));
                } else {
                    let value = self.expression(argument);
                    passed.push(Passed::Stored(index, argument.ty.clone(), value));
                }
            } else {
                passed.push(Passed::Value(self.expression(argument)));
            }
        }
        if forwarded.is_empty() {
            self.drop_all();
        } else {
            self.drop_all_except(&forwarded);
        }
        let values: Vec<String> = passed
            .into_iter()
            .map(|passed| match passed {
                Passed::Value(value) => value,
                Passed::Forwarded(index) => self.param_name(index),
                Passed::Stored(index, ty, value) => {
                    let home = format!("%arg{index}");
                    self.instruction(format!("store {} {value}, ptr {home}", self.ty(&ty)));
                    home
                }
            })
            .collect();
        let target = &self.module.functions[id];
        let result = self.ty(&target.signature.result);
        let passed: Vec<_> = values
            .iter()
            .zip(&target.signature.parameters)
            .map(|(value, ty)| format!("{} {value}", facts::param_llvm_type(ty, self.module)))
            .collect();
        let call = self.value(format!(
            "musttail call fastcc {result} @tz.fn.{}({})",
            self.globals.function_name(id),
            passed.join(", ")
        ));
        self.instruction(format!("ret {result} {call}"));
    }

    fn own_scalar_param(&self, index: usize) -> Option<&tail_scratch::ScalarParam> {
        (!self.borrowed_worker && !self.symbol.starts_with("@tz.specialized."))
            .then(|| {
                self.globals
                    .tail_scratch
                    .scalar_param(self.function_id, index)
            })
            .flatten()
    }

    fn own_tail_scratch_bytes(&self) -> Option<usize> {
        (!self.borrowed_worker && !self.symbol.starts_with("@tz.specialized."))
            .then(|| self.globals.tail_scratch.scratch_bytes(self.function_id))
            .flatten()
    }

    pub(in crate::llvm) fn load_record_field_path(
        &mut self,
        root_ty: &Type,
        root_ptr: &str,
        path: &[usize],
        scalar_ty: &str,
    ) -> String {
        let mut cur_ty = root_ty.clone();
        let mut cur_ptr = root_ptr.to_owned();
        let types = self.module.types();
        let mut guaranteed = layout::natural_llvm_align(root_ty, self.module);
        for &field_idx in path {
            let offset = layout::field_byte_offset(&cur_ty, field_idx, self.module);
            guaranteed = layout::gcd_pow2(guaranteed, offset);
            let indices = self.record_gep_indices(&cur_ty, field_idx);
            let rec_llvm = self.ty(&cur_ty);
            cur_ptr = self.value(format!(
                "getelementptr inbounds {rec_llvm}, ptr {cur_ptr}, {indices}"
            ));
            let Type::Record(rec_id, args) = &cur_ty else {
                unreachable!("scalarized field path stays within records");
            };
            cur_ty = types.record_fields(*rec_id, args)[field_idx].clone();
        }
        if guaranteed < layout::natural_llvm_align(&cur_ty, self.module) {
            self.value(format!(
                "load {scalar_ty}, ptr {cur_ptr}, align {guaranteed}"
            ))
        } else {
            self.value(format!("load {scalar_ty}, ptr {cur_ptr}"))
        }
    }

    fn extract_record_field_path(
        &mut self,
        root_ty: &Type,
        root_val: &str,
        path: &[usize],
    ) -> String {
        let mut cur_ty = root_ty.clone();
        let mut cur_val = root_val.to_owned();
        let types = self.module.types();
        for &field_idx in path {
            let indices = self.record_val_indices(&cur_ty, field_idx);
            let rec_llvm = self.ty(&cur_ty);
            cur_val = self.value(format!("extractvalue {rec_llvm} {cur_val}, {indices}"));
            let Type::Record(rec_id, args) = &cur_ty else {
                unreachable!("scalarized field path stays within records");
            };
            cur_ty = types.record_fields(*rec_id, args)[field_idx].clone();
        }
        cur_val
    }

    fn emit_decomposed_paths(
        &mut self,
        expr: &TypedExpr,
        active: &[(usize, &[usize])],
        out: &mut [Option<String>],
    ) {
        if active.is_empty() {
            return;
        }
        if active.iter().any(|(_, path)| path.is_empty()) {
            let value = self.expression(expr);
            for &(slot_idx, path) in active {
                debug_assert!(path.is_empty());
                out[slot_idx] = Some(value.clone());
            }
            return;
        }
        match &expr.kind {
            TypedExprKind::Local(local_id) => {
                for &(slot_idx, path) in active {
                    if let Some(reg) = self
                        .scalar_param_values
                        .get(&(*local_id, path.to_vec()))
                        .cloned()
                    {
                        out[slot_idx] = Some(reg);
                    } else if let Some(val) = self.ssa_locals.get(local_id).cloned() {
                        out[slot_idx] = Some(self.extract_record_field_path(&expr.ty, &val, path));
                    } else {
                        let ptr = self.locals[local_id].clone();
                        let leaf_ty = tail_scratch::record_field_path_type(
                            expr.ty.clone(),
                            path,
                            self.module,
                        )
                        .expect("scalarized path resolves");
                        let scalar_ty = self.ty(&leaf_ty);
                        out[slot_idx] =
                            Some(self.load_record_field_path(&expr.ty, &ptr, path, &scalar_ty));
                    }
                }
            }
            TypedExprKind::Static(_) => {
                let ptr = self.place(expr);
                for &(slot_idx, path) in active {
                    let leaf_ty =
                        tail_scratch::record_field_path_type(expr.ty.clone(), path, self.module)
                            .expect("scalarized path resolves");
                    let scalar_ty = self.ty(&leaf_ty);
                    out[slot_idx] =
                        Some(self.load_record_field_path(&expr.ty, &ptr, path, &scalar_ty));
                }
            }
            TypedExprKind::Record(fields) => {
                let mut needed_by_field: BTreeMap<usize, Vec<(usize, &[usize])>> = BTreeMap::new();
                for &(slot_idx, path) in active {
                    needed_by_field
                        .entry(path[0])
                        .or_default()
                        .push((slot_idx, &path[1..]));
                }
                for (idx, field_expr) in fields {
                    if let Some(sub) = needed_by_field.get(idx) {
                        self.emit_decomposed_paths(field_expr, sub, out);
                    }
                }
            }
            TypedExprKind::RecordUpdate { base, fields } => {
                let updated: BTreeSet<usize> = fields.iter().map(|(idx, _)| *idx).collect();
                let mut base_active: Vec<(usize, &[usize])> = Vec::new();
                let mut needed_by_field: BTreeMap<usize, Vec<(usize, &[usize])>> = BTreeMap::new();
                for &(slot_idx, path) in active {
                    if updated.contains(&path[0]) {
                        needed_by_field
                            .entry(path[0])
                            .or_default()
                            .push((slot_idx, &path[1..]));
                    } else {
                        base_active.push((slot_idx, path));
                    }
                }
                if !base_active.is_empty() {
                    self.emit_decomposed_paths(base, &base_active, out);
                }
                for (idx, field_expr) in fields {
                    if let Some(sub) = needed_by_field.get(idx) {
                        self.emit_decomposed_paths(field_expr, sub, out);
                    }
                }
            }
            _ => {
                let val = self.expression(expr);
                for &(slot_idx, path) in active {
                    out[slot_idx] = Some(self.extract_record_field_path(&expr.ty, &val, path));
                }
            }
        }
    }

    fn emit_scalarized_argument(
        &mut self,
        expr: &TypedExpr,
        spec: &tail_scratch::ScalarParam,
    ) -> Vec<String> {
        if spec.paths.is_empty() {
            if !tail_scratch::is_pure_discardable(expr, self.module) {
                let _ = self.expression(expr);
            }
            return spec
                .slot_tys
                .iter()
                .map(|ty| format!("{ty} {}", tail_scratch::zero_scalar_literal(ty)))
                .collect();
        }
        let mut extracted: Vec<Option<String>> = vec![None; spec.paths.len()];
        if tail_scratch::can_decompose_record_paths(expr, &spec.paths, self.module) {
            let active: Vec<(usize, &[usize])> = spec
                .paths
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.as_slice()))
                .collect();
            self.emit_decomposed_paths(expr, &active, &mut extracted);
        } else {
            let val = self.expression(expr);
            for (slot_idx, path) in spec.paths.iter().enumerate() {
                extracted[slot_idx] = Some(self.extract_record_field_path(&expr.ty, &val, path));
            }
        }
        spec.slot_tys
            .iter()
            .enumerate()
            .map(|(slot_idx, ty)| {
                let val = extracted
                    .get(slot_idx)
                    .and_then(|v| v.as_deref())
                    .unwrap_or_else(|| tail_scratch::zero_scalar_literal(ty));
                format!("{ty} {val}")
            })
            .collect()
    }

    fn pick_scratch_slot(&mut self, avoid: &[String], slot_bytes: usize) -> String {
        if avoid.is_empty() {
            return "%tz.scratch".to_owned();
        }
        let count = avoid.len() + 1;
        let mut slots = Vec::with_capacity(count);
        slots.push("%tz.scratch".to_owned());
        for idx in 1..count {
            let offset = idx * slot_bytes;
            slots.push(self.value(format!(
                "getelementptr inbounds i8, ptr %tz.scratch, i64 {offset}"
            )));
        }
        let mut chosen = slots[count - 1].clone();
        for slot in slots[..count - 1].iter().rev() {
            let mut busy = self.value(format!("icmp eq ptr {slot}, {}", avoid[0]));
            for other in &avoid[1..] {
                let eq = self.value(format!("icmp eq ptr {slot}, {other}"));
                busy = self.value(format!("or i1 {busy}, {eq}"));
            }
            chosen = self.value(format!("select i1 {busy}, ptr {chosen}, ptr {slot}"));
        }
        chosen
    }

    fn scratch_slot_addr(&mut self, slot: usize, slot_bytes: usize) -> String {
        if slot == 0 {
            "%tz.scratch".to_owned()
        } else {
            let offset = slot * slot_bytes;
            self.value(format!(
                "getelementptr inbounds i8, ptr %tz.scratch, i64 {offset}"
            ))
        }
    }

    fn guaranteed_call_tail_scratch(
        &mut self,
        id: usize,
        arguments: &[TypedExpr],
        group: &tail_scratch::GroupInfo,
    ) {
        enum ScratchArg {
            Formatted(String),
            CopyStore(Type, String, Option<usize>),
        }

        let target_params = self.module.functions[id].signature.parameters.clone();
        let incoming_promoted: Vec<String> = self
            .function
            .parameters
            .iter()
            .enumerate()
            .filter(|&(pos, p)| {
                self.own_scalar_param(pos).is_none()
                    && facts::promoted_param(&p.ty, self.module).is_some()
            })
            .map(|(pos, _)| self.param_name(pos))
            .collect();

        let mut owned_args = self.begin_owned_call_args();
        let mut forwarded = BTreeSet::new();
        let mut fwd_ptrs: Vec<String> = Vec::new();
        let mut owned_dsts: Vec<String> = Vec::new();
        let mut args_out = Vec::with_capacity(arguments.len());

        for (index, (argument, param_ty)) in arguments.iter().zip(&target_params).enumerate() {
            if let Some(spec) = self.globals.tail_scratch.scalar_param(id, index).cloned() {
                let scalars = self.emit_scalarized_argument(argument, &spec);
                args_out.push(ScratchArg::Formatted(scalars.join(", ")));
            } else if facts::promoted_byval_param(param_ty, self.module).is_some() {
                if matches!(argument.kind, TypedExprKind::Static(_)) {
                    let ptr = self.place(argument);
                    args_out.push(ScratchArg::Formatted(format!("ptr {ptr}")));
                } else if let TypedExprKind::Local(local_id) = argument.kind
                    && let Some(caller_idx) = self
                        .function
                        .parameters
                        .iter()
                        .position(|p| p.id == local_id)
                    && self.own_scalar_param(caller_idx).is_none()
                    && !self.function.parameters[caller_idx].mutable
                    && &self.function.parameters[caller_idx].ty == param_ty
                    && facts::promoted_byval_param(
                        &self.function.parameters[caller_idx].ty,
                        self.module,
                    )
                    .is_some()
                    && !self.body_rebinds_promoted_param(caller_idx)
                {
                    let ptr = self.locals[&local_id].clone();
                    fwd_ptrs.push(ptr.clone());
                    args_out.push(ScratchArg::Formatted(format!("ptr {ptr}")));
                } else {
                    let value = self.expression(argument);
                    let static_slot = self.globals.tail_scratch.static_slot(argument);
                    args_out.push(ScratchArg::CopyStore(
                        argument.ty.clone(),
                        value,
                        static_slot,
                    ));
                }
            } else if facts::promoted_owned_param(param_ty, self.module).is_some() {
                let fwd_caller = if !self.has_loop_prologue
                    && let TypedExprKind::Local(local_id) = argument.kind
                    && let Some(caller_idx) = self
                        .function
                        .parameters
                        .iter()
                        .position(|p| p.id == local_id)
                    && !self.function.parameters[caller_idx].mutable
                    && &self.function.parameters[caller_idx].ty == param_ty
                    && facts::promoted_owned_param(
                        &self.function.parameters[caller_idx].ty,
                        self.module,
                    )
                    .is_some()
                    && !arguments.iter().enumerate().any(|(other, arg)| {
                        other != index && call_specialization::mentions_local(arg, local_id)
                    })
                    && !arguments[index + 1..].iter().any(Self::expr_contains_jump)
                {
                    Some(caller_idx)
                } else {
                    None
                };
                if let Some(caller_idx) = fwd_caller {
                    let ptr = self.param_name(caller_idx);
                    forwarded.insert(ptr.clone());
                    fwd_ptrs.push(ptr.clone());
                    args_out.push(ScratchArg::Formatted(format!("ptr {ptr}")));
                } else {
                    let dst = if let Some(slot) = self.globals.tail_scratch.static_slot(argument) {
                        self.scratch_slot_addr(slot, group.slot_bytes)
                    } else {
                        let mut avoid = incoming_promoted.clone();
                        avoid.extend(owned_dsts.iter().cloned());
                        self.pick_scratch_slot(&avoid, group.slot_bytes)
                    };
                    if self.can_direct_sret_expr(argument, param_ty) {
                        self.emit_expr_into_sret(argument, &dst);
                    } else if let Some(slot) = self.movable_local_slot(argument) {
                        self.copy_slot_bytes(param_ty, &dst, &slot);
                        if param_ty.needs_drop(&self.module.types()) {
                            let zeroed = self.lines.len();
                            self.zero_slot_fields(param_ty, &slot);
                            self.note_moved(argument, zeroed);
                        }
                        self.moved_slots.insert(slot);
                    } else {
                        let value = self.expression(argument);
                        self.instruction(format!("store {} {value}, ptr {dst}", self.ty(param_ty)));
                        self.forget_temporary(&value);
                    }
                    self.own_until_call(&mut owned_args, &dst, param_ty);
                    owned_dsts.push(dst.clone());
                    args_out.push(ScratchArg::Formatted(format!("ptr {dst}")));
                }
            } else {
                let value = self.expression(argument);
                args_out.push(ScratchArg::Formatted(format!(
                    "{} {value}",
                    facts::param_llvm_type(param_ty, self.module)
                )));
            }
        }

        self.disarm_owned_call_args(&owned_args);
        if forwarded.is_empty() {
            self.drop_all();
        } else {
            self.drop_all_except(&forwarded);
        }

        let mut copy_avoid = fwd_ptrs;
        copy_avoid.extend(owned_dsts);
        let mut passed = Vec::with_capacity(args_out.len() + 1);
        for item in args_out {
            match item {
                ScratchArg::Formatted(formatted) => passed.push(formatted),
                ScratchArg::CopyStore(ty, value, static_slot) => {
                    let dst = if let Some(slot) = static_slot {
                        self.scratch_slot_addr(slot, group.slot_bytes)
                    } else {
                        self.pick_scratch_slot(&copy_avoid, group.slot_bytes)
                    };
                    self.instruction(format!("store {} {value}, ptr {dst}", self.ty(&ty)));
                    copy_avoid.push(dst.clone());
                    passed.push(format!("ptr {dst}"));
                }
            }
        }
        if group.total_bytes > 0 {
            passed.push("ptr %tz.scratch".to_owned());
        }
        let result = self.ty(&self.module.functions[id].signature.result);
        let call = self.value(format!(
            "musttail call fastcc {result} @tz.fn.{}({})",
            self.globals.function_name(id),
            passed.join(", ")
        ));
        self.instruction(format!("ret {result} {call}"));
    }

    fn has_guaranteed_tail_in(&self, expression: &TypedExpr) -> bool {
        if !self.globals.tail_calls
            || self.borrowed_worker
            || self.symbol.starts_with("@tz.specialized.")
        {
            return false;
        }
        let borrowed = self.borrowed_param_flags();
        self.tail_context().has_guaranteed_tail_in(
            self.function_id,
            self.self_tail.as_ref(),
            &borrowed,
            expression,
        )
    }

    /// Jumps to the next round of the loop for the self tail call `expression`. `before_drops`
    /// runs when the arguments have their values and this round still owns its locals.
    pub(in crate::llvm) fn emit_self_tail_jump(
        &mut self,
        expression: &TypedExpr,
        arguments: &[&TypedExpr],
        before_drops: impl FnOnce(&mut Self),
    ) {
        self.emit_self_tail_jump_with_exit(
            expression,
            arguments,
            Exit::Tail(last_use::key(self.current_span)),
            false,
            before_drops,
        );
    }

    fn emit_self_tail_jump_with_exit(
        &mut self,
        expression: &TypedExpr,
        arguments: &[&TypedExpr],
        exit: Exit,
        drop_temporaries: bool,
        before_drops: impl FnOnce(&mut Self),
    ) {
        enum Argument {
            Unset,
            Value(String),
            Arithmetic(String),
            PromotedDirect(String),
            PromotedValue(usize, Type, usize, String),
            /// The next round finds the value in the slot of the parameter (PR63).
            Left,
            /// A new value for the slot of the parameter.
            Home(String, Type, String),
        }
        let call_plan = self
            .self_tail
            .as_ref()
            .and_then(|plan| plan.call(expression))
            .cloned()
            .expect("self-tail jump must exist in self_tail plan");
        let n = arguments.len();
        let eval_order: Vec<usize> = if call_plan.is_pipe() && n > 1 {
            std::iter::once(n - 1).chain(0..n - 1).collect()
        } else {
            (0..n).collect()
        };
        let mut pending: Vec<Argument> = (0..n).map(|_| Argument::Unset).collect();
        let mut forwarded_slots = BTreeSet::new();
        let mut temp_borrowed = Vec::new();
        let mut skip_eval = Vec::with_capacity(n);
        for (index, parameter) in self.function.parameters.iter().enumerate() {
            let pass = call_plan.pass(index);
            let direct_carrier = matches!(
                pass,
                crate::self_tail::ParamPass::FunctionCarrier
                    | crate::self_tail::ParamPass::ExclusiveBorrow
            );
            let skip =
                direct_carrier || (self.borrows_parameter(parameter) && call_plan.forwards(index));
            if skip {
                if !self.borrowed_locals.contains(&parameter.id)
                    && let Some(slot) = self.locals.get(&parameter.id)
                {
                    forwarded_slots.insert(slot.clone());
                }
                if direct_carrier && self.borrowed_locals.insert(parameter.id) {
                    // Keep forwarded carrier parameters borrowed while sibling arguments evaluate
                    // so they are cloned rather than moved or consumed (PR65 / PR69 D1).
                    temp_borrowed.push(parameter.id);
                }
            }
            skip_eval.push(skip);
        }
        let two_level_skip_param = self.two_level_list.as_ref().map(|s| s.list_param);
        // A23: under the overflow report a helper of the program (`def plus a b = a + b`) stays a
        // call, so its arithmetic is reported by the helper's own body and policy; the compiler's
        // `Add.add` is the operator itself, as in `binary`.
        let reporting = self.globals.overflow.is_some();
        for (step, &index) in eval_order.iter().enumerate() {
            if two_level_skip_param == Some(index) {
                pending[index] = Argument::Left;
                continue;
            }
            let argument = arguments[index];
            let later_has_jump = eval_order[step + 1..]
                .iter()
                .any(|&later| Self::expr_contains_jump(arguments[later]));
            if skip_eval[index] {
                if self.homes.contains_key(&index) {
                    pending[index] = Argument::Left;
                } else if matches!(
                    facts::promoted_param(&self.function.signature.parameters[index], self.module),
                    Some(facts::PromotedParam::OwnedMove { .. })
                ) {
                    let pname = self.param_name(index);
                    forwarded_slots.insert(pname.clone());
                    pending[index] = Argument::PromotedDirect(pname);
                } else {
                    pending[index] = Argument::Value(self.param_name(index));
                }
                continue;
            }
            if call_plan.pass(index) == crate::self_tail::ParamPass::ListView {
                // PS02: the suffix is read here, while the list of this round is still in the
                // slot that the parameter may point to, and written to that slot after the drops.
                let list = argument
                    .ty
                    .dereferenced()
                    .expect("a list view is passed by reference");
                let pointer = self.expression(argument);
                let view = self.value(format!("load {}, ptr {pointer}", self.ty(&list)));
                pending[index] = Argument::PromotedValue(index, list, 16, view);
                continue;
            }
            if call_plan.pass(index) == crate::self_tail::ParamPass::ArrayView
                && let Some(whole) = self.array_bases.get(&index)
            {
                // PS03: the part stays where it lies, in the array that `whole` keeps.
                forwarded_slots.insert(whole.clone());
                pending[index] = Argument::Value(self.expression_mode(argument, false));
                continue;
            }
            // No jump may leave the value behind in a slot that no local has any more.
            let left = self.parameter_holding(argument) == Some(index) && !later_has_jump;
            if let Some(home) = self.homes.get(&index).cloned() {
                if left {
                    self.leave_in_slot(argument, &home);
                    pending[index] = Argument::Left;
                } else {
                    let value = self.expression(argument);
                    pending[index] = Argument::Home(home, argument.ty.clone(), value);
                }
                continue;
            }
            match facts::promoted_param(&self.function.signature.parameters[index], self.module) {
                Some(facts::PromotedParam::ReadOnlyByVal { align, .. }) => {
                    let param = &self.function.parameters[index];
                    if !param.mutable
                        && matches!(argument.kind, TypedExprKind::Local(id) if id == param.id)
                    {
                        pending[index] = Argument::PromotedDirect(self.param_name(index));
                    } else if matches!(argument.kind, TypedExprKind::Static(_)) {
                        let ptr = self.place(argument);
                        pending[index] = Argument::PromotedDirect(ptr);
                    } else {
                        let value = self.expression(argument);
                        pending[index] =
                            Argument::PromotedValue(index, argument.ty.clone(), align, value);
                    }
                    continue;
                }
                Some(facts::PromotedParam::OwnedMove { align, .. }) => {
                    let param = &self.function.parameters[index];
                    if !param.mutable
                        && matches!(argument.kind, TypedExprKind::Local(id) if id == param.id)
                        && !arguments.iter().enumerate().any(|(other, arg)| {
                            other != index && call_specialization::mentions_local(arg, param.id)
                        })
                        && !later_has_jump
                    {
                        // Forward unchanged `OwnedMove` slot directly across the back-edge with
                        // zero loads, stores, or drops (keeps hot loops like `dfa_fwd_loop` O(1)).
                        let pname = self.param_name(index);
                        forwarded_slots.insert(pname.clone());
                        pending[index] = Argument::PromotedDirect(pname);
                        continue;
                    }
                    if left {
                        let pname = self.param_name(index);
                        self.leave_in_slot(argument, &pname);
                        pending[index] = Argument::PromotedDirect(pname);
                        continue;
                    }
                    // Evaluate (moving out of `%p{index}` if consumed) BEFORE `drop_all()`, then
                    // store into `self_tail_slots[index]` AFTER `drop_all()` so iteration >= 2
                    // where `%p{index} == self_tail_slots[index]` never drops the new value.
                    let value = self.expression(argument);
                    pending[index] =
                        Argument::PromotedValue(index, argument.ty.clone(), align, value);
                    continue;
                }
                None => {}
            }
            if self.globals.wasm {
                pending[index] = Argument::Value(self.expression(argument));
                continue;
            }
            let operation = call_specialization::binary_operation(argument, self.module).filter(
                |(operator, _, _, helper)| {
                    argument.ty.is_integer()
                        && matches!(operator, BinaryOp::Add | BinaryOp::Subtract)
                        && !(reporting
                            && helper.is_some_and(|helper| {
                                self.module.functions[helper].module != "$intrinsic"
                            }))
                },
            );
            if let Some((operator, left, right, helper)) = operation {
                // Snapshot operands now; only the nontrapping wrapping operation moves to the latch.
                let lhs = self.expression(left);
                let rhs = self.expression(right);
                if let Some(helper) = helper {
                    self.cover_call(helper);
                }
                let opcode = if operator == BinaryOp::Add {
                    "add"
                } else {
                    "sub"
                };
                // The report's site is the argument, not the whole call (pitfall 2).
                let proven = self.ranges_proven(operator, left, right);
                let operation = if operator == BinaryOp::Add {
                    overflow::Operation::Add
                } else {
                    overflow::Operation::Subtract
                };
                let symbol = if operator == BinaryOp::Add { "+" } else { "-" };
                let anchor =
                    self.overflow_anchor(argument.span, left.span.end, right.span.start, symbol);
                if !proven {
                    self.overflow_check(operation, &argument.ty, argument.span, anchor, &lhs, &rhs);
                }
                let words = self.arithmetic_flags(operator, left, right, &lhs, &rhs);
                pending[index] = Argument::Arithmetic(format!(
                    "{opcode} {words}{} {lhs}, {rhs}",
                    self.ty(&argument.ty)
                ));
            } else {
                pending[index] = Argument::Value(self.expression(argument));
            }
        }
        for id in temp_borrowed {
            self.borrowed_locals.remove(&id);
        }
        // Compute arithmetic operands before drops, then drop all frame locals (including any
        // unconsumed old `OwnedMove` parameter slots), then write promoted values into their
        // entry-block self-tail slots for the back-edge phi.
        for &index in &eval_order {
            if let Argument::Arithmetic(instruction) = &mut pending[index] {
                let text = std::mem::take(instruction);
                pending[index] = Argument::Value(self.value(text));
            }
        }
        before_drops(self);
        if let Some(two_level) = self.two_level_list.as_ref().cloned() {
            // PS21 / FP-H03: drop only the inner-iteration scopes (keeping invariant entry-scope
            // parameters alive) and jump to the inner slice latch.
            let mut combined = self.moved_slots.clone();
            combined.extend(forwarded_slots.iter().cloned());
            for scope in self.scopes[two_level.inner_scope_base..]
                .to_vec()
                .iter()
                .rev()
            {
                for owned in scope.iter().rev() {
                    if !combined.contains(&owned.slot) {
                        self.drop_slot(owned, Some(exit));
                    }
                }
            }
            let carried_vals: Vec<String> = two_level
                .carried_indices
                .iter()
                .map(|&idx| match &pending[idx] {
                    Argument::Value(v) | Argument::PromotedDirect(v) => v.clone(),
                    _ => unreachable!("two-level carried parameter produces an SSA value"),
                })
                .collect();
            let block = self.block.clone();
            if let Some(state) = self.two_level_list.as_mut() {
                state.inner_back_edges.push((block, carried_vals));
            }
            self.jump(&two_level.inner_latch);
            return;
        }
        if drop_temporaries {
            self.drop_on_jump_except(0, 0, &forwarded_slots, Some(exit));
        } else {
            self.drop_all_except_with_exit(&forwarded_slots, Some(exit));
        }
        let values: Vec<String> = pending
            .into_iter()
            .map(|argument| match argument {
                Argument::Unset => unreachable!("every self-tail argument is evaluated"),
                Argument::Value(value) | Argument::PromotedDirect(value) => value,
                Argument::Arithmetic(_) => unreachable!("computed before the drops"),
                // The slot of the parameter holds the value of the next round, not a `phi`.
                Argument::Left => String::new(),
                Argument::Home(slot, ty, value) => {
                    self.homes_written = true;
                    self.instruction(format!("store {} {value}, ptr {slot}", self.ty(&ty)));
                    String::new()
                }
                Argument::PromotedValue(index, ty, align, value) => {
                    let slot = match self.self_tail_slots.get(&index) {
                        Some(existing) => existing.clone(),
                        None => {
                            let created = self.slot_aligned(&ty, align);
                            self.self_tail_slots.insert(index, created.clone());
                            created
                        }
                    };
                    self.instruction(format!("store {} {value}, ptr {slot}", self.ty(&ty)));
                    slot
                }
            })
            .collect();
        for (index, whole) in self.array_bases.clone() {
            if call_plan.pass(index) != crate::self_tail::ParamPass::ArrayView {
                // PS03: the drops freed the array of this round; the frame owns the next one.
                let ty = self.ty(&self.function.parameters[index].ty);
                self.instruction(format!("store {ty} {}, ptr {whole}", values[index]));
            }
        }
        self.back_edges.push((self.block.clone(), values));
        self.jump("loop");
    }

    pub(in crate::llvm) fn tail(&mut self, expression: &TypedExpr) {
        let previous = std::mem::replace(&mut self.current_span, expression.span);
        self.emit_inlined_debug_args(expression.span);
        let base = self.temporaries.len();
        self.emit_tail(expression);
        // What follows is another branch, where an early `return` drops only what that branch made.
        self.temporaries.truncate(base);
        self.current_span = previous;
    }

    pub(in crate::llvm) fn emit_tail(&mut self, expression: &TypedExpr) {
        match &expression.kind {
            TypedExprKind::Match(m) => {
                self.match_expression(
                    &m.local,
                    &m.value,
                    &m.arms,
                    m.from_let,
                    &expression.ty,
                    Arms::Return,
                );
            }
            TypedExprKind::Block { bindings, result } => {
                self.scopes.push(Vec::new());
                self.ends_body = true;
                let created_virtual = self.bind_with_next(bindings, Some(result));
                self.tail(result);
                for id in created_virtual {
                    self.virtual_concats.remove(&id);
                }
                self.scopes.pop();
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } if !(self.globals.coverage.is_none()
                && self.self_tail.is_none()
                && self.scopes.iter().all(|scope| scope.is_empty())
                && !self.has_guaranteed_tail_in(expression)
                && self.is_int_minmax_or_select_candidate(
                    expression,
                    condition,
                    then_branch,
                    else_branch,
                )) =>
            {
                let test = self.with_temp_scope(|this| this.expression(condition));
                let yes = self.label();
                let no = self.label();
                self.branch(&test, &yes, &no);
                self.begin(&yes);
                self.cover(crate::coverage::RegionKind::Then, then_branch.span);
                let facts = self.ranges.enter_condition(self.module, condition);
                self.scopes.push(Vec::new());
                self.tail(then_branch);
                self.scopes.pop();
                self.ranges.leave_condition(facts);
                self.begin(&no);
                self.cover(crate::coverage::RegionKind::Else, else_branch.span);
                let facts = self.ranges.enter_else_condition(self.module, condition);
                self.scopes.push(Vec::new());
                self.tail(else_branch);
                self.scopes.pop();
                self.ranges.leave_condition(facts);
            }
            TypedExprKind::Binary(op @ (BinaryOp::And | BinaryOp::Or), left, right)
                if self.has_self_tail_in(right) || self.has_guaranteed_tail_in(right) =>
            {
                let test = self.with_temp_scope(|this| this.expression(left));
                let shortcut = self.label();
                let evaluate_right = self.label();
                let result = if *op == BinaryOp::And {
                    self.branch(&test, &evaluate_right, &shortcut);
                    "0"
                } else {
                    self.branch(&test, &shortcut, &evaluate_right);
                    "1"
                };
                self.begin(&shortcut);
                self.drop_all();
                self.instruction(format!("ret i1 {result}"));
                self.begin(&evaluate_right);
                self.cover(crate::coverage::RegionKind::ShortCircuit, right.span);
                let facts = if *op == BinaryOp::And {
                    self.ranges.enter_condition(self.module, left)
                } else {
                    self.ranges.enter_else_condition(self.module, left)
                };
                self.scopes.push(Vec::new());
                self.tail(right);
                self.scopes.pop();
                self.ranges.leave_condition(facts);
            }
            _ if self.is_self_expr(expression)
                && let Some((arguments, _)) =
                    crate::self_tail::self_call_args(expression, self.function_id)
                && arguments.len() == self.function.parameters.len() =>
            {
                self.emit_self_tail_jump(expression, &arguments, |_| {});
            }
            _ if self.wrapped_jump(expression).is_some() => {
                let wrapped = self.wrapped_jump(expression).unwrap();
                self.emit_wrapped_jump(expression, &wrapped);
            }
            TypedExprKind::Call(callee, arguments)
                if self.guaranteed_tail(callee, arguments).is_some() =>
            {
                let id = self.guaranteed_tail(callee, arguments).unwrap();
                self.guaranteed_call(id, arguments);
            }
            TypedExprKind::Binary(BinaryOp::Pipe, argument, callee)
                if self
                    .guaranteed_tail(callee, std::slice::from_ref(argument.as_ref()))
                    .is_some() =>
            {
                let id = self
                    .guaranteed_tail(callee, std::slice::from_ref(argument.as_ref()))
                    .unwrap();
                self.guaranteed_call(id, std::slice::from_ref(argument.as_ref()));
            }
            _ if self.join_sink => {
                self.emit_join_append_expr(expression, "%tz.join.sink");
                let moved = self.moved_slots.clone();
                self.drop_all_except(&moved);
                self.instruction("ret void");
            }
            _ if self.convention.is_some() => {
                let convention = self.convention.clone().unwrap();
                self.tail_by_convention(&convention, expression);
            }
            _ if self.uses_sret() => {
                if self.can_direct_sret_expr(expression, &self.function.signature.result) {
                    self.emit_expr_into_sret_tail(expression, "%tz.sret", true);
                } else if let Some(slot) = self.movable_local_slot(expression) {
                    self.copy_slot_bytes(&expression.ty, "%tz.sret", &slot);
                    if expression.ty.needs_drop(&self.module.types()) {
                        self.note_moved(expression, self.lines.len());
                    }
                    self.moved_slots.insert(slot);
                } else {
                    let value = self.expression(expression);
                    self.instruction(format!(
                        "store {} {value}, ptr %tz.sret",
                        self.ty(&expression.ty)
                    ));
                }
                let moved = self.moved_slots.clone();
                self.drop_all_except(&moved);
                self.instruction("ret void");
            }
            _ => {
                let value = self.expression(expression);
                self.drop_all();
                if let Some(state) = self.two_level_list.as_ref().cloned()
                    && state.owned
                {
                    self.list_drop_remaining(&state);
                }
                let value = self.finish_wrap(value);
                self.instruction(format!("ret {} {value}", self.ty(&expression.ty)));
                self.note_union_return(expression);
            }
        }
    }

    /// The plan in which the wrapped self calls of this function jump too (PS02, PS25, GE25),
    /// delegating to the single shared adoption predicate [`crate::self_tail::adopt_wrapped_plan`].
    fn wrap_plan(&self) -> Option<crate::self_tail::Plan> {
        crate::self_tail::adopt_wrapped_plan(
            self.function_id,
            self.function,
            self.module,
            &self.mutated_locals,
            crate::self_tail::WrapAdoption {
                has_guaranteed_tail: self.has_guaranteed_tail_in(&self.function.body),
                consuming_calls: self.globals.consuming_calls,
                overflow_counted: self.overflow_counted,
                wasm_limited_heap: self.globals.wasm_limited_heap,
                no_alloc_functions: &self.globals.no_alloc_functions,
                allow_generic: false,
                node_budget: None,
            },
        )
    }

    /// Makes the slots of the wrapped self calls and gives them the state before the first round.
    fn open_wrap(&mut self) {
        let Some(wrap) = self.self_tail.as_ref().and_then(|plan| plan.wrap()) else {
            return;
        };
        if !self.may_self_tail_call() {
            return;
        }
        let result = self.function.signature.result.clone();
        let ty = self.ty(&result);
        self.wrap = Some(match wrap {
            crate::self_tail::Wrap::Accumulate(operator) => {
                // The value that the operator leaves every other operand as it is.
                let (opcode, neutral) = match operator {
                    BinaryOp::Add => ("add", "0"),
                    BinaryOp::Multiply => ("mul", "1"),
                    BinaryOp::BitAnd => ("and", "-1"),
                    BinaryOp::BitOr => ("or", "0"),
                    BinaryOp::BitXor => ("xor", "0"),
                    _ => unreachable!("an accumulating operator"),
                };
                let slot = self.slot(&result);
                self.entry_lines
                    .push(format!("store {ty} {neutral}, ptr {slot}"));
                WrapSlots::Accumulate { opcode, slot }
            }
            crate::self_tail::Wrap::IntMin | crate::self_tail::Wrap::IntMax => {
                let Type::Integer(bits, signed) = result else {
                    unreachable!("`Int.min` / `Int.max` return an integer")
                };
                let is_min = wrap == crate::self_tail::Wrap::IntMin;
                let order = if signed { "s" } else { "u" };
                let operation = if is_min { "min" } else { "max" };
                let intrinsic = format!("@llvm.{order}{operation}.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {intrinsic}({ty}, {ty})"));
                let neutral = match (is_min, signed) {
                    (true, true) => format!("{}", (1u128 << (bits - 1)) - 1),
                    (true, false) => "-1".to_owned(),
                    (false, true) => format!("-{}", 1u128 << (bits - 1)),
                    (false, false) => "0".to_owned(),
                };
                let slot = self.slot(&result);
                self.entry_lines
                    .push(format!("store {ty} {neutral}, ptr {slot}"));
                WrapSlots::MinMax { intrinsic, slot }
            }
            crate::self_tail::Wrap::Defer {
                kind,
                op,
                call_on_right,
                site,
            } => {
                let elem_bytes = match result {
                    Type::Integer(bits, _) | Type::Binary(bits) => u64::from(bits) / 8,
                    _ => unreachable!("deferred wrap operates on integer or binary float"),
                };
                let inline = self.fresh();
                self.allocas.push(format!(
                    "{inline} = alloca [{DEFER_INLINE_CAP} x {ty}], align 16"
                ));
                let buf = self.slot(&Type::Reference(Box::new(result), true));
                let len = self.slot(&Type::Integer(64, true));
                let cap = self.slot(&Type::Integer(64, true));
                self.entry_lines
                    .push(format!("store ptr {inline}, ptr {buf}"));
                self.entry_lines.push(format!("store i64 0, ptr {len}"));
                self.entry_lines
                    .push(format!("store i64 {DEFER_INLINE_CAP}, ptr {cap}"));
                WrapSlots::Defer {
                    kind,
                    op,
                    call_on_right,
                    site,
                    inline,
                    buf,
                    len,
                    cap,
                    elem_bytes,
                }
            }
            crate::self_tail::Wrap::Cons => {
                let Type::List(element) = result else {
                    unreachable!("`List.cons` makes a list")
                };
                let slot = self.slot(&Type::Vec(element));
                self.entry_lines
                    .push(format!("store %tz.vec zeroinitializer, ptr {slot}"));
                WrapSlots::Cons(slot)
            }
            crate::self_tail::Wrap::Construct => {
                let root = self.slot(&result);
                let open = self.slot(&Type::Reference(Box::new(result), true));
                self.entry_lines
                    .push(format!("store ptr {root}, ptr {open}"));
                WrapSlots::Construct { root, open }
            }
        });
    }

    /// The parts of `expression`, a tail position, if it applies the operation of the plan to a
    /// self call that this worker emits as a jump (PS02).
    fn wrapped_jump<'e>(&self, expression: &'e TypedExpr) -> Option<crate::self_tail::Wrapped<'e>> {
        let wrapped = self.self_tail.as_ref()?.wrapped(expression)?;
        self.is_self_expr(wrapped.call).then_some(wrapped)
    }

    /// A round of the loop that ends in the wrapped self call of `expression`: the operands and
    /// the arguments get their values in the order of the expression, the round sets the operands
    /// aside (`wrap_round`), and the call jumps.
    fn emit_wrapped_jump(
        &mut self,
        expression: &TypedExpr,
        wrapped: &crate::self_tail::Wrapped<'_>,
    ) {
        let TypedExprKind::Call(_, arguments) = &wrapped.call.kind else {
            unreachable!("a wrapped self call is a full call")
        };
        let arg_refs: Vec<&TypedExpr> = arguments.iter().collect();
        let mut operands: Vec<String> = wrapped
            .before
            .iter()
            .map(|operand| self.expression(operand))
            .collect();
        self.emit_self_tail_jump(wrapped.call, &arg_refs, |emitter| {
            operands.extend(
                wrapped
                    .after
                    .iter()
                    .map(|operand| emitter.expression(operand)),
            );
            emitter.wrap_round(expression, wrapped, &operands);
        });
    }

    /// Sets `operands`, the values of the operands of `expression` other than its wrapped self
    /// call, aside for the exit of the loop.
    fn wrap_round(
        &mut self,
        expression: &TypedExpr,
        wrapped: &crate::self_tail::Wrapped<'_>,
        operands: &[String],
    ) {
        let ty = self.ty(&expression.ty);
        match self.wrap.clone().expect("a wrapped jump has its slots") {
            WrapSlots::Accumulate { opcode, slot } => {
                let folded = self.value(format!("load {ty}, ptr {slot}"));
                let folded = self.value(format!("{opcode} {ty} {folded}, {}", operands[0]));
                self.instruction(format!("store {ty} {folded}, ptr {slot}"));
            }
            WrapSlots::MinMax { intrinsic, slot } => {
                let folded = self.value(format!("load {ty}, ptr {slot}"));
                let folded = self.value(format!(
                    "call {ty} {intrinsic}({ty} {folded}, {ty} {})",
                    operands[0]
                ));
                self.instruction(format!("store {ty} {folded}, ptr {slot}"));
            }
            WrapSlots::Defer {
                inline,
                buf,
                len,
                cap,
                elem_bytes,
                ..
            } => {
                let cur_len = self.value(format!("load i64, ptr {len}"));
                let cur_cap = self.value(format!("load i64, ptr {cap}"));
                let cur_buf = self.value(format!("load ptr, ptr {buf}"));
                let before_grow = self.block.clone();
                let full = self.value(format!("icmp eq i64 {cur_len}, {cur_cap}"));
                let grow = self.label();
                let store_blk = self.label();
                self.branch(&full, &grow, &store_blk);
                self.begin(&grow);
                let max_cap = (i64::MAX as u64 / 2) / elem_bytes;
                let ok = self.value(format!("icmp ule i64 {cur_cap}, {max_cap}"));
                self.guard(&ok, TrapKind::AllocationSize);
                let new_cap = self.value(format!("shl i64 {cur_cap}, 1"));
                let old_bytes = self.value(format!("mul i64 {cur_cap}, {elem_bytes}"));
                let new_bytes = self.value(format!("mul i64 {new_cap}, {elem_bytes}"));
                let is_inline = self.value(format!("icmp eq ptr {cur_buf}, {inline}"));
                let spill = self.label();
                let realloc_blk = self.label();
                let grown = self.label();
                self.branch(&is_inline, &spill, &realloc_blk);
                self.begin(&spill);
                self.intrinsics.insert(
                    "declare void @llvm.memcpy.p0.p0.i64(ptr noalias writeonly, ptr noalias readonly, i64, i1 immarg)".into(),
                );
                let fresh = self.value(format!("call nonnull ptr @tz.alloc(i64 {new_bytes})"));
                self.instruction(format!(
                    "call void @llvm.memcpy.p0.p0.i64(ptr {fresh}, ptr {inline}, i64 {old_bytes}, i1 false)"
                ));
                let spill_end = self.block.clone();
                self.jump(&grown);
                self.begin(&realloc_blk);
                let moved = self.value(format!(
                    "call ptr @tz.realloc(ptr {cur_buf}, i64 {old_bytes}, i64 {new_bytes})"
                ));
                let realloc_end = self.block.clone();
                self.jump(&grown);
                self.begin(&grown);
                let next_buf = self.value(format!(
                    "phi ptr [ {fresh}, %{spill_end} ], [ {moved}, %{realloc_end} ]"
                ));
                self.instruction(format!("store ptr {next_buf}, ptr {buf}"));
                self.instruction(format!("store i64 {new_cap}, ptr {cap}"));
                let grown_end = self.block.clone();
                self.jump(&store_blk);
                self.begin(&store_blk);
                let active_buf = self.value(format!(
                    "phi ptr [ {cur_buf}, %{before_grow} ], [ {next_buf}, %{grown_end} ]"
                ));
                let dst = self.value(format!(
                    "getelementptr inbounds {ty}, ptr {active_buf}, i64 {cur_len}"
                ));
                self.instruction(format!("store {ty} {}, ptr {dst}", operands[0]));
                let next_len = self.value(format!("add i64 {cur_len}, 1"));
                self.instruction(format!("store i64 {next_len}, ptr {len}"));
            }
            WrapSlots::Cons(slot) => {
                let Type::List(element) = &expression.ty else {
                    unreachable!("`List.cons` makes a list")
                };
                let pending = self.value(format!("load %tz.vec, ptr {slot}"));
                let length = self.value(format!("extractvalue %tz.vec {pending}, 1"));
                let longer = self.value(format!("add i64 {length}, 1"));
                let pending = self.grow_vector(element, &pending, &longer);
                let data = self.value(format!("extractvalue %tz.vec {pending}, 0"));
                let pointer = self.element_pointer(element, &data, &length);
                self.instruction(format!(
                    "store {} {}, ptr {pointer}",
                    self.ty(element),
                    operands[0]
                ));
                let pending = self.value(format!("insertvalue %tz.vec {pending}, i64 {longer}, 1"));
                self.instruction(format!("store %tz.vec {pending}, ptr {slot}"));
            }
            WrapSlots::Construct { open, .. } => {
                let TypedExprKind::Construct {
                    case_id,
                    payload: Some(payload),
                    ..
                } = &expression.kind
                else {
                    unreachable!("a wrapping constructor has a payload")
                };
                let payload_ty = self.ty(&payload.ty);
                // The field of the call is null until the next round or the exit writes it.
                let (value, field) = match &payload.kind {
                    TypedExprKind::Tuple(fields) if !std::ptr::eq(&**payload, wrapped.call) => {
                        let hole = wrapped.before.len();
                        let mut tuple = "zeroinitializer".to_owned();
                        let filled = (0..fields.len()).filter(|index| *index != hole);
                        for (index, operand) in filled.zip(operands) {
                            tuple = self.value(format!(
                                "insertvalue {payload_ty} {tuple}, {} {operand}, {index}",
                                self.ty(&fields[index].ty)
                            ));
                        }
                        (tuple, Some(hole))
                    }
                    _ => ("null".to_owned(), None),
                };
                let node = self.construct_value(
                    &expression.ty,
                    *case_id,
                    Some((value, payload_ty.clone())),
                );
                let target = self.value(format!("load ptr, ptr {open}"));
                self.instruction(format!("store ptr {node}, ptr {target}"));
                let mut next = self.recursive_payload(&expression.ty, &node);
                if let Some(field) = field {
                    next = self.value(format!(
                        "getelementptr inbounds {payload_ty}, ptr {next}, i32 0, i32 {field}"
                    ));
                }
                self.instruction(format!("store ptr {next}, ptr {open}"));
            }
        }
    }

    /// What the function returns for `value`, the value of a tail position that does not jump:
    /// the operation of the wrapped self calls (PS02) applied for every round that jumped.
    pub(in crate::llvm) fn finish_wrap(&mut self, value: String) -> String {
        let result = self.function.signature.result.clone();
        let ty = self.ty(&result);
        match self.wrap.clone() {
            None => value,
            Some(WrapSlots::Accumulate { opcode, slot }) => {
                let folded = self.value(format!("load {ty}, ptr {slot}"));
                self.value(format!("{opcode} {ty} {folded}, {value}"))
            }
            Some(WrapSlots::MinMax { intrinsic, slot }) => {
                let folded = self.value(format!("load {ty}, ptr {slot}"));
                self.value(format!(
                    "call {ty} {intrinsic}({ty} {folded}, {ty} {value})"
                ))
            }
            Some(WrapSlots::Defer {
                kind,
                op,
                call_on_right,
                site,
                inline,
                buf,
                len,
                ..
            }) => {
                let acc_slot = self.slot(&result);
                self.instruction(format!("store {ty} {value}, ptr {acc_slot}"));
                let cur_buf = self.value(format!("load ptr, ptr {buf}"));
                let check_blk = self.label();
                let body_blk = self.label();
                let cleanup_blk = self.label();
                let free_blk = self.label();
                let done_blk = self.label();
                self.jump(&check_blk);
                self.begin(&check_blk);
                let rem = self.value(format!("load i64, ptr {len}"));
                let more = self.value(format!("icmp ne i64 {rem}, 0"));
                self.branch(&more, &body_blk, &cleanup_blk);
                self.begin(&body_blk);
                let prev = self.value(format!("sub i64 {rem}, 1"));
                self.instruction(format!("store i64 {prev}, ptr {len}"));
                let elem_ptr = self.value(format!(
                    "getelementptr inbounds {ty}, ptr {cur_buf}, i64 {prev}"
                ));
                let recorded = self.value(format!("load {ty}, ptr {elem_ptr}"));
                let acc = self.value(format!("load {ty}, ptr {acc_slot}"));
                let (lhs, rhs) = if call_on_right {
                    (recorded, acc)
                } else {
                    (acc, recorded)
                };
                let next_acc = match kind {
                    crate::self_tail::DeferKind::Float => {
                        if matches!(result, Type::Binary(16)) {
                            if self.globals.f16.arithmetic() {
                                self.half_binary(op, &lhs, &rhs)
                            } else {
                                let a = self.spill(&result, &lhs);
                                let b = self.spill(&result, &rhs);
                                let nk = numeric_kind(&result);
                                let op_code = match op {
                                    BinaryOp::Add => 0,
                                    BinaryOp::Subtract => 1,
                                    BinaryOp::Multiply => 2,
                                    BinaryOp::Divide => 3,
                                    _ => unreachable!("deferred float op"),
                                };
                                let out = self.slot(&result);
                                self.instruction(format!(
                                    "call void @tsuzuri_soft_op(ptr {out}, ptr {a}, ptr {b}, i32 {nk}, i32 {op_code})"
                                ));
                                self.value(format!("load {ty}, ptr {out}"))
                            }
                        } else {
                            let insn = match op {
                                BinaryOp::Add => "fadd",
                                BinaryOp::Subtract => "fsub",
                                BinaryOp::Multiply => "fmul",
                                BinaryOp::Divide => "fdiv",
                                _ => unreachable!("deferred float op"),
                            };
                            self.value(format!("{insn} {ty} {lhs}, {rhs}"))
                        }
                    }
                    crate::self_tail::DeferKind::Checked => {
                        let Type::Integer(bits, signed) = result else {
                            unreachable!("checked defer operates on integers")
                        };
                        let prev_span = self.current_span;
                        if let Some((site_span, _, _)) = site {
                            self.current_span = site_span;
                        }
                        let op_name = match op {
                            BinaryOp::Add => "add",
                            BinaryOp::Subtract => "sub",
                            BinaryOp::Multiply => "mul",
                            _ => unreachable!("checked defer op"),
                        };
                        let (res, ovf) =
                            self.checked_integer_arithmetic(bits, signed, op_name, &lhs, &rhs);
                        let fail_blk = self.label();
                        let free_fail_blk = self.label();
                        let raise_blk = self.label();
                        let ok_blk = self.label();
                        self.branch(&ovf, &fail_blk, &ok_blk);
                        self.begin(&fail_blk);
                        let is_heap = self.value(format!("icmp ne ptr {cur_buf}, {inline}"));
                        self.branch(&is_heap, &free_fail_blk, &raise_blk);
                        self.begin(&free_fail_blk);
                        self.instruction(format!("call void @tz.free(ptr {cur_buf})"));
                        self.jump(&raise_blk);
                        self.begin(&raise_blk);
                        self.raise("0");
                        self.jump(&ok_blk);
                        self.begin(&ok_blk);
                        self.current_span = prev_span;
                        res
                    }
                    crate::self_tail::DeferKind::Reported => {
                        let (site_span, left_end, right_start) =
                            site.expect("reported defer has site");
                        let (ovf_op, sym, insn) = match op {
                            BinaryOp::Add => (overflow::Operation::Add, "+", "add"),
                            BinaryOp::Multiply => (overflow::Operation::Multiply, "*", "mul"),
                            _ => unreachable!("reported defer op"),
                        };
                        let anchor = self.overflow_anchor(site_span, left_end, right_start, sym);
                        self.overflow_check(ovf_op, &result, site_span, anchor, &lhs, &rhs);
                        self.value(format!("{insn} {ty} {lhs}, {rhs}"))
                    }
                };
                self.instruction(format!("store {ty} {next_acc}, ptr {acc_slot}"));
                self.jump(&check_blk);
                self.begin(&cleanup_blk);
                let is_heap = self.value(format!("icmp ne ptr {cur_buf}, {inline}"));
                self.branch(&is_heap, &free_blk, &done_blk);
                self.begin(&free_blk);
                self.instruction(format!("call void @tz.free(ptr {cur_buf})"));
                self.jump(&done_blk);
                self.begin(&done_blk);
                self.value(format!("load {ty}, ptr {acc_slot}"))
            }
            Some(WrapSlots::Cons(slot)) => {
                let pending = self.value(format!("load %tz.vec, ptr {slot}"));
                let data = self.value(format!("extractvalue %tz.vec {pending}, 0"));
                let count = self.value(format!("extractvalue %tz.vec {pending}, 1"));
                let list = self.list_prepend_block(&result, &value, &data, &count);
                self.instruction(format!("call void @tz.free(ptr {data})"));
                list
            }
            Some(WrapSlots::Construct { root, open }) => {
                let target = self.value(format!("load ptr, ptr {open}"));
                self.instruction(format!("store ptr {value}, ptr {target}"));
                self.value(format!("load ptr, ptr {root}"))
            }
        }
    }

    pub(in crate::llvm) fn movable_local_slot(&self, expression: &TypedExpr) -> Option<String> {
        let TypedExprKind::Local(id) = expression.kind else {
            return None;
        };
        if self.borrowed_locals.contains(&id)
            || self.readonly_byval_locals.contains(&id)
            || self.borrowed_field_paths.contains_key(&id)
            || self.clones_on_take(expression)
        {
            return None;
        }
        let slot = self.locals.get(&id)?;
        if self.unowned_slots.contains(slot) || self.frame_slots.contains_key(slot) {
            return None;
        }
        Some(slot.clone())
    }

    pub(in crate::llvm) fn expr_contains_jump(expression: &TypedExpr) -> bool {
        if matches!(
            expression.kind,
            TypedExprKind::Return(_)
                | TypedExprKind::Break
                | TypedExprKind::Continue
                | TypedExprKind::Try(_)
        ) {
            return true;
        }
        expression
            .children()
            .into_iter()
            .any(Self::expr_contains_jump)
    }

    /// Whether a call can write its result where its caller wants it: into the storage for an `sret`,
    /// or into the arguments that come back (PR64).
    pub(in crate::llvm) fn can_direct_sret_call(
        &self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
    ) -> bool {
        let result = &self.module.functions[sat.function].signature.result;
        (facts::uses_sret_return(result, self.module).is_some()
            || self
                .globals
                .convention(self.module, sat.function, 0)
                .is_some())
            && self.calls_directly(sat)
    }

    /// Whether the code of the call `sat` is a call of its function.
    pub(in crate::llvm) fn calls_directly(
        &self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
    ) -> bool {
        let id = sat.function;
        let function = &self.module.functions[id];
        if !call_specialization::can_emit_saturated_direct_call(self.module, id) {
            return false;
        }
        if call_specialization::is_identity(function)
            || call_specialization::is_domain_run_wrapper(function)
            || call_specialization::intrinsic_operation(function).is_some()
            || call_specialization::wrapping_builtin(function).is_some()
            || call_specialization::builtin_wrapper(function).is_some_and(|instance| {
                call_specialization::is_inline_higher_order_builtin(instance.builtin)
            })
        {
            return false;
        }
        true
    }

    fn can_direct_sret_expr(&self, expression: &TypedExpr, expected_ty: &Type) -> bool {
        if self.ty(&expression.ty) != self.ty(expected_ty) {
            return false;
        }
        if let Some(sat) = call_specialization::as_saturated_direct_call(expression, self.module)
            && self.can_direct_sret_call(&sat)
        {
            return true;
        }
        if !self.try_targets.is_empty() {
            return false;
        }
        match &expression.kind {
            TypedExprKind::Record(fields) => {
                self.packed_layout(&expression.ty).is_none()
                    && !fields
                        .iter()
                        .any(|(_, field)| Self::expr_contains_jump(field))
            }
            TypedExprKind::Tuple(elements) => !elements.iter().any(Self::expr_contains_jump),
            TypedExprKind::RecordUpdate { base, fields } => {
                self.packed_layout(&expression.ty).is_none()
                    && self.movable_local_slot(base).is_some()
                    && !fields
                        .iter()
                        .any(|(_, field)| Self::expr_contains_jump(field))
            }
            TypedExprKind::Construct {
                payload: Some(payload),
                ..
            } => {
                self.keeps_slots()
                    && self.stored_payload(expression).is_some()
                    && !Self::expr_contains_jump(payload)
            }
            _ => false,
        }
    }

    pub(in crate::llvm) fn emit_expr_into_sret(&mut self, expression: &TypedExpr, dest: &str) {
        self.emit_expr_into_sret_tail(expression, dest, false);
    }

    fn emit_expr_into_sret_tail(&mut self, expression: &TypedExpr, dest: &str, in_tail: bool) {
        self.emit_inlined_debug_args(expression.span);
        if let Some(sat) = call_specialization::as_saturated_direct_call(expression, self.module)
            && self.can_direct_sret_call(&sat)
        {
            let _ = self.emit_saturated_direct_call_into(&sat, Some(dest));
            return;
        }
        if self.keeps_slots() {
            let mut storage = forward::Storage::Whole(forward::Slot::new(dest.to_owned()));
            self.store(expression, &mut storage, false);
            return;
        }
        match &expression.kind {
            TypedExprKind::Record(fields) => {
                let rec_ty = self.ty(&expression.ty);
                let rec_align = layout::natural_llvm_align(&expression.ty, self.module);
                let last_pos = fields.len().saturating_sub(1);
                for (pos, (index, field)) in fields.iter().enumerate() {
                    let is_last = in_tail && pos == last_pos;
                    let indices = self.record_gep_indices(&expression.ty, *index);
                    let ptr = self.value(format!(
                        "getelementptr inbounds {rec_ty}, ptr {dest}, {indices}"
                    ));
                    let field_align = layout::gcd_pow2(
                        rec_align,
                        layout::field_byte_offset(&expression.ty, *index, self.module),
                    );
                    if let Some((_, sret_align)) = facts::uses_sret_return(&field.ty, self.module)
                        && field_align >= sret_align
                        && self.can_direct_sret_expr(field, &field.ty)
                    {
                        self.emit_expr_into_sret_tail(field, &ptr, is_last);
                    } else if let Some((_, sret_align)) =
                        facts::uses_sret_return(&field.ty, self.module)
                        && field_align >= sret_align
                        && let Some(src_slot) = self.movable_local_slot(field)
                    {
                        self.copy_slot_bytes(&field.ty, &ptr, &src_slot);
                        if field.ty.needs_drop(&self.module.types()) {
                            let zeroed = self.lines.len();
                            if !is_last {
                                self.zero_slot_fields(&field.ty, &src_slot);
                            }
                            self.note_moved(field, zeroed);
                            if self.try_targets.is_empty() {
                                self.moved_slots.insert(src_slot);
                            }
                        }
                    } else {
                        let val = self.expression(field);
                        if field_align < layout::natural_llvm_align(&field.ty, self.module) {
                            self.instruction(format!(
                                "store {} {val}, ptr {ptr}, align {field_align}",
                                self.ty(&field.ty)
                            ));
                        } else {
                            self.instruction(format!(
                                "store {} {val}, ptr {ptr}",
                                self.ty(&field.ty)
                            ));
                        }
                        self.forget_temporary(&val);
                    }
                }
                if expression.ty.has_user_drop(&self.module.types())
                    && let Type::Record(id, args) = &expression.ty
                {
                    let flag_slot = self.module.types().record_fields(*id, args).len();
                    let ptr = self.value(format!(
                        "getelementptr inbounds {rec_ty}, ptr {dest}, i32 0, i32 {flag_slot}"
                    ));
                    self.instruction(format!("store i8 1, ptr {ptr}"));
                }
            }
            TypedExprKind::Tuple(elements) => {
                let tup_ty = self.ty(&expression.ty);
                let last_pos = elements.len().saturating_sub(1);
                for (index, elem) in elements.iter().enumerate() {
                    let is_last = in_tail && index == last_pos;
                    let ptr = self.value(format!(
                        "getelementptr inbounds {tup_ty}, ptr {dest}, i32 0, i32 {index}"
                    ));
                    if facts::uses_sret_return(&elem.ty, self.module).is_some()
                        && self.can_direct_sret_expr(elem, &elem.ty)
                    {
                        self.emit_expr_into_sret_tail(elem, &ptr, is_last);
                    } else if facts::uses_sret_return(&elem.ty, self.module).is_some()
                        && let Some(src_slot) = self.movable_local_slot(elem)
                    {
                        self.copy_slot_bytes(&elem.ty, &ptr, &src_slot);
                        if elem.ty.needs_drop(&self.module.types()) {
                            let zeroed = self.lines.len();
                            if !is_last {
                                self.zero_slot_fields(&elem.ty, &src_slot);
                            }
                            self.note_moved(elem, zeroed);
                            if self.try_targets.is_empty() {
                                self.moved_slots.insert(src_slot);
                            }
                        }
                    } else {
                        let val = self.expression(elem);
                        self.instruction(format!("store {} {val}, ptr {ptr}", self.ty(&elem.ty)));
                        self.forget_temporary(&val);
                    }
                }
            }
            TypedExprKind::RecordUpdate { base, fields } => {
                let base_slot = self
                    .movable_local_slot(base)
                    .expect("can_direct_sret_expr verified movable local slot");
                self.update_record_slot_in_place(expression, base, &base_slot, fields);
                self.copy_slot_bytes(&expression.ty, dest, &base_slot);
                if expression.ty.needs_drop(&self.module.types()) {
                    let zeroed = self.lines.len();
                    if !in_tail {
                        self.zero_slot_fields(&expression.ty, &base_slot);
                    }
                    self.note_moved(base, zeroed);
                    if self.try_targets.is_empty() {
                        self.moved_slots.insert(base_slot);
                    }
                }
            }
            _ => unreachable!("can_direct_sret_expr verified shape"),
        }
    }

    pub(in crate::llvm) fn expression(&mut self, expression: &TypedExpr) -> String {
        self.expression_mode(expression, true)
    }

    /// Reads a place. A taken value is cloned (Copy) or moved; a moved value leaves this frame's
    /// storage unless `relocate` is false and the caller destroys it immediately.
    pub(in crate::llvm) fn read_place(
        &mut self,
        expression: &TypedExpr,
        take: bool,
        relocate: bool,
    ) -> String {
        if let Some(value) = self.ssa_place_value(expression) {
            return value;
        }
        let slot = self.place(expression);
        let value = if let Some(align) = self.place_packed_align(expression) {
            self.value(format!(
                "load {}, ptr {slot}, align {align}",
                self.ty(&expression.ty)
            ))
        } else {
            self.value(format!("load {}, ptr {slot}", self.ty(&expression.ty)))
        };
        if take && expression.ty.needs_drop(&self.module.types()) {
            if self.clones_on_take(expression) {
                // The environment that a call copies to keep its function is no implicit copy (A31).
                #[cfg(debug_assertions)]
                if !self.is_lent_closure(expression) {
                    self.note_copy(expression);
                }
                return self.clone_value(&expression.ty, &value);
            }
            let zeroed = self.lines.len();
            self.store_preserving_padding(&expression.ty, "zeroinitializer", &slot);
            self.note_moved(expression, zeroed);
            if self.try_targets.is_empty() && matches!(expression.kind, TypedExprKind::Local(_)) {
                self.moved_slots.insert(slot.clone());
            }
            let value = if !self.preserve_borrowed_fields
                && let TypedExprKind::Local(id) = expression.kind
                && let Some(paths) = self.borrowed_field_paths.get(&id).cloned()
            {
                // Moving a record with caller-borrowed closure fields into an unspecialized
                // consumer (e.g., specialization budget fallback or `later_mutates`): clone the
                // borrowed closure fields into fresh heap-owned closures so the consumer can
                // safely own and drop them without freeing or UAFing the caller's closure.
                self.clone_borrowed_field_paths(&expression.ty, &value, &paths)
            } else {
                value
            };
            if relocate {
                let frames = self.frame_of_place(expression);
                return self.relocate(&expression.ty, &value, &frames);
            }
            return value;
        }
        value
    }

    /// Taking a Copy place copies it, except at the only use of an owned local that no call around it
    /// uses.
    pub(in crate::llvm) fn clones_on_take(&self, expression: &TypedExpr) -> bool {
        self.is_lent_closure(expression)
            || !matches!(expression.kind, TypedExprKind::Local(id) if self.moving_bindings.contains(&id))
                && drop_plan::copies_on_take(
                    expression,
                    &self.module.types(),
                    &self.single_use,
                    &self.last_uses,
                    &self.borrowed_locals,
                )
    }

    #[cfg(debug_assertions)]
    pub(in crate::llvm) fn note_copy(&mut self, expression: &TypedExpr) {
        if self.note_copies {
            let span = expression.span;
            self.globals.emitted_copies.insert((
                self.function_id,
                span.source,
                span.start,
                span.end,
            ));
        }
    }

    /// Evaluates all updated field expressions first (preserving D4 evaluation order when RHS
    /// expressions read `base`), drops overwritten old fields in `slot` (already-moved fields were
    /// zeroed by `read_place` so their drop is a no-op eliminated by LLVM GVN/DSE), and stores
    /// the new field values in place without touching unchanged fields.
    pub(in crate::llvm) fn update_record_slot_in_place(
        &mut self,
        expression: &TypedExpr,
        base: &TypedExpr,
        slot: &str,
        fields: &[(usize, TypedExpr)],
    ) {
        let values: Vec<_> = fields
            .iter()
            .map(|(index, field)| (*index, field, self.expression(field)))
            .collect();
        let rec_ty = self.ty(&expression.ty);
        let rec_align = layout::natural_llvm_align(&expression.ty, self.module);
        let types = self.module.types();
        for (index, field, value) in values {
            let indices = self.record_gep_indices(&expression.ty, index);
            let field_ty = self.ty(&field.ty);
            let ptr = self.value(format!(
                "getelementptr inbounds {rec_ty}, ptr {slot}, {indices}"
            ));
            if field.ty.needs_drop(&types) {
                self.drop_replaced_field(expression, base, index, &field.ty, |this| {
                    this.value(format!("load {field_ty}, ptr {ptr}"))
                });
            }
            let field_align = layout::gcd_pow2(
                rec_align,
                layout::field_byte_offset(&expression.ty, index, self.module),
            );
            if field_align < layout::natural_llvm_align(&field.ty, self.module) {
                self.instruction(format!(
                    "store {field_ty} {value}, ptr {ptr}, align {field_align}"
                ));
            } else {
                self.instruction(format!("store {field_ty} {value}, ptr {ptr}"));
            }
            self.forget_temporary(&value);
        }
    }

    /// C26: exact guaranteed alignment for a place chain when it falls below the leaf type's
    /// natural LLVM ABI alignment (e.g. a field inside a packed `@c_layout(pack = K)` record).
    /// Returns `None` when the leaf is naturally aligned so normal loads/stores keep default ABI
    /// alignment and never over-promise alignment on smaller fields like `ubyte` at odd offsets.
    fn place_packed_align(&self, place: &TypedExpr) -> Option<usize> {
        let mut chain: Vec<&TypedExpr> = Vec::new();
        let mut cur = place;
        while let TypedExprKind::Field(base, _)
        | TypedExprKind::Index(base, _)
        | TypedExprKind::Dereference(base)
        | TypedExprKind::ReferenceOperand(base)
        | TypedExprKind::UnionPayload { value: base, .. } = &cur.kind
        {
            chain.push(cur);
            cur = base;
        }
        let mut guaranteed = layout::natural_llvm_align(&cur.ty, self.module);
        for step in chain.into_iter().rev() {
            match &step.kind {
                TypedExprKind::Field(base, index) => {
                    let offset = layout::field_byte_offset(&base.ty, *index, self.module);
                    guaranteed = layout::gcd_pow2(guaranteed, offset);
                }
                TypedExprKind::Index(base, _) => {
                    if let Type::FixedArray(elem, _) = &base.ty {
                        let stride = layout::storage_layout(elem, self.module).0;
                        guaranteed = layout::gcd_pow2(guaranteed, stride);
                    } else {
                        guaranteed = layout::natural_llvm_align(&step.ty, self.module);
                    }
                }
                TypedExprKind::Dereference(_) | TypedExprKind::ReferenceOperand(_) => {
                    guaranteed = layout::natural_llvm_align(&step.ty, self.module);
                }
                TypedExprKind::UnionPayload { .. } => {
                    guaranteed = guaranteed.min(layout::natural_llvm_align(&step.ty, self.module));
                }
                _ => {}
            }
        }
        (guaranteed < layout::natural_llvm_align(&place.ty, self.module)).then_some(guaranteed)
    }

    pub(in crate::llvm) fn record_update(
        &mut self,
        expression: &TypedExpr,
        base: &TypedExpr,
        fields: &[(usize, TypedExpr)],
    ) -> String {
        // PR57 Phase 3: when `base` is consumed at last use in a local slot, evaluate all RHS
        // expressions first, overwrite only the updated fields in place (dropping overwritten old
        // fields), and move the updated record out without SSA extractvalue/insertvalue chains.
        if self.packed_layout(&expression.ty).is_none()
            && let Some(base_slot) = self.movable_local_slot(base)
        {
            self.update_record_slot_in_place(expression, base, &base_slot, fields);
            let rec_ty = self.ty(&expression.ty);
            let result = self.value(format!("load {rec_ty}, ptr {base_slot}"));
            if expression.ty.needs_drop(&self.module.types()) {
                let zeroed = self.lines.len();
                self.zero_slot_fields(&expression.ty, &base_slot);
                self.note_moved(base, zeroed);
                if self.try_targets.is_empty() {
                    self.moved_slots.insert(base_slot);
                }
            }
            return result;
        }
        let (mut record, values) = if self.is_place(base) {
            let values: Vec<_> = fields
                .iter()
                .map(|(index, field)| (*index, field, self.expression(field)))
                .collect();
            (self.expression(base), values)
        } else {
            let record = self.expression(base);
            let values: Vec<_> = fields
                .iter()
                .map(|(index, field)| (*index, field, self.expression(field)))
                .collect();
            (record, values)
        };
        if self.packed_layout(&expression.ty).is_some() {
            for (index, field, value) in values {
                record =
                    self.insert_packed_field(&expression.ty, index, &record, &field.ty, &value);
            }
            return record;
        }
        for (index, field, value) in values {
            let indices = self.record_val_indices(&expression.ty, index);
            if field.ty.needs_drop(&self.module.types()) {
                self.drop_replaced_field(expression, base, index, &field.ty, |this| {
                    let ty = this.ty(&expression.ty);
                    this.value(format!("extractvalue {ty} {record}, {indices}"))
                });
            }
            record = self.value(format!(
                "insertvalue {} {record}, {} {value}, {indices}",
                self.ty(&expression.ty),
                self.ty(&field.ty),
            ));
        }
        record
    }

    pub(in crate::llvm) fn string_constant(&mut self, text: &StringLiteral) -> String {
        let constant = match text {
            StringLiteral::Utf16(units) => {
                let values = units
                    .iter()
                    .map(|unit| format!("i16 {unit}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{} x i16] [{values}]", units.len())
            }
            StringLiteral::Utf8(text) => {
                let escaped = text
                    .bytes()
                    .map(|byte| format!("\\{byte:02X}"))
                    .collect::<String>();
                format!("[{} x i8] c\"{escaped}\"", text.len())
            }
        };
        self.globals.define_numbered(
            "@tz.literal.",
            format!("private unnamed_addr constant {constant}"),
        )
    }

    pub(in crate::llvm) fn byte_string_constant(&mut self, bytes: &[u8]) -> String {
        let escaped = bytes
            .iter()
            .map(|byte| format!("\\{byte:02X}"))
            .collect::<String>();
        let constant = format!("[{} x i8] c\"{escaped}\"", bytes.len());
        self.globals.define_numbered(
            "@tz.literal.",
            format!("private unnamed_addr constant {constant}"),
        )
    }

    pub(in crate::llvm) fn copy_static_bytes(&mut self, target: &str, source: &str, count: usize) {
        if count == 0 {
            return;
        }
        let width = if self.globals.wasm && !self.globals.memory64 {
            "i32"
        } else {
            "i64"
        };
        self.intrinsics.insert(format!(
            "declare void @llvm.memcpy.p0.p0.{width}(ptr noalias writeonly, ptr noalias readonly, {width}, i1 immarg)"
        ));
        self.instruction(format!(
            "call void @llvm.memcpy.p0.p0.{width}(ptr {target}, ptr {source}, {width} {count}, i1 false)"
        ));
    }
    /// records its use and returns `Some((Some("@tz.static.<serial>.data"), len))` (`None` data
    /// pointer for an empty constant array).
    pub(in crate::llvm) fn static_array_data(
        &mut self,
        mut expression: &TypedExpr,
    ) -> Option<(Option<String>, u64)> {
        loop {
            match &expression.kind {
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner) => expression = inner,
                TypedExprKind::Static(id) => {
                    let value = &self.module.statics.get(id)?.value;
                    let (Type::Array(_), TypedExprKind::Array(elements)) = (&value.ty, &value.kind)
                    else {
                        return None;
                    };
                    let len = u64::try_from(elements.len()).ok()?;
                    self.globals.record_static(*id, self.module);
                    let serial = self.globals.static_serial(*id);
                    let data = (!elements.is_empty()).then(|| format!("@tz.static.{serial}.data"));
                    return Some((data, len));
                }
                _ => return None,
            }
        }
    }

    /// Narrow a bounds-checked `i64` index into a global table (`@tz.static.*`, `@tz.match.table.*`)
    /// to pointer width on 32-bit wasm32 (PR14 / GD95).
    ///
    /// LLVM's WebAssemblyFastISel (`-O0`, verified on Apple clang 21.0.0 and clang 23.1.7) folds a
    /// global base with 1-byte element stride into `i32.load8_u`'s memarg offset and passes the
    /// index register directly as the `i32` address operand without truncating `i64`, producing an
    /// invalid WebAssembly module. Static data is capped at `MAX_STATIC_BYTES` (4 MiB) and match
    /// tables have at most 256 entries, so every bounds-checked index fits `i32`.
    pub(in crate::llvm) fn static_index(&mut self, index: &str) -> (&'static str, String) {
        if self.globals.wasm && !self.globals.memory64 {
            let idx32 = if index.parse::<u32>().is_ok_and(|v| v <= i32::MAX as u32) {
                index.to_owned()
            } else {
                self.value(format!("trunc i64 {index} to i32"))
            };
            ("i32", idx32)
        } else {
            ("i64", index.to_owned())
        }
    }

    /// PR14: addresses an element of a top-level `const` static array directly through its
    /// `@tz.static.<serial>.data` global without building or `extractvalue`-ing `%tz.array`.
    pub(in crate::llvm) fn static_indexed_pointer(
        &mut self,
        proven: bool,
        ty: &Type,
        data: Option<&str>,
        len: u64,
        index: &TypedExpr,
    ) -> String {
        let Type::Array(element) = ty else {
            unreachable!("static array indexing requires an array type")
        };
        let len_str = len.to_string();
        let position = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
            self.bound_value(index, &len_str)
        } else {
            self.expression(index)
        };
        if !proven {
            let valid = self.value(format!("icmp ult i64 {position}, {len_str}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        }
        match data {
            Some(data) => {
                let (ity, idx) = self.static_index(&position);
                self.value(format!(
                    "getelementptr inbounds {}, ptr {data}, {ity} {idx}",
                    self.ty(element)
                ))
            }
            None => "null".to_owned(),
        }
    }

    /// The operand for the static data of a constant, which it defines at its first use (D11
    /// Phase 2). A heap array's operand is its header, `{ ptr data, length }`, a constant that the
    /// code reads in place; any other value's is the address of its global.
    pub(in crate::llvm) fn static_operand(&mut self, id: usize) -> String {
        let value = &self.module.statics[&id].value;
        self.globals.record_static(id, self.module);
        let serial = self.globals.static_serial(id);
        match (&value.ty, &value.kind) {
            (Type::Array(_), TypedExprKind::Array(elements)) if elements.is_empty() => {
                "zeroinitializer".into()
            }
            (Type::Array(_), TypedExprKind::Array(elements)) => {
                format!("{{ ptr @tz.static.{serial}.data, i64 {} }}", elements.len())
            }
            _ => format!("@tz.static.{serial}"),
        }
    }

    /// True where a jump can leave an expression before it ends: in a loop (`break`, `continue`)
    /// or a `try` (a raise). What such an expression holds then has to be registered to be dropped.
    pub(in crate::llvm) fn can_jump_out(&self) -> bool {
        !self.loop_targets.is_empty() || !self.try_targets.is_empty() || self.has_early_return
    }

    pub(in crate::llvm) fn remember_temporary(&mut self, ty: &Type, value: &str, frames: &[Frame]) {
        if value != "poison" && self.can_jump_out() && ty.needs_drop(&self.module.types()) {
            self.temporaries
                .push((ty.clone(), value.to_owned(), frames.to_vec()));
        }
    }

    pub(in crate::llvm) fn forget_temporary(&mut self, value: &str) {
        self.temporaries.retain(|(_, held, _)| held != value);
    }

    pub(in crate::llvm) fn expression_mode(
        &mut self,
        expression: &TypedExpr,
        take: bool,
    ) -> String {
        let previous = std::mem::replace(&mut self.current_span, expression.span);
        self.emit_inlined_debug_args(expression.span);
        let base = self.temporaries.len();
        let value = self.emit_expression_mode(expression, take);
        self.temporaries.truncate(base);
        if take {
            self.remember_temporary(&expression.ty, &value, &[]);
        }
        self.current_span = previous;
        value
    }

    pub(in crate::llvm) fn shared_array_deref(expression: &TypedExpr) -> Option<&TypedExpr> {
        match &expression.kind {
            TypedExprKind::Dereference(reference) | TypedExprKind::ReferenceOperand(reference)
                if reference.ty.is_descriptor_ref() =>
            {
                Some(reference)
            }
            _ => None,
        }
    }

    pub(in crate::llvm) fn emit_expression_mode(
        &mut self,
        expression: &TypedExpr,
        take: bool,
    ) -> String {
        if !self.scalar_param_values.is_empty()
            && let Some((local_id, path)) = tail_scratch::field_chain_root(expression)
            && let Some(reg) = self.scalar_param_values.get(&(local_id, path))
        {
            return reg.clone();
        }
        if let Some(reference) = Self::shared_array_deref(expression) {
            let view = self.expression_mode(reference, false);
            return if take && expression.ty.needs_drop(&self.module.types()) {
                #[cfg(debug_assertions)]
                self.note_copy(expression);
                self.clone_value(&expression.ty, &view)
            } else {
                view
            };
        }
        if self.is_place(expression) {
            return self.read_place(expression, take, true);
        }
        match &expression.kind {
            TypedExprKind::Parallel(operation, arguments) => {
                self.parallel_expression(*operation, arguments, &expression.ty)
            }
            TypedExprKind::Int(value) => value.to_string(),
            TypedExprKind::GenericFunction(..)
            | TypedExprKind::Method(..)
            | TypedExprKind::TypeFunction(..)
            | TypedExprKind::GenericInteger(..)
            | TypedExprKind::GenericFloat(_)
            | TypedExprKind::ConstParam(_)
            | TypedExprKind::Error
            | TypedExprKind::BorrowOperand(_)
            | TypedExprKind::Lambda(..)
            | TypedExprKind::CaseConstructor { .. } => {
                unreachable!("polymorphism is resolved before LLVM")
            }
            // `emit` writes a dispatch body itself; it is never a subexpression (A14).
            TypedExprKind::DynDispatch { .. } => {
                unreachable!("a dyn dispatch is a whole function body")
            }
            TypedExprKind::Construct {
                case_id, payload, ..
            } => self.construct(&expression.ty, *case_id, payload.as_deref()),
            TypedExprKind::UnionTag(value) => self.union_tag(value),
            TypedExprKind::UnionPayload { value, .. } => {
                let union = self.expression(value);
                let payload = self.payload_value(&value.ty, &union, &expression.ty);
                if value.ty.has_user_drop(&self.module.types()) {
                    // The whole value meets its user drop; ownership allows only Copy payloads here.
                    let payload = if expression.ty.needs_drop(&self.module.types()) {
                        #[cfg(debug_assertions)]
                        self.note_copy(expression);
                        self.clone_value(&expression.ty, &payload)
                    } else {
                        payload
                    };
                    self.drop_value(&value.ty, &union);
                    return payload;
                }
                if self.module.types().recursive(&value.ty) {
                    self.forget_temporary(&union);
                    self.instruction(format!("call void @tz.free(ptr {union})"));
                }
                payload
            }
            TypedExprKind::Float(value) => value.clone(),
            TypedExprKind::Rational(pair) => {
                let Type::Rational(bits) = expression.ty else {
                    unreachable!("a rational literal has a rational type");
                };
                format!("{{ i{bits} {}, i{bits} {} }}", pair.0, pair.1)
            }
            TypedExprKind::HostCall(import, arguments) => {
                self.host_call(import, arguments, &expression.ty)
            }
            TypedExprKind::Bool(value) => if *value { "1" } else { "0" }.into(),
            TypedExprKind::Unit => "0".into(),
            TypedExprKind::Break | TypedExprKind::Continue => {
                self.emit_loop_jump(matches!(expression.kind, TypedExprKind::Break));
                "0".into()
            }
            TypedExprKind::Return(value) => {
                if let Some(convention) = self.convention.clone()
                    && self.ensures_target.is_none()
                {
                    self.early_return_by_convention(&convention, value);
                } else if self.join_sink && self.ensures_target.is_none() {
                    let base = self.temporaries.len();
                    self.with_temp_scope(|this| this.emit_join_append_expr(value, "%tz.join.sink"));
                    self.temporaries.truncate(base);
                    self.drop_on_jump(0, 0, Some(Exit::Jump(last_use::key(self.current_span))));
                    self.instruction("ret void");
                    let dead = self.label();
                    self.begin(&dead);
                } else if self.uses_sret() && self.ensures_target.is_none() {
                    let base = self.temporaries.len();
                    let result_ty = self.function.signature.result.clone();
                    if self.can_direct_sret_expr(value, &result_ty) {
                        self.with_temp_scope(|this| this.emit_expr_into_sret(value, "%tz.sret"));
                        self.temporaries.truncate(base);
                    } else if let Some(slot) = self.free_slot(value) {
                        self.with_temp_scope(|this| {
                            this.leave_in_slot(value, &slot);
                            this.copy_slot_bytes(&value.ty, "%tz.sret", &slot);
                        });
                        self.temporaries.truncate(base);
                    } else {
                        let returned = self.with_temp_scope(|this| this.expression(value));
                        self.temporaries.truncate(base);
                        self.instruction(format!(
                            "store {} {returned}, ptr %tz.sret",
                            self.ty(&value.ty)
                        ));
                    }
                    self.drop_on_jump(0, 0, Some(Exit::Jump(last_use::key(self.current_span))));
                    self.instruction("ret void");
                    let dead = self.label();
                    self.begin(&dead);
                } else {
                    self.emit_return(value);
                }
                "poison".into()
            }
            TypedExprKind::While { condition, body } => {
                self.specializations.enter_loop();
                self.while_loop(condition, body);
                self.specializations.leave_loop();
                "0".into()
            }
            TypedExprKind::ForRange(fr) => {
                self.specializations.enter_loop();
                self.range_loop(
                    &fr.local,
                    &fr.start,
                    &fr.step,
                    &fr.finish,
                    &fr.body,
                    fr.descending,
                    fr.exclusive,
                    fr.start_open,
                );
                self.specializations.leave_loop();
                "0".into()
            }
            TypedExprKind::ForEach(fe) => {
                self.specializations.enter_loop();
                if !self.try_emit_split_for_each(&fe.local, &fe.source, &fe.body)
                    && !self.try_emit_rev_list_for_each(&fe.local, &fe.source, &fe.body)
                    && !self.try_emit_zip_list_for_each(&fe.local, &fe.source, &fe.body)
                {
                    self.for_each(&fe.local, &fe.source, &fe.body);
                }
                self.specializations.leave_loop();
                "0".into()
            }
            TypedExprKind::If { .. } | TypedExprKind::Match(_)
                if self.stays_in_slot(&expression.ty) =>
            {
                let (slot, _, temp) = self.meet_in_slot_tracked(expression, false, None);
                let value = self.value(format!("load {}, ptr {slot}", self.ty(&expression.ty)));
                if temp {
                    self.emit_lifetime_end_unsized(&slot);
                }
                value
            }
            TypedExprKind::Match(m) => self.match_expression(
                &m.local,
                &m.value,
                &m.arms,
                m.from_let,
                &expression.ty,
                Arms::Meet(None),
            ),
            TypedExprKind::String(text) if text.is_empty() => "zeroinitializer".into(),
            TypedExprKind::String(text) => {
                let (name, word) = self.string_literal(text);
                let ty = self.ty(&expression.ty);
                let value = self.value(format!(
                    "call {ty} @{}.new(ptr {name}, i64 {word})",
                    &ty[1..]
                ));
                if self.uses_sso()
                    && match (&expression.ty, text) {
                        (Type::String, StringLiteral::Utf16(units)) => {
                            (units.len() <= strings::INLINE_LATIN1_MAX
                                && units.iter().all(|&unit| unit <= 0xFF))
                                || units.len() <= strings::INLINE_UTF16_MAX
                        }
                        (Type::Utf8String, StringLiteral::Utf8(bytes)) => {
                            bytes.len() <= strings::INLINE_LATIN1_MAX
                        }
                        _ => false,
                    }
                {
                    self.mark_unowned_ssa(&value);
                }
                value
            }
            TypedExprKind::ByteString(bytes) if bytes.is_empty() => "zeroinitializer".into(),
            TypedExprKind::ByteString(bytes) => {
                let source = self.byte_string_constant(bytes);
                let length = bytes.len().to_string();
                let (array, data) = self.allocate_array(&Type::Integer(8, false), &length);
                self.copy_static_bytes(&data, &source, bytes.len());
                array
            }
            TypedExprKind::Local(_)
            | TypedExprKind::Dereference(_)
            | TypedExprKind::ReferenceOperand(_)
            | TypedExprKind::ListTail(..) => {
                unreachable!("places handled above")
            }
            TypedExprKind::Static(id) => {
                // Only a borrow names static data, so a heap array's header is lent, never taken;
                // any other static value is loaded from its global and cloned if taken by value.
                let operand = self.static_operand(*id);
                if matches!(expression.ty, Type::Array(_)) {
                    if take {
                        self.clone_value(&expression.ty, &operand)
                    } else {
                        operand
                    }
                } else {
                    let loaded =
                        self.value(format!("load {}, ptr {operand}", self.ty(&expression.ty)));
                    if take && expression.ty.needs_drop(&self.module.types()) {
                        self.clone_value(&expression.ty, &loaded)
                    } else {
                        loaded
                    }
                }
            }
            TypedExprKind::Borrow(value, mutable) => {
                if !*mutable
                    && !matches!(value.kind, TypedExprKind::Static(_))
                    && (self.module.is_explicit_rvalue_borrow(expression, value)
                        || !self.is_place(value))
                {
                    if self.try_targets.is_empty()
                        && !expression.ty.is_descriptor_ref()
                        && self.direct_slot_rvalue(value)
                    {
                        let previous_array =
                            std::mem::replace(&mut self.array_heap_initializer, false);
                        let previous_vec = self.vec_max_pushes.take();
                        let framed = self.reserve_frame(value);
                        let slot =
                            self.slot_aligned(&value.ty, storage_layout(&value.ty, self.module).1);
                        let mut storage = forward::Storage::Whole(forward::Slot::new(slot.clone()));
                        let frames = self.store(value, &mut storage, framed);
                        self.vec_max_pushes = previous_vec;
                        self.array_heap_initializer = previous_array;
                        if !frames.is_empty() {
                            self.frame_slots.insert(slot.clone(), frames);
                        }
                        if value.ty.needs_drop(&self.module.types()) {
                            self.scopes
                                .last_mut()
                                .unwrap()
                                .push(Owned::temporary(&slot, &value.ty));
                        }
                        return slot;
                    }
                    let previous_array = std::mem::replace(&mut self.array_heap_initializer, false);
                    let previous_vec = self.vec_max_pushes.take();
                    let (evaluated, frames) = self.frame_value(value);
                    self.vec_max_pushes = previous_vec;
                    self.array_heap_initializer = previous_array;
                    let unowned = self.is_unowned_ssa(&value.ty, &evaluated);
                    let has_lifetime = frames.iter().any(|frame| {
                        matches!(
                            frame,
                            Frame::Array { bytes: Some(_), .. }
                                | Frame::Vec { bytes: Some(_), .. }
                                | Frame::List { bytes: Some(_), .. }
                        )
                    });
                    let needs_utf8_resolve = value.ty == Type::Utf8String && self.uses_sso();
                    if unowned
                        && expression.ty.is_descriptor_ref()
                        && !has_lifetime
                        && !needs_utf8_resolve
                    {
                        self.forget_temporary(&evaluated);
                        return evaluated;
                    }
                    let slot = self.spill(&value.ty, &evaluated);
                    if !frames.is_empty() {
                        self.frame_slots.insert(slot.clone(), frames);
                    }
                    if unowned && !has_lifetime {
                        self.forget_temporary(&evaluated);
                    } else {
                        if unowned && self.try_targets.is_empty() {
                            self.unowned_slots.insert(slot.clone());
                        }
                        if value.ty.needs_drop(&self.module.types()) {
                            self.scopes
                                .last_mut()
                                .unwrap()
                                .push(Owned::temporary(&slot, &value.ty));
                        }
                    }
                    if expression.ty.is_descriptor_ref() {
                        if needs_utf8_resolve {
                            return self.resolve_utf8_ref_from_ptr(&slot);
                        }
                        return evaluated;
                    }
                    return slot;
                }
                if !mutable && value.ty == Type::Utf8String && self.uses_sso() {
                    if let Some(reference) = Self::shared_array_deref(value) {
                        return self.expression_mode(reference, false);
                    }
                    let slot = self.place(value);
                    return self.resolve_utf8_ref_from_ptr(&slot);
                }
                if !mutable && matches!(value.ty, Type::Array(_) | Type::Utf8String) {
                    return self.expression_mode(value, false);
                }
                if *mutable && let Some(root) = Self::indexed_place_root(value) {
                    self.own_heap_storage(root);
                }
                let slot = self.place(value);
                let frames = self.frame_of_place(value);
                if *mutable
                    && !frames.is_empty()
                    && !frames
                        .iter()
                        .all(|frame| matches!(frame, Frame::Vec { .. }))
                {
                    // The borrower may replace and drop the value, so it must own heap storage.
                    // PM29 `Frame::Vec` only exists for `staying_vecs` locals whose exclusive
                    // borrows are proven bounded `Vec.push_mut` calls (`max_pushes <= capacity`).
                    let ty = self.ty(&value.ty);
                    let current = self.value(format!("load {ty}, ptr {slot}"));
                    let moved = self.relocate(&value.ty, &current, &frames);
                    self.instruction(format!("store {ty} {moved}, ptr {slot}"));
                }
                slot
            }
            TypedExprKind::Assign(place, value) => {
                if let Some((target_id, slot)) =
                    self.assign_back_slot(expression.span, place, value)
                {
                    let previous = self.assign_back.replace((expression.span, target_id));
                    self.leave_in_slot(value, &slot);
                    self.assign_back = previous;
                    self.moved_slots.remove(&slot);
                    return "0".into();
                }
                if let TypedExprKind::Field(record_place, field_index) = &place.kind
                    && self.packed_layout(&record_place.ty).is_some()
                {
                    let value = self.expression(value);
                    if let Some(root) = Self::indexed_place_root(record_place) {
                        self.own_heap_storage(root);
                    }
                    let slot = self.place(record_place);
                    let raw_ty = self.ty(&record_place.ty);
                    let old_raw = self.value(format!("load {raw_ty}, ptr {slot}"));
                    let new_raw = self.insert_packed_field(
                        &record_place.ty,
                        *field_index,
                        &old_raw,
                        &place.ty,
                        &value,
                    );
                    self.instruction(format!("store {raw_ty} {new_raw}, ptr {slot}"));
                    return "0".into();
                }
                let value = self.expression(value);
                if let Some(root) = Self::indexed_place_root(place) {
                    self.own_heap_storage(root);
                }
                let slot = self.place(place);
                if matches!(
                    place.kind,
                    TypedExprKind::Field(..) | TypedExprKind::Index(..)
                ) {
                    let frames = self.frame_of_store_place(place);
                    if !frames.is_empty() {
                        self.frame_slots.insert(slot.clone(), frames);
                    }
                }
                self.drop_replaced(place, &slot);
                if let Some(align) = self.place_packed_align(place) {
                    self.instruction(format!(
                        "store {} {value}, ptr {slot}, align {align}",
                        self.ty(&place.ty)
                    ));
                } else {
                    self.store_preserving_padding(&place.ty, &value, &slot);
                }
                self.moved_slots.remove(&slot);
                if let Some((root_id, _)) = call_specialization::field_root(place)
                    && let Some(root_slot) = self.locals.get(&root_id)
                {
                    self.moved_slots.remove(root_slot);
                }
                "0".into()
            }
            TypedExprKind::Cast(value) => self.cast(value, &expression.ty),
            TypedExprKind::SaturatingIndex(value) => self.saturating_index(value),
            TypedExprKind::FromEnd { .. } => {
                unreachable!("FromEnd is lowered through bound_value")
            }
            TypedExprKind::Function(reference) => match reference {
                FunctionRef::User(id) => self.make_closure(*id, &[]),
                FunctionRef::Builtin(_) => unreachable!("builtin values are lifted before LLVM"),
            },
            TypedExprKind::Closure(id, captures) => {
                let values = self.owned_capture_values(captures, expression.span);
                self.make_closure(*id, &values)
            }
            TypedExprKind::Unary(operator, operand) => {
                let value = self.expression(operand);
                if let Type::Simd(vector) = operand.ty {
                    return self.simd_unary(*operator, vector, &value);
                }
                if let Type::Rational(bits) = operand.ty
                    && *operator == UnaryOp::Negate
                {
                    let na = self.value(format!("extractvalue {{ i{bits}, i{bits} }} {value}, 0"));
                    let neg_na = self.value(format!("sub i{bits} 0, {na}"));
                    return self.value(format!(
                        "insertvalue {{ i{bits}, i{bits} }} {value}, i{bits} {neg_na}, 0"
                    ));
                }
                let ty = self.ty(&operand.ty);
                if *operator == UnaryOp::Negate
                    && matches!(operand.ty, Type::Integer(_, true) | Type::FixedPoint(..))
                {
                    let proven = self.overflow_counted
                        && self.ranges.negation_flags(self.module, operand).nsw;
                    let span = self.current_span;
                    let anchor = self.overflow_anchor(span, span.start, operand.span.start, "-");
                    if !proven {
                        self.overflow_check(
                            overflow::Operation::Negate,
                            &operand.ty,
                            span,
                            anchor,
                            &value,
                            "",
                        );
                    }
                }
                self.value(match operator {
                    UnaryOp::Negate if matches!(operand.ty, Type::Binary(32 | 64)) => {
                        format!("fneg {ty} {value}")
                    }
                    UnaryOp::Negate if operand.ty.is_float() => {
                        let bits = match operand.ty {
                            Type::Binary(bits) | Type::Decimal(bits) => bits,
                            _ => unreachable!(),
                        };
                        format!("xor {ty} {value}, {}", 1u128 << (bits - 1))
                    }
                    UnaryOp::Negate => format!("sub {ty} 0, {value}"),
                    UnaryOp::Not => format!("xor i1 {value}, 1"),
                    UnaryOp::BitNot => format!("xor {ty} {value}, -1"),
                    UnaryOp::Plus => unreachable!("unary plus is checked to its operand"),
                })
            }
            TypedExprKind::Checked(value) => self.checked(value),
            TypedExprKind::Try(handled) => self.try_expression(handled, &expression.ty),
            TypedExprKind::RaisedException => {
                let slot = self.caught.last().expect("handlers read their exception");
                let slot = slot.clone();
                self.value(format!("load i32, ptr {slot}"))
            }
            TypedExprKind::Reraise => {
                let slot = self.caught.last().expect("re-raises are in handlers");
                let slot = slot.clone();
                let code = self.value(format!("load i32, ptr {slot}"));
                self.raise(&code);
                "poison".into()
            }
            TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, left, right) => {
                let TypedExprKind::Binary(operator, _, _) = expression.kind else {
                    unreachable!()
                };
                self.short_circuit(operator, left, right)
            }
            TypedExprKind::Binary(BinaryOp::Pipe, argument, callee) => {
                self.binary_pipe(expression, argument, callee)
            }
            TypedExprKind::Binary(operator, left, right) => self.binary(*operator, left, right),
            TypedExprKind::StructuralCompare(operator, arguments) => {
                self.structural_compare(*operator, arguments, &expression.ty)
            }
            TypedExprKind::StructuralHash(arguments) => self.structural_hash(arguments),
            TypedExprKind::StructuralDisplay(arguments) => {
                self.structural_display(arguments, &expression.ty)
            }
            TypedExprKind::Interpolated(interpolation) => {
                self.interpolation(interpolation, &expression.ty)
            }
            TypedExprKind::Call(callee, arguments) => {
                if let Some(state) = self.two_level_list.as_ref()
                    && state.by_tail_mode
                    && self.is_list_head_call_on(expression, state.list_local_id)
                {
                    let elem_ty = self.ty(&state.element);
                    let elem_ptr = state.elem_ptr.clone();
                    return self.value(format!("load {elem_ty}, ptr {elem_ptr}"));
                }
                if self.overflow_counted
                    && let Some(result) = self
                        .fixed_scalar_oei_call(
                            callee,
                            arguments,
                            &expression.ty,
                            expression.span,
                            false,
                        )
                        .or_else(|| self.fixed_overflow_builtin_call(expression, false))
                {
                    result
                } else {
                    self.call(callee, arguments)
                }
            }
            TypedExprKind::RoutineGo(task) => self.routine_go(task),
            TypedExprKind::SelectWait(wait) => self.select_wait(wait, &expression.ty),
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.globals.coverage.is_none()
                    && let Some(value) = self.try_emit_int_minmax_or_select(
                        expression,
                        condition,
                        then_branch,
                        else_branch,
                    )
                {
                    return value;
                }
                if let Some(leaves) = self.scalar_phi_paths(&expression.ty) {
                    let ty = &expression.ty;
                    let [(then_leaves, then_end), (else_leaves, else_end)] =
                        self.meet_branches(condition, then_branch, else_branch, |this, branch| {
                            let value = this.expression(branch);
                            this.extract_phi_leaves(ty, &value, &leaves)
                        });
                    return self.join_phi_leaves(
                        ty,
                        &leaves,
                        &then_leaves,
                        &then_end,
                        &else_leaves,
                        &else_end,
                    );
                }
                let [(then_value, then_end), (else_value, else_end)] =
                    self.meet_branches(condition, then_branch, else_branch, |this, branch| {
                        this.expression(branch)
                    });
                self.value(format!(
                    "phi {} [ {then_value}, %{then_end} ], [ {else_value}, %{else_end} ]",
                    self.ty(&expression.ty),
                ))
            }
            TypedExprKind::Block { bindings, result } => {
                self.scopes.push(Vec::new());
                let created_virtual = self.bind_with_next(bindings, Some(result));
                let value = self.expression(result);
                for id in created_virtual {
                    self.virtual_concats.remove(&id);
                }
                let scope = self.scopes.pop().unwrap();
                self.drop_scope(&scope);
                value
            }
            TypedExprKind::RecordUpdate { base, fields } => {
                self.record_update(expression, base, fields)
            }
            TypedExprKind::Slice { value, start, end } => {
                // `coerce_slice_argument` may wrap `ref mut arr` in `Dereference(Borrow(arr, true))`
                // before slicing it into an exclusive view; unwrap it so flat stack frames stay in
                // place instead of relocating through `Borrow(_, true)` (PM12).
                let source = match &value.kind {
                    TypedExprKind::Dereference(inner)
                        if expression.ty.is_view()
                            && matches!(inner.kind, TypedExprKind::Borrow(_, true)) =>
                    {
                        let TypedExprKind::Borrow(target, true) = &inner.kind else {
                            unreachable!()
                        };
                        target.as_ref()
                    }
                    _ => value.as_ref(),
                };
                if expression.ty.is_view() {
                    self.own_heap_storage(source);
                }
                let proven = self.ranges.slice_in_bounds(expression);
                self.array_slice(source, start.as_deref(), end.as_deref(), proven)
            }
            TypedExprKind::Record(fields) => {
                if let Some(packed) = self.packed_layout(&expression.ty) {
                    let u_bits = packed.backing.bits();
                    let mut acc: Option<String> = None;
                    for (index, field) in fields {
                        let value = self.expression(field);
                        let pf = packed.fields[*index];
                        let masked =
                            self.field_to_masked_backing(u_bits, pf.width, &field.ty, &value);
                        let shifted = if pf.offset == 0 {
                            masked
                        } else {
                            self.value(format!("shl i{u_bits} {masked}, {}", pf.offset))
                        };
                        acc = Some(match acc {
                            None => shifted,
                            Some(prev) => self.value(format!("or i{u_bits} {prev}, {shifted}")),
                        });
                    }
                    return acc.unwrap_or_else(|| "0".into());
                }
                let field_exprs: Vec<&TypedExpr> = fields.iter().map(|(_, f)| f).collect();
                let values = self.emit_shared_closure_fields(&field_exprs);
                let mut record = "zeroinitializer".into();
                for ((index, field), value) in fields.iter().zip(values) {
                    let indices = self.record_val_indices(&expression.ty, *index);
                    record = self.value(format!(
                        "insertvalue {} {record}, {} {value}, {indices}",
                        self.ty(&expression.ty),
                        self.ty(&field.ty)
                    ));
                }
                self.mark_live(&expression.ty, record)
            }
            TypedExprKind::Tuple(elements) => {
                let elem_exprs: Vec<&TypedExpr> = elements.iter().collect();
                let values = self.emit_shared_closure_fields(&elem_exprs);
                let mut tuple = "zeroinitializer".into();
                for (index, (element, value)) in elements.iter().zip(values).enumerate() {
                    tuple = self.value(format!(
                        "insertvalue {} {tuple}, {} {value}, {index}",
                        self.ty(&expression.ty),
                        self.ty(&element.ty)
                    ));
                }
                tuple
            }
            TypedExprKind::Array(elements) | TypedExprKind::List(elements)
                if elements.is_empty() =>
            {
                // An empty literal owns no storage; dropping its null buffer is a no-op.
                "zeroinitializer".into()
            }
            TypedExprKind::Array(_) | TypedExprKind::List(_) => self.heap_collection(expression),
            TypedExprKind::NewLiteral(literal) => self.heap_collection(literal),
            TypedExprKind::NewArray(length, initializer) => {
                let Type::Array(element) = &expression.ty else {
                    unreachable!()
                };
                // PS24 (FP-D16 / FP-D21): a compile-time zero-length `NewArray` (`new [T](0, f)`
                // or inlined `Array.init 0 f`) needs no heap block even when escaping.
                if matches!(length.kind, TypedExprKind::Int(0)) {
                    let direct = self.prepare_known_call(initializer, 1);
                    if let Some(call) = &direct {
                        self.finish_borrowed_call(call);
                    } else {
                        let callee = self.expression(initializer);
                        self.drop_value(&initializer.ty, &callee);
                    }
                    return "zeroinitializer".into();
                }
                if self.globals.coverage.is_none()
                    && let Some(array) =
                        self.try_emit_inplace_new_array(expression, element, length, initializer)
                {
                    return array;
                }
                let length = self.expression(length);
                let zero_empty_array = self.function.origin.module == ModuleOrigin::Std;
                if self.globals.coverage.is_none()
                    && let Some(fill) = self.constant_array_fill(element, initializer)
                {
                    if zero_empty_array {
                        let is_zero = self.value(format!("icmp eq i64 {length}, 0"));
                        let entry = self.block.clone();
                        let non_empty = self.label();
                        let done = self.label();
                        self.branch(&is_zero, &done, &non_empty);
                        self.begin(&non_empty);
                        let built = self.allocate_filled_array(element, &length, fill);
                        let built_block = self.block.clone();
                        self.jump(&done);
                        self.begin(&done);
                        return self.value(format!(
                            "phi %tz.array [ zeroinitializer, %{entry} ], [ {built}, %{built_block} ]"
                        ));
                    }
                    return self.allocate_filled_array(element, &length, fill);
                }
                if self.globals.coverage.is_none()
                    && let Some(array) =
                        self.try_slice_copy_array_init(element, &length, initializer)
                {
                    return array;
                }
                let direct = self.prepare_known_call(initializer, 1);
                let callee = direct.is_none().then(|| self.expression(initializer));
                let emit_init_loop = |emitter: &mut Self| {
                    let (array, data) = emitter.allocate_array(element, &length);
                    emitter.array_loop(&length, |emitter, index| {
                        let value = if let Some(call) = &direct {
                            emitter.emit_borrowed_call(call, &[index.to_owned()])
                        } else {
                            emitter
                                .apply_value(
                                    callee.as_ref().unwrap(),
                                    &initializer.ty,
                                    Some((&Type::I64, index)),
                                    true,
                                )
                                .0
                        };
                        let pointer = emitter.element_pointer(element, &data, index);
                        emitter.instruction(format!(
                            "store {} {value}, ptr {pointer}",
                            emitter.ty(element)
                        ));
                    });
                    array
                };
                let array = if zero_empty_array {
                    let is_zero = self.value(format!("icmp eq i64 {length}, 0"));
                    let entry = self.block.clone();
                    let non_empty = self.label();
                    let done = self.label();
                    self.branch(&is_zero, &done, &non_empty);
                    self.begin(&non_empty);
                    let built = emit_init_loop(self);
                    let built_block = self.block.clone();
                    self.jump(&done);
                    self.begin(&done);
                    self.value(format!(
                        "phi %tz.array [ zeroinitializer, %{entry} ], [ {built}, %{built_block} ]"
                    ))
                } else {
                    emit_init_loop(self)
                };
                if let Some(call) = &direct {
                    self.finish_borrowed_call(call);
                } else {
                    self.drop_value(&initializer.ty, callee.as_ref().unwrap());
                }
                array
            }
            TypedExprKind::NewList(length, initializer) => {
                let length = self.expression(length);
                let direct = self.prepare_known_call(initializer, 1);
                let callee = direct.is_none().then(|| self.expression(initializer));
                let Type::List(element) = &expression.ty else {
                    unreachable!()
                };
                self.list_guard_length(element, &length);
                let builder = self.list_builder(element, &length);
                self.array_loop(&length, |emitter, index| {
                    let value = if let Some(call) = &direct {
                        emitter.emit_borrowed_call(call, &[index.to_owned()])
                    } else {
                        emitter
                            .apply_value(
                                callee.as_ref().unwrap(),
                                &initializer.ty,
                                Some((&Type::I64, index)),
                                true,
                            )
                            .0
                    };
                    emitter.list_append(element, &builder, index, &value);
                });
                if let Some(call) = &direct {
                    self.finish_borrowed_call(call);
                } else {
                    self.drop_value(&initializer.ty, callee.as_ref().unwrap());
                }
                self.list_finish(element, &builder, &length)
            }
            TypedExprKind::Field(record, index) => {
                let value = self.expression(record);
                if self.packed_layout(&record.ty).is_some() {
                    return self.extract_packed_field(&record.ty, *index, &value, &expression.ty);
                }
                let indices = self.record_val_indices(&record.ty, *index);
                let field = self.value(format!(
                    "extractvalue {} {value}, {indices}",
                    self.ty(&record.ty)
                ));
                if record.ty.has_user_drop(&self.module.types()) {
                    // The whole value meets its user drop; ownership allows only Copy fields here.
                    let field = if expression.ty.needs_drop(&self.module.types()) {
                        #[cfg(debug_assertions)]
                        self.note_copy(expression);
                        self.clone_value(&expression.ty, &field)
                    } else {
                        field
                    };
                    self.drop_value(&record.ty, &value);
                    return field;
                }
                if record.ty.needs_drop(&self.module.types()) {
                    let remainder = self.value(format!(
                        "insertvalue {} {value}, {} zeroinitializer, {indices}",
                        self.ty(&record.ty),
                        self.ty(&expression.ty)
                    ));
                    self.drop_value(&record.ty, &remainder);
                }
                field
            }
            TypedExprKind::Index(string, index) if string.ty.is_string() => {
                let proven = self.ranges.index_in_bounds(string, index);
                let (stable_string_slot, value, frames) =
                    if let Some((slot, loaded)) = self.stable_string_place_load(string) {
                        (Some(slot), loaded, Vec::new())
                    } else {
                        let (v, f) = self.read_operand(string);
                        (None, v, f)
                    };
                if proven && !matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                    let index = self.expression(index);
                    let ty = self.ty(&string.ty);
                    let element = self.ty(&expression.ty);
                    let unit = if self.marks_length(&string.ty) {
                        let word = self.value(format!("extractvalue {ty} {value}, 1"));
                        let data = if let Some(slot) = &stable_string_slot {
                            self.string_data_from_ptr(slot, &value, &word)
                        } else {
                            self.string_data(&string.ty, &value, &word)
                        };
                        self.string_unit(&data, &word, &index)
                    } else {
                        let data = if string.ty == Type::Utf8String && self.uses_sso() {
                            let word = self.string_word(&string.ty, &value);
                            self.string_data(&string.ty, &value, &word)
                        } else {
                            self.value(format!("extractvalue {ty} {value}, 0"))
                        };
                        let pointer = self.value(format!(
                            "getelementptr inbounds {element}, ptr {data}, i64 {index}"
                        ));
                        self.value(format!("load {element}, ptr {pointer}"))
                    };
                    self.release_operand(string, &value, &frames);
                    return unit;
                }
                let (element, data, word, length, index) =
                    if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                        let ty = self.ty(&string.ty);
                        let element = self.ty(&expression.ty);
                        let word = self.value(format!("extractvalue {ty} {value}, 1"));
                        let data = if let Some(slot) = &stable_string_slot {
                            self.string_data_from_ptr(slot, &value, &word)
                        } else {
                            self.string_data(&string.ty, &value, &word)
                        };
                        let length = self.string_count(&string.ty, &word);
                        let index = self.bound_value(index, &length);
                        (element, data, word, length, index)
                    } else {
                        let index = self.expression(index);
                        let ty = self.ty(&string.ty);
                        let element = self.ty(&expression.ty);
                        let word = self.value(format!("extractvalue {ty} {value}, 1"));
                        let data = if let Some(slot) = &stable_string_slot {
                            self.string_data_from_ptr(slot, &value, &word)
                        } else {
                            self.string_data(&string.ty, &value, &word)
                        };
                        let length = self.string_count(&string.ty, &word);
                        (element, data, word, length, index)
                    };
                let valid = self.value(format!("icmp ult i64 {index}, {length}"));
                self.guard(&valid, TrapKind::BoundsCheck);
                let unit = if self.marks_length(&string.ty) {
                    self.string_unit(&data, &word, &index)
                } else {
                    let pointer = self.value(format!(
                        "getelementptr inbounds {element}, ptr {data}, i64 {index}"
                    ));
                    self.value(format!("load {element}, ptr {pointer}"))
                };
                self.release_operand(string, &value, &frames);
                unit
            }
            TypedExprKind::Index(array, index) if matches!(array.ty, Type::FixedArray(..)) => {
                // A16: the element is read in place, without loading the whole array.
                let (base, operand) = self.fixed_base(array);
                let position = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                    let length = fixed_length(&array.ty).to_string();
                    self.bound_value(index, &length)
                } else {
                    self.expression(index)
                };
                let Type::FixedArray(element, _) = &array.ty else {
                    unreachable!()
                };
                let pointer = self.fixed_element_pointer(&array.ty, &base, index, &position);
                let extracted = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
                #[cfg(debug_assertions)]
                if element.is_copy(&self.module.types()) && element.needs_drop(&self.module.types())
                {
                    self.note_copy(expression);
                }
                let result = self.clone_value(element, &extracted);
                if let Some((value, frames)) = operand {
                    self.release_operand(array, &value, &frames);
                }
                result
            }
            TypedExprKind::Index(array, index) => {
                if let Some(state) = self.two_level_list.as_ref()
                    && state.by_tail_mode
                    && self.is_list_head_call_on(expression, state.list_local_id)
                {
                    let elem_ty = self.ty(&state.element);
                    let elem_ptr = state.elem_ptr.clone();
                    return self.value(format!("load {elem_ty}, ptr {elem_ptr}"));
                }
                let proven = self.ranges.index_in_bounds(array, index);
                if let Some((data, len)) = self.static_array_data(array) {
                    let Type::Array(element) = &array.ty else {
                        unreachable!()
                    };
                    let pointer =
                        self.static_indexed_pointer(proven, &array.ty, data.as_deref(), len, index);
                    let extracted = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
                    #[cfg(debug_assertions)]
                    if element.is_copy(&self.module.types())
                        && element.needs_drop(&self.module.types())
                    {
                        self.note_copy(expression);
                    }
                    return self.clone_value(element, &extracted);
                }
                if let Type::Vec(element) = &array.ty
                    && self.is_place(array)
                    && self.ssa_place_value(array).is_none()
                {
                    let slot = self.operand_place(array);
                    let pointer = self.indexed_vec_slot(proven, element, &slot, index);
                    let extracted = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
                    #[cfg(debug_assertions)]
                    if element.is_copy(&self.module.types())
                        && element.needs_drop(&self.module.types())
                    {
                        self.note_copy(expression);
                    }
                    return self.clone_value(element, &extracted);
                }
                let (value, frames) = self.read_operand(array);
                let index = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                    let length =
                        self.value(format!("extractvalue {} {value}, 1", self.ty(&array.ty)));
                    self.bound_value(index, &length)
                } else {
                    self.expression(index)
                };
                let (Type::Array(element) | Type::List(element) | Type::Vec(element)) = &array.ty
                else {
                    unreachable!()
                };
                let pointer = self.indexed_pointer(proven, &array.ty, &value, &index);
                let extracted = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
                #[cfg(debug_assertions)]
                if element.is_copy(&self.module.types()) && element.needs_drop(&self.module.types())
                {
                    self.note_copy(expression);
                }
                let result = self.clone_value(element, &extracted);
                self.release_operand(array, &value, &frames);
                result
            }
            TypedExprKind::Length(array) => self.emit_array_length(array),
            TypedExprKind::StringLength(string) => self.emit_string_length(string),
        }
    }

    #[inline(never)]
    fn binary_pipe(
        &mut self,
        expression: &TypedExpr,
        argument: &TypedExpr,
        callee: &TypedExpr,
    ) -> String {
        if self.overflow_counted
            && let Some(result) = self.fixed_overflow_builtin_call(expression, false)
        {
            return result;
        }
        if let Some(result) = self.try_emit_fused_string_join_pipe(argument, callee) {
            return result;
        }
        if let Some(result) = self.try_emit_array_sort_pipe(argument, callee) {
            return result;
        }
        if let Some(result) = self.try_emit_list_skip_call(callee, std::slice::from_ref(argument)) {
            return result;
        }
        if matches!(callee.kind, TypedExprKind::Function(_)) {
            return self.call(callee, std::slice::from_ref(argument));
        }
        if let TypedExprKind::Call(inner, partial) = &callee.kind
            && let TypedExprKind::Function(FunctionRef::User(id)) = inner.kind
            && let Some(instance) = call_specialization::builtin_wrapper(&self.module.functions[id])
            && call_specialization::is_inline_higher_order_builtin(instance.builtin)
            && partial.len() + 1 == self.module.functions[id].parameters.len()
        {
            return self.higher_order_builtin_pipe(instance, &inner.ty, argument, partial);
        }
        if let Some(sat) = call_specialization::as_saturated_direct_call(expression, self.module)
            && call_specialization::can_emit_saturated_direct_call(self.module, sat.function)
        {
            if !self.globals.wasm
                && sat.arguments.len() == 2
                && let TypedExprKind::Call(inner, _) = &callee.kind
                && let Some((builtin, vector)) = Self::simd_compare_target(self.module, inner, 2)
            {
                let right = self.expression(sat.arguments[1]);
                let left = self.expression(sat.arguments[0]);
                let value = self.simd_compare(builtin, vector, &left, &right);
                self.cover_call(sat.function);
                return value;
            }
            return self.emit_saturated_direct_call(&sat);
        }
        if let Some((head, target, args, eval_order)) = call_specialization::chained_closure_call(
            expression,
            &self.known_closures,
            &self.known_field_closures,
            self.module,
        ) && self.specializations.can_borrow(target, self.module)
            && self.closure_unaffected_by_iter(head, eval_order[1..].iter().map(|&idx| args[idx]))
            && let Some(result) = self.borrowed_call_ordered(head, target, &args, &eval_order, true)
        {
            return result;
        }
        if let TypedExprKind::BorrowOperand(operand) = &argument.kind {
            // `temp |> f` borrows the temporary until `f` returns.
            let mut cleanup = Vec::new();
            let value = self.operand_borrow(argument, operand, &mut cleanup);
            let borrowed = self.borrows_callee(callee, &[], 0);
            let function = self.expression_mode(callee, !borrowed);
            let result = self
                .apply_value(
                    &function,
                    &callee.ty,
                    Some((&argument.ty, &value)),
                    borrowed,
                )
                .0;
            self.release_operands(cleanup);
            return result;
        }
        let value = self.expression(argument);
        if let Some(call) = self.prepare_known_call(callee, 1) {
            let result = self.emit_borrowed_call(&call, &[value]);
            self.finish_borrowed_call(&call);
            return result;
        }
        // PS05: `x |> g a` passes `a` and `x` to a function value `g` that is not known as
        // `g a x` does. A named function or a call in the place of `g`, which `call` may
        // resolve, and a partial argument that borrows a temporary keep the old path.
        if let TypedExprKind::Call(inner, partial) = &callee.kind
            && !matches!(
                inner.kind,
                TypedExprKind::Function(_) | TypedExprKind::Call(..)
            )
            && !partial
                .iter()
                .any(|next| matches!(next.kind, TypedExprKind::BorrowOperand(_)))
            && self.applies_all(&inner.ty, partial.len() + 1, partial.iter().skip(1))
        {
            let borrowed = self.borrows_callee(inner, partial, 1);
            if self.lends_through(inner, partial, borrowed) {
                let function = self.expression_mode(inner, !borrowed);
                let count = partial.len() + 1;
                return self
                    .apply_all(
                        &function,
                        &inner.ty,
                        borrowed,
                        count,
                        |emitter, index| match partial.get(index) {
                            Some(next) => (next.ty.clone(), emitter.expression(next)),
                            None => (argument.ty.clone(), value.clone()),
                        },
                    )
                    .0;
            }
        }
        let borrowed = self.borrows_callee(callee, &[], 0);
        let function = self.expression_mode(callee, !borrowed);
        self.apply_value(
            &function,
            &callee.ty,
            Some((&argument.ty, &value)),
            borrowed,
        )
        .0
    }

    fn emit_array_length(&mut self, array: &TypedExpr) -> String {
        if let TypedExprKind::Local(id) = Self::peel_ref_operand(array).kind
            && let Some(len_slot) = self.deferred_split_lengths.get(&id).cloned()
        {
            let length = self.value(format!("load i64, ptr {len_slot}"));
            self.assume_length(&length);
            return length;
        }
        if matches!(array.ty, Type::FixedArray(..)) {
            let (_, operand) = self.fixed_base(array);
            if let Some((value, frames)) = operand {
                self.release_operand(array, &value, &frames);
            }
            return fixed_length(&array.ty).to_string();
        }
        if matches!(array.ty, Type::Vec(_))
            && self.is_place(array)
            && self.ssa_place_value(array).is_none()
        {
            let slot = self.operand_place(array);
            let len_field = self.value(format!(
                "getelementptr inbounds %tz.vec, ptr {slot}, i32 0, i32 1"
            ));
            let length = self.value(format!("load i64, ptr {len_field}"));
            self.assume_length(&length);
            return length;
        }
        if let TypedExprKind::Static(id) = array.kind {
            if let Some(s) = self.module.statics.get(&id)
                && let TypedExprKind::Array(elements) = &s.value.kind
            {
                self.globals.record_static(id, self.module);
                return elements.len().to_string();
            }
            let value = self.expression_mode(array, false);
            let length = self.value(format!("extractvalue {} {value}, 1", self.ty(&array.ty)));
            self.assume_length(&length);
            return length;
        }
        let (value, frames) = self.read_operand(array);
        let length = self.value(format!("extractvalue {} {value}, 1", self.ty(&array.ty)));
        self.assume_length(&length);
        self.release_operand(array, &value, &frames);
        length
    }

    fn emit_string_length(&mut self, string: &TypedExpr) -> String {
        let mut source = string;
        while let Some(value) = frame::owned_string_identity(source, self.module) {
            source = value;
        }
        if let TypedExprKind::Local(id) = Self::peel_ref_operand(source).kind
            && let Some(vc) = self.virtual_concats.get(&id)
        {
            return vc.total_len.clone();
        }
        if let TypedExprKind::Binary(BinaryOp::Add, left, right) = &source.kind {
            let previous = std::mem::replace(&mut self.current_span, source.span);
            let length = self.concat_length(left, right);
            self.current_span = previous;
            return length;
        }
        if matches!(string.kind, TypedExprKind::Static(_)) {
            let value = self.expression_mode(string, false);
            let word = self.string_word(&string.ty, &value);
            self.assume_length(&word);
            return self.string_count(&string.ty, &word);
        }
        let (value, frames) = self.read_operand(string);
        let word = self.string_word(&string.ty, &value);
        self.assume_length(&word);
        let length = self.string_count(&string.ty, &word);
        self.release_operand(string, &value, &frames);
        length
    }

    /// Builds an array or list literal on the heap, as for `new [...]` and escaping temporaries.
    pub(in crate::llvm) fn heap_collection(&mut self, expression: &TypedExpr) -> String {
        match (&expression.kind, &expression.ty) {
            (TypedExprKind::Array(elements), Type::Array(element)) => {
                let (array, data) = self.allocate_array(element, &elements.len().to_string());
                let temporary_base = self.temporaries.len();
                let tracking = self.can_jump_out();
                for (index, value) in elements.iter().enumerate() {
                    if tracking {
                        self.temporaries.truncate(temporary_base);
                        self.remember_temporary(
                            &expression.ty,
                            &array,
                            &[Frame::ArrayPrefix {
                                data: data.clone(),
                                count: index,
                            }],
                        );
                    }
                    let value = self.expression(value);
                    let pointer = self.element_pointer(element, &data, &index.to_string());
                    self.instruction(format!("store {} {value}, ptr {pointer}", self.ty(element)));
                    if tracking {
                        self.temporaries.truncate(temporary_base + 1);
                    }
                }
                if tracking {
                    self.temporaries.truncate(temporary_base);
                }
                array
            }
            (TypedExprKind::List(elements), Type::List(element)) => {
                let length = elements.len().to_string();
                let builder = self.list_builder(element, &length);
                let temporary_base = self.temporaries.len();
                let tracking = self.can_jump_out();
                let handle = tracking.then(|| {
                    self.value(format!(
                        "insertvalue %tz.list zeroinitializer, ptr {}, 0",
                        builder.chunk
                    ))
                });
                for (index, value) in elements.iter().enumerate() {
                    if let Some(handle) = &handle {
                        self.temporaries.truncate(temporary_base);
                        self.remember_temporary(
                            &expression.ty,
                            handle,
                            &[Frame::ListPrefix {
                                chunk: builder.chunk.clone(),
                                count: index,
                            }],
                        );
                    }
                    let value = self.expression(value);
                    self.list_append(element, &builder, &index.to_string(), &value);
                    if tracking {
                        self.temporaries.truncate(temporary_base + 1);
                    }
                }
                if tracking {
                    self.temporaries.truncate(temporary_base);
                }
                self.list_finish(element, &builder, &length)
            }
            _ => unreachable!("'new' literals are array or list literals"),
        }
    }

    pub(in crate::llvm) fn packed_layout(&self, ty: &Type) -> Option<crate::check::PackedLayout> {
        match ty {
            Type::Record(id, _) => self.module.records[*id].packed.clone(),
            _ => None,
        }
    }

    pub(in crate::llvm) fn is_packed_field(&self, expression: &TypedExpr) -> bool {
        matches!(
            &expression.kind,
            TypedExprKind::Field(base, _) if self.packed_layout(&base.ty).is_some()
        )
    }

    pub(in crate::llvm) fn field_to_masked_backing(
        &mut self,
        u_bits: u16,
        width: u16,
        field_ty: &Type,
        val: &str,
    ) -> String {
        if *field_ty == Type::Bool {
            return self.value(format!("zext i1 {val} to i{u_bits}"));
        }
        let Type::Integer(ft_bits, _) = *field_ty else {
            unreachable!("packed fields hold integers or bool")
        };
        let in_u = if ft_bits == u_bits {
            val.to_owned()
        } else if ft_bits < u_bits {
            self.value(format!("zext i{ft_bits} {val} to i{u_bits}"))
        } else {
            self.value(format!("trunc i{ft_bits} {val} to i{u_bits}"))
        };
        if width == u_bits || (width == ft_bits && ft_bits <= u_bits) {
            in_u
        } else {
            let mask = crate::check::low_mask(width);
            self.value(format!("and i{u_bits} {in_u}, {mask}"))
        }
    }

    pub(in crate::llvm) fn extract_packed_field(
        &mut self,
        record_ty: &Type,
        index: usize,
        raw: &str,
        field_ty: &Type,
    ) -> String {
        let packed = self.packed_layout(record_ty).expect("packed record");
        let u_bits = packed.backing.bits();
        let pf = packed.fields[index];
        if *field_ty == Type::Bool {
            let shifted = if pf.offset == 0 {
                raw.to_owned()
            } else {
                self.value(format!("lshr i{u_bits} {raw}, {}", pf.offset))
            };
            return self.value(format!("trunc i{u_bits} {shifted} to i1"));
        }
        let Type::Integer(ft_bits, signed) = *field_ty else {
            unreachable!("packed fields hold integers or bool")
        };
        if signed {
            let left_shift = u_bits - (pf.offset + pf.width);
            let right_shift = u_bits - pf.width;
            let hi = if left_shift == 0 {
                raw.to_owned()
            } else {
                self.value(format!("shl i{u_bits} {raw}, {left_shift}"))
            };
            let signed_u = if right_shift == 0 {
                hi
            } else {
                self.value(format!("ashr i{u_bits} {hi}, {right_shift}"))
            };
            if u_bits == ft_bits {
                signed_u
            } else if u_bits > ft_bits {
                self.value(format!("trunc i{u_bits} {signed_u} to i{ft_bits}"))
            } else {
                self.value(format!("sext i{u_bits} {signed_u} to i{ft_bits}"))
            }
        } else {
            let shifted = if pf.offset == 0 {
                raw.to_owned()
            } else {
                self.value(format!("lshr i{u_bits} {raw}, {}", pf.offset))
            };
            let needs_mask = pf.width < ft_bits && pf.offset + pf.width < u_bits;
            if u_bits > ft_bits {
                let narrowed = self.value(format!("trunc i{u_bits} {shifted} to i{ft_bits}"));
                if needs_mask {
                    let mask = crate::check::low_mask(pf.width);
                    self.value(format!("and i{ft_bits} {narrowed}, {mask}"))
                } else {
                    narrowed
                }
            } else {
                let masked = if needs_mask {
                    let mask = crate::check::low_mask(pf.width);
                    self.value(format!("and i{u_bits} {shifted}, {mask}"))
                } else {
                    shifted
                };
                if u_bits < ft_bits {
                    self.value(format!("zext i{u_bits} {masked} to i{ft_bits}"))
                } else {
                    masked
                }
            }
        }
    }

    pub(in crate::llvm) fn insert_packed_field(
        &mut self,
        record_ty: &Type,
        index: usize,
        raw: &str,
        field_ty: &Type,
        val: &str,
    ) -> String {
        let packed = self.packed_layout(record_ty).expect("packed record");
        let u_bits = packed.backing.bits();
        let pf = packed.fields[index];
        let masked = self.field_to_masked_backing(u_bits, pf.width, field_ty, val);
        if pf.width == u_bits {
            return masked;
        }
        let shifted = if pf.offset == 0 {
            masked
        } else {
            self.value(format!("shl i{u_bits} {masked}, {}", pf.offset))
        };
        let clear_mask =
            (!(crate::check::low_mask(pf.width) << pf.offset)) & crate::check::low_mask(u_bits);
        let cleared = self.value(format!("and i{u_bits} {raw}, {clear_mask}"));
        self.value(format!("or i{u_bits} {cleared}, {shifted}"))
    }

    pub(in crate::llvm) fn is_place(&self, expression: &TypedExpr) -> bool {
        if self.is_packed_field(expression) {
            return false;
        }
        expression.is_place()
    }

    pub(in crate::llvm) fn place(&mut self, expression: &TypedExpr) -> String {
        let previous = std::mem::replace(&mut self.current_span, expression.span);
        let value = self.emit_place(expression);
        self.current_span = previous;
        value
    }

    pub(in crate::llvm) fn emit_place(&mut self, expression: &TypedExpr) -> String {
        match &expression.kind {
            TypedExprKind::Local(id) => match self.ssa_locals.get(id).cloned() {
                // A place that reads a local without a slot gets a copy of it: nothing writes an
                // immutable local, so the copy keeps its value.
                Some(value) => self.spill(&expression.ty, &value),
                None => self.locals[id].clone(),
            },
            TypedExprKind::Static(id) => {
                let operand = self.static_operand(*id);
                if matches!(expression.ty, Type::Array(_)) {
                    self.spill(&expression.ty, &operand)
                } else {
                    operand
                }
            }
            TypedExprKind::Dereference(value) | TypedExprKind::ReferenceOperand(value)
                if value.ty.is_descriptor_ref() =>
            {
                let view = self.expression_mode(value, false);
                self.spill(&expression.ty, &view)
            }
            TypedExprKind::Dereference(value) | TypedExprKind::ReferenceOperand(value) => {
                self.expression_mode(value, false)
            }
            TypedExprKind::Field(value, index) => {
                if let TypedExprKind::Local(id) = value.kind
                    && let Some(slots) = self.part_slots.get(&id)
                {
                    return slots[*index].clone();
                }
                let slot = self.place(value);
                let indices = self.record_gep_indices(&value.ty, *index);
                self.value(format!(
                    "getelementptr inbounds {}, ptr {slot}, {indices}",
                    self.ty(&value.ty)
                ))
            }
            TypedExprKind::UnionPayload { value, case_id } => {
                let slot = self.place(value);
                self.payload_pointer_for_case(&value.ty, &slot, *case_id)
            }
            TypedExprKind::ListTail(value, count) => {
                let slot = self.place(value);
                let list = self.value(format!("load %tz.list, ptr {slot}"));
                let length = self.value(format!("extractvalue %tz.list {list}, 1"));
                let valid = self.value(format!("icmp uge i64 {length}, {count}"));
                self.guard(&valid, TrapKind::PatternMismatch);
                let head = self.value(format!("extractvalue %tz.list {list}, 0"));
                let Type::List(element) = &value.ty else {
                    unreachable!("a list tail pattern matches a list")
                };
                let descriptor = self.list_skip(element, &head, &length, *count);
                let slot = self.slot(&value.ty);
                self.instruction(format!("store %tz.list {descriptor}, ptr {slot}"));
                slot
            }
            TypedExprKind::Index(value, index) if matches!(value.ty, Type::FixedArray(..)) => {
                let base = self.place(value);
                let position = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                    let length = fixed_length(&value.ty).to_string();
                    self.bound_value(index, &length)
                } else {
                    self.expression(index)
                };
                self.fixed_element_pointer(&value.ty, &base, index, &position)
            }
            TypedExprKind::Index(value, index) => {
                if let Some(state) = self.two_level_list.as_ref()
                    && state.by_tail_mode
                    && self.is_list_head_call_on(expression, state.list_local_id)
                {
                    return state.elem_ptr.clone();
                }
                let proven = self.ranges.index_in_bounds(value, index);
                if let Some((data, len)) = self.static_array_data(value) {
                    return self.static_indexed_pointer(
                        proven,
                        &value.ty,
                        data.as_deref(),
                        len,
                        index,
                    );
                }
                if let Some(reference) = Self::shared_array_deref(value) {
                    let array = self.expression_mode(reference, false);
                    let index = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                        let length =
                            self.value(format!("extractvalue {} {array}, 1", self.ty(&value.ty)));
                        self.bound_value(index, &length)
                    } else {
                        self.expression(index)
                    };
                    return self.indexed_pointer(proven, &value.ty, &array, &index);
                }
                if let Type::Vec(_) = &value.ty
                    && let Some(vec_value) = self.ssa_place_value(value)
                {
                    let index = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                        let length = self.value(format!("extractvalue %tz.vec {vec_value}, 1"));
                        self.bound_value(index, &length)
                    } else {
                        self.expression(index)
                    };
                    return self.indexed_pointer(proven, &value.ty, &vec_value, &index);
                }
                let slot = self.place(value);
                if let Type::Vec(element) = &value.ty {
                    return self.indexed_vec_slot(proven, element, &slot, index);
                }
                let array = self.value(format!("load {}, ptr {slot}", self.ty(&value.ty)));
                let index = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
                    let length =
                        self.value(format!("extractvalue {} {array}, 1", self.ty(&value.ty)));
                    self.bound_value(index, &length)
                } else {
                    self.expression(index)
                };
                self.indexed_pointer(proven, &value.ty, &array, &index)
            }
            _ => unreachable!("borrow checker requires an addressable place"),
        }
    }

    /// PR85: drop weight of `ty` (number of inline drop/free calls), memoized by
    /// `codegen_identity(ty)` in `Globals::drop_weights` with saturating addition.
    pub(in crate::llvm) fn drop_weight(&mut self, ty: &Type) -> usize {
        if !ty.needs_drop(&self.module.types()) {
            return 0;
        }
        let identity = codegen_identity(ty);
        if let Some(&cached) = self.globals.drop_weights.get(&identity) {
            return cached;
        }
        let weight = match ty {
            Type::Union(..) if self.module.types().recursive(ty) => 1,
            Type::String | Type::Utf8String | Type::Function(..) | Type::Once(_) | Type::Dyn(_) => {
                1
            }
            Type::Handle(_, kind) if kind.objc() || kind.interface() => 1,
            Type::Record(..)
                if ty.objc_weak_target(&self.module.types()).is_some()
                    || ty.is_objc_block(&self.module.types()) =>
            {
                1
            }
            Type::Shared(inner, _) => {
                if inner.reaches_recursive(&self.module.types()) {
                    1
                } else {
                    1usize.saturating_add(self.drop_weight(inner))
                }
            }
            Type::Vec(elem) | Type::Array(elem) | Type::List(elem) => {
                1usize.saturating_add(self.drop_weight(elem))
            }
            Type::FixedArray(elem, _) => {
                if elem.needs_drop(&self.module.types()) {
                    1usize.saturating_add(self.drop_weight(elem))
                } else {
                    0
                }
            }
            Type::Record(id, args) => {
                let fields = self.module.types().record_fields(*id, args);
                let mut total = usize::from(drop_flag(ty, self.module).is_some());
                for field in &fields {
                    total = total.saturating_add(self.drop_weight(field));
                }
                total
            }
            Type::Tuple(elements) => {
                let mut total = 0usize;
                for elem in elements {
                    total = total.saturating_add(self.drop_weight(elem));
                }
                total
            }
            Type::Union(..) => {
                let cases = self.owning_cases(ty);
                let mut total = usize::from(drop_flag(ty, self.module).is_some());
                for (_, payload) in &cases {
                    total = total.saturating_add(self.drop_weight(payload));
                }
                total
            }
            _ => 0,
        };
        self.globals.drop_weights.insert(identity, weight);
        weight
    }

    pub(in crate::llvm) fn can_outline_drop(&mut self, ty: &Type) -> bool {
        if self.drop_pending.is_some() || self.auditing {
            return false;
        }
        if self.drop_weight(ty) <= 8 {
            return false;
        }
        if let Some(root) = &self.outlined_drop_root
            && *root == codegen_identity(ty)
        {
            return false;
        }
        true
    }

    pub(in crate::llvm) fn call_drop_helper(&mut self, ty: &Type, pointer: &str) {
        let identity = codegen_identity(ty);
        let symbol = recursive::value_drop_symbol(&identity, self.module);
        self.globals.drop_helpers.insert(identity);
        self.instruction(format!("call void {symbol}(ptr {pointer})"));
    }

    pub(in crate::llvm) fn can_outline_clone(&mut self, ty: &Type) -> bool {
        if self.clone_pending.is_some() {
            return false;
        }
        if self.drop_weight(ty) <= 8 {
            return false;
        }
        if let Some(root) = &self.outlined_clone_root
            && *root == codegen_identity(ty)
        {
            return false;
        }
        true
    }

    pub(in crate::llvm) fn call_clone_helper(
        &mut self,
        ty: &Type,
        target_ptr: &str,
        src_ptr: &str,
    ) {
        let identity = codegen_identity(ty);
        let symbol = recursive::value_clone_symbol(&identity, self.module);
        self.globals.clone_helpers.insert(identity);
        self.instruction(format!(
            "call void {symbol}(ptr {target_ptr}, ptr {src_ptr})"
        ));
    }

    pub(in crate::llvm) fn drop_value(&mut self, ty: &Type, value: &str) {
        self.forget_temporary(value);
        if self.is_unowned_ssa(ty, value) {
            return;
        }
        let opaque_drop_symbol = match ty {
            Type::Record(id, args) if args.is_empty() => self.module.records[*id]
                .opaque_layout
                .as_ref()
                .and_then(|layout| layout.drop_symbol.as_deref()),
            Type::Union(id, args) if args.is_empty() => self.module.unions[*id]
                .opaque_layout
                .as_ref()
                .and_then(|layout| layout.drop_symbol.as_deref()),
            _ => None,
        };
        if let Some(symbol) = opaque_drop_symbol {
            let symbol = symbol.to_owned();
            let slot = self.spill(ty, value);
            self.intrinsics
                .insert(format!("declare hidden void @{symbol}(ptr) nounwind"));
            self.instruction(format!("call void @{symbol}(ptr {slot})"));
            return;
        }
        if self.auditing && self.owns_one_thing(ty) {
            return self.audit_empty(ty, value);
        }
        if self.can_outline_drop(ty) {
            let slot = self.spill(ty, value);
            self.call_drop_helper(ty, &slot);
            return;
        }
        let value = &self
            .user_drop(ty, value)
            .unwrap_or_else(|| value.to_owned());
        match ty {
            Type::Union(..) if self.module.types().recursive(ty) => {
                self.drop_recursive(ty, value);
            }
            Type::Function(..) | Type::Once(_) => {
                if !value.ends_with(", ptr null }") {
                    self.instruction(format!("call void @tz.closure.drop(%tz.closure {value})"));
                }
            }
            // A14: the vtable's drop slot drops the stored value and frees its data.
            Type::Dyn(_) => self.instruction(format!("call void @tz.dyn.drop(%tz.dyn {value})")),
            Type::Shared(shared, kind) => self.drop_shared(shared, *kind, value),
            Type::String | Type::Utf8String if self.uses_sso() => {
                // PM16 / PM32: skip `@tz.free` on a 1-bit check for inline SSO strings.
                let llvm = self.ty(ty);
                let word = self.value(format!("extractvalue {llvm} {value}, 1"));
                let is_inline = self.string_is_inline(&word);
                let free_blk = self.label();
                let done_blk = self.label();
                self.branch(&is_inline, &done_blk, &free_blk);
                self.begin(&free_blk);
                let pointer = self.value(format!("extractvalue {llvm} {value}, 0"));
                self.instruction(format!("call void @tz.free(ptr {pointer})"));
                self.jump(&done_blk);
                self.begin(&done_blk);
            }
            Type::String | Type::Utf8String => {
                let pointer = self.value(format!("extractvalue {} {value}, 0", self.ty(ty)));
                self.instruction(format!("call void @tz.free(ptr {pointer})"));
            }
            // M23: the box of an `ObjC.Weak`; moved-out storage holds no box.
            Type::Record(..) if ty.objc_weak_target(&self.module.types()).is_some() => {
                let word = self.value(format!("extractvalue {} {value}, 0", self.ty(ty)));
                self.objc_destroy_weak(&word);
            }
            // M04: the heap Block of an `ObjC.Block`; moved-out storage holds zero.
            Type::Record(..) if ty.is_objc_block(&self.module.types()) => {
                let word = self.value(format!("extractvalue {} {value}, 0", self.ty(ty)));
                self.objc_release_block(&word);
            }
            Type::Record(id, arguments) => {
                let fields = self.module.types().record_fields(*id, arguments);
                for (index, field) in fields.iter().enumerate() {
                    if field.needs_drop(&self.module.types()) {
                        let slot = self.field_slot(ty, index);
                        let extracted =
                            self.value(format!("extractvalue {} {value}, {slot}", self.ty(ty)));
                        self.drop_value(field, &extracted);
                    }
                }
            }
            Type::Tuple(elements) => {
                for (index, field) in elements.iter().enumerate() {
                    if field.needs_drop(&self.module.types()) {
                        let extracted =
                            self.value(format!("extractvalue {} {value}, {index}", self.ty(ty)));
                        self.drop_value(field, &extracted);
                    }
                }
            }
            Type::Union(..) => {
                let cases = self.owning_cases(ty);
                if cases.is_empty() {
                    return;
                }
                let spilled = matches!(
                    self.union_layout(ty),
                    UnionLayout::General { .. }
                        | UnionLayout::TagInPadding {
                            flat_payload: None,
                            ..
                        }
                )
                .then(|| self.spill(ty, value));
                let (labels, done) = self.case_switch(ty, value, &cases);
                for ((_, payload), label) in cases.into_iter().zip(labels) {
                    self.begin(&label);
                    let extracted = match &spilled {
                        Some(slot) => {
                            let pointer = self.payload_pointer(ty, slot);
                            self.value(format!("load {}, ptr {pointer}", self.ty(&payload)))
                        }
                        None => self.payload_value(ty, value, &payload),
                    };
                    self.drop_value(&payload, &extracted);
                    self.jump(&done);
                }
                self.begin(&done);
            }
            Type::Array(element) | Type::Vec(element) => {
                let data = self.value(format!("extractvalue {} {value}, 0", self.ty(ty)));
                if element.needs_drop(&self.module.types()) {
                    let length = self.value(format!("extractvalue {} {value}, 1", self.ty(ty)));
                    self.array_loop(&length, |emitter, index| {
                        let pointer = emitter.element_pointer(element, &data, index);
                        if emitter.can_outline_drop(element) {
                            emitter.call_drop_helper(element, &pointer);
                        } else {
                            let extracted = emitter
                                .value(format!("load {}, ptr {pointer}", emitter.ty(element)));
                            emitter.drop_value(element, &extracted);
                        }
                    });
                }
                self.instruction(format!("call void @tz.free(ptr {data})"));
            }
            // A16: the elements are inline, so only their own resources drop, in a loop.
            Type::FixedArray(element, _) if element.needs_drop(&self.module.types()) => {
                let slot = self.spill(ty, value);
                self.array_loop(&fixed_length(ty).to_string(), |emitter, index| {
                    let pointer = emitter.fixed_pointer(ty, &slot, index);
                    if emitter.can_outline_drop(element) {
                        emitter.call_drop_helper(element, &pointer);
                    } else {
                        let extracted =
                            emitter.value(format!("load {}, ptr {pointer}", emitter.ty(element)));
                        emitter.drop_value(element, &extracted);
                    }
                });
            }
            Type::List(element) => self.list_drop(element, value),
            // M01: an Objective-C object value owns one strong reference.
            Type::Handle(_, kind) if kind.objc() => self.objc_release(value),
            // W25: a COM interface value owns one strong reference, released via vtable slot 2.
            Type::Handle(_, kind) if kind.interface() => self.com_release(value),
            _ => {}
        }
    }

    /// Sets the live flag of a new Drop record or union value.
    pub(in crate::llvm) fn mark_live(&mut self, ty: &Type, value: String) -> String {
        match drop_flag(ty, self.module) {
            Some(flag) => self.value(format!("insertvalue {} {value}, i8 1, {flag}", self.ty(ty))),
            None => value,
        }
    }

    /// Calls the user drop of a live Drop record or union and returns the value whose fields
    /// drop next. Moved-out storage is zero, so its cleared flag skips the call.
    pub(in crate::llvm) fn user_drop(&mut self, ty: &Type, value: &str) -> Option<String> {
        let flag = drop_flag(ty, self.module)?;
        let llvm = self.ty(ty);
        let stored = self.value(format!("extractvalue {llvm} {value}, {flag}"));
        let live = self.value(format!("icmp ne i8 {stored}, 0"));
        let entry = self.block.clone();
        let call = self.label();
        let join = self.label();
        self.branch(&live, &call, &join);
        self.begin(&call);
        let dropped = self.call_user_drop(ty, value);
        let end = self.block.clone();
        self.jump(&join);
        self.begin(&join);
        Some(self.value(format!(
            "phi {llvm} [ {value}, %{entry} ], [ {dropped}, %{end} ]"
        )))
    }

    /// Runs `Drop.drop` on `value` in a slot and reads the value back, since `drop` takes
    /// `ref mut` and its fields drop afterwards. The drop is found by `ty`'s codegen identity
    /// (A29), since the helpers keyed by identity drop identities that `user_drops` may not hold;
    /// a `ty` without parameter conventions is its own identity, and the lookup by `ty` first
    /// saves the clone.
    pub(in crate::llvm) fn call_user_drop(&mut self, ty: &Type, value: &str) -> String {
        let module = self.module;
        let drops = &self.globals.user_drops;
        let id = match drops.get(ty) {
            Some(id) => *id,
            None => drops[&codegen_identity(ty)],
        };
        let function = &module.functions[id];
        let slot = self.spill(ty, value);
        self.instruction(format!(
            "call fastcc {} @tz.fn.{}(ptr {slot})",
            llvm_type(&function.signature.result, module),
            self.globals.function_name(id)
        ));
        self.value(format!("load {}, ptr {slot}", self.ty(ty)))
    }

    pub(in crate::llvm) fn clone_value(&mut self, ty: &Type, value: &str) -> String {
        assert!(
            !ty.has_user_drop(&self.module.types()) && !ty.is_owned_function(&self.module.types()),
            "Drop types and owned functions are never cloned"
        );
        let opaque_clone_symbol = match ty {
            Type::Record(id, args) if args.is_empty() => self.module.records[*id]
                .opaque_layout
                .as_ref()
                .and_then(|layout| layout.clone_symbol.as_deref()),
            Type::Union(id, args) if args.is_empty() => self.module.unions[*id]
                .opaque_layout
                .as_ref()
                .and_then(|layout| layout.clone_symbol.as_deref()),
            _ => None,
        };
        if let Some(symbol) = opaque_clone_symbol {
            let symbol = symbol.to_owned();
            let src = self.spill(ty, value);
            let out = self.slot(ty);
            self.intrinsics
                .insert(format!("declare hidden void @{symbol}(ptr, ptr) nounwind"));
            self.instruction(format!("call void @{symbol}(ptr {out}, ptr {src})"));
            return self.value(format!("load {}, ptr {out}", self.ty(ty)));
        }
        if self.can_outline_clone(ty) {
            let src = self.spill(ty, value);
            let out = self.slot(ty);
            self.call_clone_helper(ty, &out, &src);
            return self.value(format!("load {}, ptr {out}", self.ty(ty)));
        }
        match ty {
            Type::Union(..) if self.module.types().recursive(ty) => self.clone_recursive(ty, value),
            Type::Vec(element) => self.clone_vector(element, value),
            Type::Shared(shared, kind) => self.clone_shared(shared, *kind, value),
            Type::Once(_) => unreachable!("run-once functions cannot be cloned"),
            Type::Handle(_, HandleKind::Copy) => value.to_owned(),
            Type::Handle(
                _,
                HandleKind::Owned
                | HandleKind::Local
                | HandleKind::Main
                | HandleKind::ObjcLocal
                | HandleKind::ObjcSync
                | HandleKind::ObjcMain
                | HandleKind::Interface,
            ) => {
                unreachable!("extern handles cannot be cloned")
            }
            // A14 Phase 2: only a `Copy` dyn value has a clone slot.
            Type::Dyn(dyn_type) => {
                assert!(dyn_type.copy, "dyn values without Copy cannot be cloned");
                self.value(format!("call %tz.dyn @tz.dyn.clone(%tz.dyn {value})"))
            }
            Type::String | Type::Utf8String if self.uses_sso() => {
                // PM16 / PM32: inline SSO strings copy bitwise without allocation.
                let llvm = self.ty(ty);
                let word = self.value(format!("extractvalue {llvm} {value}, 1"));
                let is_inline = self.string_is_inline(&word);
                let entry_blk = self.block.clone();
                let heap_blk = self.label();
                let done_blk = self.label();
                self.branch(&is_inline, &done_blk, &heap_blk);
                self.begin(&heap_blk);
                let pointer = self.value(format!("extractvalue {llvm} {value}, 0"));
                let copy = self.value(format!(
                    "call {llvm} @{}.new(ptr {pointer}, i64 {word})",
                    &llvm[1..]
                ));
                let heap_end = self.block.clone();
                self.jump(&done_blk);
                self.begin(&done_blk);
                self.value(format!(
                    "phi {llvm} [ {value}, %{entry_blk} ], [ {copy}, %{heap_end} ]"
                ))
            }
            Type::String | Type::Utf8String => {
                let ty = self.ty(ty);
                let pointer = self.value(format!("extractvalue {ty} {value}, 0"));
                let length = self.value(format!("extractvalue {ty} {value}, 1"));
                self.value(format!(
                    "call {ty} @{}.new(ptr {pointer}, i64 {length})",
                    &ty[1..]
                ))
            }
            Type::Function(..) => {
                if value.ends_with(", ptr null }") {
                    value.to_owned()
                } else {
                    self.value(format!(
                        "call %tz.closure @tz.closure.clone(%tz.closure {value})"
                    ))
                }
            }
            Type::Record(id, arguments) => {
                let mut result = value.to_owned();
                let fields = self.module.types().record_fields(*id, arguments);
                for (index, field) in fields.iter().enumerate() {
                    if field.needs_drop(&self.module.types()) {
                        let slot = self.field_slot(ty, index);
                        let field_value =
                            self.value(format!("extractvalue {} {value}, {slot}", self.ty(ty)));
                        let copy = self.clone_value(field, &field_value);
                        result = self.value(format!(
                            "insertvalue {} {result}, {} {copy}, {slot}",
                            self.ty(ty),
                            self.ty(field)
                        ));
                    }
                }
                result
            }
            Type::Tuple(elements) => {
                let mut result = value.to_owned();
                for (index, field) in elements.iter().enumerate() {
                    if field.needs_drop(&self.module.types()) {
                        let extracted =
                            self.value(format!("extractvalue {} {value}, {index}", self.ty(ty)));
                        let copy = self.clone_value(field, &extracted);
                        result = self.value(format!(
                            "insertvalue {} {result}, {} {copy}, {index}",
                            self.ty(ty),
                            self.ty(field)
                        ));
                    }
                }
                result
            }
            Type::Union(..) => {
                let cases = self.owning_cases(ty);
                if cases.is_empty() {
                    return value.to_owned();
                }
                // The copy starts as the original and receives a cloned payload in place.
                let slot = self.spill(ty, value);
                let (labels, done) = self.case_switch(ty, value, &cases);
                for ((case_id, payload), label) in cases.into_iter().zip(labels) {
                    self.begin(&label);
                    let pointer = self.payload_pointer(ty, &slot);
                    let llvm = self.ty(&payload);
                    let original = self.value(format!("load {llvm}, ptr {pointer}"));
                    let copy = self.clone_value(&payload, &original);
                    self.store_preserving_padding(&payload, &copy, &pointer);
                    self.rewrite_tag_if_in_padding(ty, case_id, &slot);
                    self.jump(&done);
                }
                self.begin(&done);
                self.value(format!("load {}, ptr {slot}", self.ty(ty)))
            }
            // PR12 / PS24 (FP-D21): a plain element (a slice's `deref`, `Array.copy`, `Array.sub`)
            // moves with `llvm.memcpy`; an empty array clones with zero heap allocation.
            Type::Array(element) => {
                let data = self.value(format!("extractvalue %tz.array {value}, 0"));
                let length = self.value(format!("extractvalue %tz.array {value}, 1"));
                let empty = self.value(format!("icmp eq i64 {length}, 0"));
                let entry = self.block.clone();
                let copy = self.label();
                let done = self.label();
                self.branch(&empty, &done, &copy);
                self.begin(&copy);
                let (copied, target) = self.allocate_array(element, &length);
                self.clone_slots(element, &target, &data, &length);
                let copied_block = self.block.clone();
                self.jump(&done);
                self.begin(&done);
                self.value(format!(
                    "phi %tz.array [ zeroinitializer, %{entry} ], [ {copied}, %{copied_block} ]"
                ))
            }
            // A16: a Copy fixed-length array is an SSA value copy; owned elements clone in a loop.
            Type::FixedArray(element, _) if element.needs_drop(&self.module.types()) => {
                let source = self.spill(ty, value);
                let target = self.slot(ty);
                self.array_loop(&fixed_length(ty).to_string(), |emitter, index| {
                    let from = emitter.fixed_pointer(ty, &source, index);
                    let llvm = emitter.ty(element);
                    let original = emitter.value(format!("load {llvm}, ptr {from}"));
                    let copy = emitter.clone_value(element, &original);
                    let to = emitter.fixed_pointer(ty, &target, index);
                    emitter.instruction(format!("store {llvm} {copy}, ptr {to}"));
                });
                self.value(format!("load {}, ptr {target}", self.ty(ty)))
            }
            Type::List(element) => self.list_clone(element, value),
            _ => value.to_owned(),
        }
    }

    pub(in crate::llvm) fn allocate_array(
        &mut self,
        element: &Type,
        length: &str,
    ) -> (String, String) {
        let bytes = self.allocation_size(&self.ty(element), length);
        let empty = self.value(format!("icmp eq i64 {length}, 0"));
        let bytes = self.value(format!("select i1 {empty}, i64 1, i64 {bytes}"));
        let data = self.value(format!("call ptr @tz.alloc(i64 {bytes})"));
        let array = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {data}, 0"
        ));
        let array = self.value(format!("insertvalue %tz.array {array}, i64 {length}, 1"));
        (array, data)
    }

    /// PR13: lowers a constant-filled `NewArray` (`Array.zero_create` / `new [T](n, \_ -> const)`)
    /// directly to `@tz.calloc` (all-bits-zero) or `@tz.alloc` + `@llvm.memset` (uniform non-zero
    /// byte), preserving the `length < 0`/overflow guard and `length == 0` 1-byte non-null contract.
    fn allocate_filled_array(&mut self, element: &Type, length: &str, fill: Option<u8>) -> String {
        let ty = self.ty(element);
        let raw_bytes = self.allocation_size(&ty, length);
        let empty = self.value(format!("icmp eq i64 {length}, 0"));
        let alloc_bytes = self.value(format!("select i1 {empty}, i64 1, i64 {raw_bytes}"));
        let data = match fill {
            None | Some(0) => self.value(format!("call ptr @tz.calloc(i64 {alloc_bytes})")),
            Some(byte) => {
                let data = self.value(format!("call ptr @tz.alloc(i64 {alloc_bytes})"));
                self.memset_bytes(&data, &byte.to_string(), &raw_bytes);
                data
            }
        };
        let array = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {data}, 0"
        ));
        self.value(format!("insertvalue %tz.array {array}, i64 {length}, 1"))
    }

    /// PM34: lowers `new [T](n, \i -> src[i])` and `new [T](n, \i -> src[base + i])` (for plain
    /// `!needs_drop` `Copy` elements where `src` is an `Array`, slice, `FixedArray`, or `Vec`, and
    /// `base` is side-effect-free) to a single bounds check plus `@llvm.memcpy`.
    fn try_slice_copy_array_init(
        &mut self,
        element: &Type,
        length: &str,
        initializer: &TypedExpr,
    ) -> Option<String> {
        if !self.plain_element(element) {
            return None;
        }
        let mut init = initializer;
        while let TypedExprKind::Cast(inner) = &init.kind {
            if inner.ty.function_purity().is_some() && init.ty.function_purity().is_some() {
                init = inner;
            } else {
                break;
            }
        }
        let (fn_id, captures): (usize, &[TypedExpr]) = match &init.kind {
            TypedExprKind::Closure(id, captures) => (*id, captures.as_slice()),
            TypedExprKind::Function(FunctionRef::User(id)) => (*id, &[]),
            _ => return None,
        };
        let function = &self.module.functions[fn_id];
        if function.capture_count != captures.len()
            || function.parameters.len() != function.capture_count + 1
            || captures.len() > 2
        {
            return None;
        }
        let cap_params = &function.parameters[..function.capture_count];
        let index_param = function.parameters.last()?.id;
        let body = Self::unwrap_wildcard_body(&function.body);
        let TypedExprKind::Index(src_in_body, idx_in_body) = &body.kind else {
            return None;
        };
        let src_elem = match &src_in_body.ty {
            Type::Array(el) | Type::Vec(el) | Type::FixedArray(el, _) => el.as_ref(),
            _ => return None,
        };
        if src_elem != element {
            return None;
        }

        enum SourceKind {
            Static(usize),
            Capture(usize),
        }
        enum BaseKind {
            Zero,
            Const(i64),
            Capture(usize),
        }

        let mut src_core = src_in_body.as_ref();
        while let TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner) = &src_core.kind
        {
            src_core = inner;
        }
        let source_kind = match &src_core.kind {
            TypedExprKind::Static(id) => SourceKind::Static(*id),
            TypedExprKind::Local(id) => {
                let idx = cap_params.iter().position(|p| p.id == *id)?;
                let cap_ty = &captures[idx].ty;
                let ok_ty = match cap_ty {
                    Type::Array(el) | Type::Vec(el) | Type::FixedArray(el, _) => {
                        el.as_ref() == element
                    }
                    Type::Reference(inner, _) => match inner.as_ref() {
                        Type::Array(el) | Type::Vec(el) | Type::FixedArray(el, _) => {
                            el.as_ref() == element
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if !ok_ty {
                    return None;
                }
                SourceKind::Capture(idx)
            }
            _ => return None,
        };

        let parse_base_expr = |expr: &TypedExpr| -> Option<BaseKind> {
            match &expr.kind {
                TypedExprKind::Int(v) if expr.ty == Type::I64 => {
                    i64::try_from(*v).ok().map(BaseKind::Const)
                }
                TypedExprKind::Unary(UnaryOp::Negate, inner) if expr.ty == Type::I64 => {
                    if let TypedExprKind::Int(v) = inner.kind {
                        i64::try_from(v)
                            .ok()
                            .and_then(i64::checked_neg)
                            .map(BaseKind::Const)
                    } else {
                        None
                    }
                }
                TypedExprKind::Local(id) if expr.ty == Type::I64 => {
                    let idx = cap_params.iter().position(|p| p.id == *id)?;
                    if captures[idx].ty == Type::I64 && self.is_pure_read_expr(&captures[idx]) {
                        Some(BaseKind::Capture(idx))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };

        let base_kind = match &idx_in_body.kind {
            TypedExprKind::Local(id) if *id == index_param => BaseKind::Zero,
            _ => {
                let (BinaryOp::Add, left, right, _) =
                    call_specialization::binary_operation(idx_in_body, self.module)?
                else {
                    return None;
                };
                if matches!(right.kind, TypedExprKind::Local(id) if id == index_param) {
                    parse_base_expr(left)?
                } else if matches!(left.kind, TypedExprKind::Local(id) if id == index_param) {
                    parse_base_expr(right)?
                } else {
                    return None;
                }
            }
        };

        // Ensure every capture is accounted for so no side-effecting or owned capture is skipped.
        let mut used_caps = [false; 2];
        if let SourceKind::Capture(i) = source_kind {
            used_caps[i] = true;
        }
        if let BaseKind::Capture(i) = base_kind {
            if used_caps[i] {
                return None;
            }
            used_caps[i] = true;
        }
        if (0..captures.len()).any(|i| !used_caps[i]) {
            return None;
        }

        // Evaluate captures in left-to-right order matching normal closure capture evaluation.
        let mut cleanup: Vec<(Type, String, Vec<Frame>)> = Vec::new();
        let mut src_data_len: Option<(String, String)> = None;
        let mut base_val: Option<String> = match base_kind {
            BaseKind::Zero => None,
            BaseKind::Const(0) => None,
            BaseKind::Const(k) => Some(k.to_string()),
            BaseKind::Capture(_) => None,
        };

        if let SourceKind::Static(static_id) = source_kind {
            let static_expr = TypedExpr {
                kind: TypedExprKind::Static(static_id),
                ty: src_in_body.ty.clone(),
                span: src_in_body.span,
            };
            let (data, len) = self.static_array_data(&static_expr)?;
            src_data_len = Some((data.unwrap_or_else(|| "null".into()), len.to_string()));
        }

        for (index, cap) in captures.iter().enumerate() {
            if matches!(source_kind, SourceKind::Capture(i) if i == index) {
                let (data, len) = match &cap.ty {
                    Type::FixedArray(..) => {
                        let (base_ptr, operand) = self.fixed_base(cap);
                        if let Some((val, frames)) = operand {
                            cleanup.push((cap.ty.clone(), val, frames));
                        }
                        (base_ptr, fixed_length(&cap.ty).to_string())
                    }
                    Type::Reference(inner, _) if matches!(inner.as_ref(), Type::FixedArray(..)) => {
                        let ptr = self.expression(cap);
                        (ptr, fixed_length(inner).to_string())
                    }
                    Type::Reference(inner, _) if matches!(inner.as_ref(), Type::Vec(_)) => {
                        let ptr = self.expression(cap);
                        let data_field = self.value(format!(
                            "getelementptr inbounds %tz.vec, ptr {ptr}, i32 0, i32 0"
                        ));
                        let data = self.value(format!("load ptr, ptr {data_field}"));
                        let len_field = self.value(format!(
                            "getelementptr inbounds %tz.vec, ptr {ptr}, i32 0, i32 1"
                        ));
                        let len = self.value(format!("load i64, ptr {len_field}"));
                        self.assume_length(&len);
                        (data, len)
                    }
                    Type::Reference(..) if cap.ty.slice_element().is_some() => {
                        let view = self.expression(cap);
                        let data = self.value(format!("extractvalue %tz.array {view}, 0"));
                        let len = self.value(format!("extractvalue %tz.array {view}, 1"));
                        self.assume_length(&len);
                        (data, len)
                    }
                    Type::Array(_) | Type::Vec(_) => {
                        let types = self.module.types();
                        let borrow_in_place = cap.ty.is_copy(&types)
                            && cap.ty.needs_drop(&types)
                            && !cap.ty.has_user_drop(&types)
                            && self.is_place(cap)
                            && drop_plan::copies_on_take(
                                cap,
                                &types,
                                &self.single_use,
                                &self.last_uses,
                                &self.borrowed_locals,
                            )
                            && call_specialization::field_root(cap).is_some_and(|(root_id, _)| {
                                !self.mutated_locals.contains(&root_id)
                            });
                        let val = if borrow_in_place {
                            self.expression_mode(cap, false)
                        } else {
                            let (val, frames) = self.take_operand(cap);
                            if cap.ty.needs_drop(&types) {
                                cleanup.push((cap.ty.clone(), val.clone(), frames));
                            }
                            val
                        };
                        let llvm_ty = self.ty(&cap.ty);
                        let data = self.value(format!("extractvalue {llvm_ty} {val}, 0"));
                        let len = self.value(format!("extractvalue {llvm_ty} {val}, 1"));
                        self.assume_length(&len);
                        (data, len)
                    }
                    _ => unreachable!("source capture type already verified"),
                };
                src_data_len = Some((data, len));
            } else if matches!(base_kind, BaseKind::Capture(i) if i == index) {
                base_val = Some(self.expression(cap));
            }
        }

        let (src_data, src_len) = src_data_len?;

        // 1. Allocate target array first (`TrapKind::AllocationSize` + `@tz.alloc`), matching
        //    ordinary `NewArray` evaluation order so OOM traps before initializer bounds traps.
        let (array, data) = self.allocate_array(element, length);
        let empty = self.value(format!("icmp eq i64 {length}, 0"));

        // 2. Single upfront bounds check (`TrapKind::BoundsCheck`) preserving `length == 0` no-op.
        if let Some(base) = &base_val {
            let base_ok = self.value(format!("icmp ule i64 {base}, {src_len}"));
            let remaining = self.value(format!("sub i64 {src_len}, {base}"));
            let len_ok = self.value(format!("icmp ule i64 {length}, {remaining}"));
            let range_ok = self.value(format!("and i1 {base_ok}, {len_ok}"));
            let valid = self.value(format!("or i1 {empty}, {range_ok}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        } else {
            let valid = self.value(format!("icmp ule i64 {length}, {src_len}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        }

        // 3. Copy elements via `@llvm.memcpy` only when `length != 0` so an OOB `base` with
        //    `length == 0` never produces an out-of-bounds `getelementptr inbounds`.
        let non_empty = self.value(format!("icmp ne i64 {length}, 0"));
        let copy_label = self.label();
        let done_label = self.label();
        self.branch(&non_empty, &copy_label, &done_label);
        self.begin(&copy_label);
        let src_ptr = match &base_val {
            Some(base) => self.element_pointer(element, &src_data, base),
            None => src_data,
        };
        self.vector_copy_slots(element, &data, &src_ptr, length, false);
        self.jump(&done_label);
        self.begin(&done_label);

        for (ty, value, frames) in cleanup.into_iter().rev() {
            self.drop_framed(&ty, &value, &frames);
        }

        Some(array)
    }

    /// Builds the map of immutable `let alias = ref xs` shared-borrow aliases visible in `self`.
    fn collect_inplace_borrow_aliases(&self) -> BTreeMap<usize, (usize, Type, usize)> {
        let mut out = BTreeMap::new();
        for (&alias_id, init) in &self.immutable_inits {
            if let TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner) =
                &init.kind
                && let TypedExprKind::Local(root_id) = inner.kind
                && let Type::Array(elem) = &inner.ty
            {
                out.insert(alias_id, (root_id, elem.as_ref().clone(), 0));
            }
        }
        out
    }

    /// PS09 (FP-D17): steals the buffer of a last-used owned array `xs` when a fused exact-size
    /// `Vec.with_cap` builder (`xs |> Array.map f |> Array.map g`) overwrites `xs` in place with
    /// matching element size & alignment (non-drop elements), producing 0 heap allocations.
    fn try_emit_inplace_vec_builder(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
        bind_index: usize,
    ) -> Option<String> {
        let result = block_result?;
        let aliases = self.collect_inplace_borrow_aliases();
        let (src_id, src_elem, dst_elem, _) = last_use::match_inplace_vec_builder_in_block(
            bindings,
            result,
            bind_index,
            self.module,
            &aliases,
        )?;
        let init_span = bindings[bind_index].1.span;
        if self.borrowed_locals.contains(&src_id)
            || self.readonly_byval_locals.contains(&src_id)
            || self.borrowed_field_paths.contains_key(&src_id)
            || self.ssa_locals.contains_key(&src_id)
            || !self.last_uses.borrows_last_at(init_span, src_id)
        {
            return None;
        }
        let src_slot = self.locals.get(&src_id)?.clone();
        if self.unowned_slots.contains(&src_slot) || self.frame_slots.contains_key(&src_slot) {
            return None;
        }
        let types = self.module.types();
        if src_elem.needs_drop(&types) || dst_elem.needs_drop(&types) {
            return None;
        }
        let wasm32 = self.globals.wasm && !self.globals.memory64;
        let (src_size, src_align) = target_storage_layout(&src_elem, self.module, wasm32);
        let (dst_size, dst_align) = target_storage_layout(&dst_elem, self.module, wasm32);
        if src_size == 0 || src_size != dst_size || src_align != dst_align {
            return None;
        }
        // Steal `%arr` from `src_slot`, zero `src_slot` so outer scope drop is a no-op, and
        // redirect `self.locals[&src_id]` to a non-owning view slot so `xs[i]` reads inside the
        // following `ForRange` loop still read from the stolen buffer.
        let arr = self.value(format!("load %tz.array, ptr {src_slot}"));
        self.instruction(format!("store %tz.array zeroinitializer, ptr {src_slot}"));
        self.make_dynamic(src_id);
        if self.try_targets.is_empty() {
            self.moved_slots.insert(src_slot);
        }
        let view_slot = self.slot(&Type::Array(Box::new(src_elem)));
        self.instruction(format!("store %tz.array {arr}, ptr {view_slot}"));
        self.locals.insert(src_id, view_slot.clone());
        self.unowned_slots.insert(view_slot);

        let data = self.value(format!("extractvalue %tz.array {arr}, 0"));
        let len = self.value(format!("extractvalue %tz.array {arr}, 1"));
        self.assume_length(&len);
        let vec = self.value(format!(
            "insertvalue %tz.vec zeroinitializer, ptr {data}, 0"
        ));
        let vec = self.value(format!("insertvalue %tz.vec {vec}, i64 0, 1"));
        Some(self.value(format!("insertvalue %tz.vec {vec}, i64 {len}, 2")))
    }

    /// PS09 (FP-D17 / FP-F12): reuses the buffer of a last-used owned array `xs: [A]` in place
    /// when `new [B](xs.length, \i -> ... xs[i] ...)` has identical element size & alignment
    /// (`size > 0`), eliminating heap allocation and element clones on `own [i64]` / `own [string]`
    /// / `own [A] -> [B]` maps. Inside a `try` block, a split-range unwind handler drops `[0..i)`
    /// as `B`, drops `(i..len)` as `A`, frees the stolen buffer once, and re-raises.
    fn try_emit_inplace_new_array(
        &mut self,
        expression: &TypedExpr,
        dst_elem: &Type,
        length: &TypedExpr,
        initializer: &TypedExpr,
    ) -> Option<String> {
        let aliases = self.collect_inplace_borrow_aliases();
        let (info, _) = last_use::new_array_inplace_source_with_aliases(
            length,
            initializer,
            self.module,
            &aliases,
        )?;
        if self.borrowed_locals.contains(&info.src_id)
            || self.readonly_byval_locals.contains(&info.src_id)
            || self.borrowed_field_paths.contains_key(&info.src_id)
            || self.ssa_locals.contains_key(&info.src_id)
            || !self.last_uses.borrows_last_at(expression.span, info.src_id)
        {
            return None;
        }
        let src_slot = self.locals.get(&info.src_id)?.clone();
        if self.unowned_slots.contains(&src_slot) || self.frame_slots.contains_key(&src_slot) {
            return None;
        }
        let wasm32 = self.globals.wasm && !self.globals.memory64;
        let (src_size, src_align) = target_storage_layout(&info.src_elem, self.module, wasm32);
        let (dst_size, dst_align) = target_storage_layout(dst_elem, self.module, wasm32);
        if src_size == 0 || src_size != dst_size || src_align != dst_align {
            return None;
        }
        let types = self.module.types();
        let src_needs_drop = info.src_elem.needs_drop(&types);
        let dst_needs_drop = dst_elem.needs_drop(&types);

        // Fast path A: identity map `new [A](xs.length, \i -> xs[i])` on the exact same type
        // steals `xs`'s buffer directly in O(1) with 0 allocations and 0 element copies.
        let TypedExprKind::Closure(_, caps) = &initializer.kind else {
            return None;
        };
        if info.is_identity && info.src_elem == *dst_elem && caps.len() == 1 {
            let arr = self.value(format!("load %tz.array, ptr {src_slot}"));
            self.instruction(format!("store %tz.array zeroinitializer, ptr {src_slot}"));
            self.make_dynamic(info.src_id);
            if self.try_targets.is_empty() {
                self.moved_slots.insert(src_slot);
            }
            return Some(arr);
        }

        // Fast path B: single by-value read of a drop-bearing source element (e.g. `own [string]`,
        // `own [A] -> [B]` with `Drop`): inline `func.body` so `old = load A, ptr data[i]` moves
        // out of slot `i` into a lexical local with 0 clones and exact split-range unwind cleanup.
        let func = &self.module.functions[info.fn_id];
        if info.single_by_value_read
            && src_needs_drop
            && !func.owned_captures
            && !Self::expr_contains_return(&func.body)
        {
            return self.emit_inplace_new_array_inline_move(
                &info,
                dst_elem,
                &src_slot,
                caps,
                src_needs_drop,
                dst_needs_drop,
            );
        }

        // General path: call the specialized initializer directly while overwriting `data[i]`
        // in place (dropping `old_a` when `src_needs_drop`, with split-range unwind inside `try`).
        let direct = self.prepare_known_call(initializer, 1)?;
        let arr = direct.captures[info.src_cap_idx].clone();
        self.instruction(format!("store %tz.array zeroinitializer, ptr {src_slot}"));
        self.make_dynamic(info.src_id);
        let len = self.value(format!("extractvalue %tz.array {arr}, 1"));
        self.assume_length(&len);
        let data = self.value(format!("extractvalue %tz.array {arr}, 0"));

        let unwind = (!self.try_targets.is_empty()).then(|| {
            let written_slot = self.slot(&Type::I64);
            let consumed_slot = self.slot(&Type::I64);
            let exc_slot = self.slot(&Type::Integer(32, true));
            let cleanup_label = self.label();
            let done_label = self.label();
            self.instruction(format!("store i64 0, ptr {written_slot}"));
            self.instruction(format!("store i64 0, ptr {consumed_slot}"));
            self.try_targets.push(TryTarget {
                handler: cleanup_label.clone(),
                slot: exc_slot.clone(),
                scope_base: self.scopes.len(),
                temporary_base: self.temporaries.len(),
            });
            (
                written_slot,
                consumed_slot,
                exc_slot,
                cleanup_label,
                done_label,
            )
        });

        let src_elem = info.src_elem.clone();
        self.array_loop(&len, |emitter, index| {
            let val = emitter.emit_borrowed_call(&direct, &[index.to_owned()]);
            if src_needs_drop {
                if let Some((_, consumed_slot, _, _, _)) = &unwind {
                    let next_i = emitter.value(format!("add nuw i64 {index}, 1"));
                    emitter.instruction(format!("store i64 {next_i}, ptr {consumed_slot}"));
                }
                let src_ptr = emitter.element_pointer(&src_elem, &data, index);
                let old_a = emitter.value(format!("load {}, ptr {src_ptr}", emitter.ty(&src_elem)));
                emitter.drop_value(&src_elem, &old_a);
            }
            let dst_ptr = emitter.element_pointer(dst_elem, &data, index);
            emitter.instruction(format!(
                "store {} {val}, ptr {dst_ptr}",
                emitter.ty(dst_elem)
            ));
            if let Some((written_slot, consumed_slot, _, _, _)) = &unwind {
                let next_i = emitter.value(format!("add nuw i64 {index}, 1"));
                emitter.instruction(format!("store i64 {next_i}, ptr {written_slot}"));
                if !src_needs_drop {
                    emitter.instruction(format!("store i64 {next_i}, ptr {consumed_slot}"));
                }
            }
        });

        if let Some((written_slot, consumed_slot, exc_slot, cleanup_label, done_label)) = unwind {
            self.try_targets.pop();
            self.jump(&done_label);
            self.begin(&cleanup_label);
            self.emit_inplace_split_cleanup(
                &data,
                &len,
                &src_elem,
                dst_elem,
                src_needs_drop,
                dst_needs_drop,
                &written_slot,
                &consumed_slot,
            );
            self.finish_borrowed_call(&direct);
            let code = self.value(format!("load i32, ptr {exc_slot}"));
            self.raise(&code);
            self.begin(&done_label);
        }
        if self.try_targets.is_empty() {
            self.moved_slots.insert(src_slot);
        }
        self.finish_borrowed_call(&direct);
        Some(arr)
    }

    fn emit_inplace_new_array_inline_move(
        &mut self,
        info: &last_use::InplaceNewArrayInfo,
        dst_elem: &Type,
        src_slot: &str,
        caps: &[TypedExpr],
        src_needs_drop: bool,
        dst_needs_drop: bool,
    ) -> Option<String> {
        let func = &self.module.functions[info.fn_id];
        // Evaluate non-source captures BEFORE stealing `src_slot` so any pre-loop trap drops
        // `src_slot` intact.
        let mut other_caps: Vec<(usize, Type, String)> = Vec::new();
        let mut other_cleanup: Vec<(Type, String, Vec<Frame>)> = Vec::new();
        for (idx, cap) in caps.iter().enumerate() {
            if idx == info.src_cap_idx {
                continue;
            }
            let (val, frames) = self.take_operand(cap);
            if cap.ty.needs_drop(&self.module.types()) {
                other_cleanup.push((cap.ty.clone(), val.clone(), frames));
            }
            other_caps.push((idx, cap.ty.clone(), val));
        }

        // Steal `src_slot` into `%arr` and zero `src_slot`.
        let arr = self.value(format!("load %tz.array, ptr {src_slot}"));
        self.instruction(format!("store %tz.array zeroinitializer, ptr {src_slot}"));
        self.make_dynamic(info.src_id);
        if self.try_targets.is_empty() {
            self.moved_slots.insert(src_slot.to_owned());
        }
        let len = self.value(format!("extractvalue %tz.array {arr}, 1"));
        self.assume_length(&len);
        let data = self.value(format!("extractvalue %tz.array {arr}, 0"));

        // Freshen `func`'s local IDs above all IDs currently in `self` so zero collisions occur.
        let mut next_id = self
            .locals
            .keys()
            .chain(self.ssa_locals.keys())
            .chain(self.mutated_locals.iter())
            .copied()
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
        let mut fresh_params = Vec::with_capacity(func.parameters.len());
        for p in &func.parameters {
            let nid = next_id;
            next_id += 1;
            remap.insert(p.id, nid);
            let mut fp = p.clone();
            fp.id = nid;
            fresh_params.push(fp);
        }
        let src_param_id = fresh_params[info.src_cap_idx].id;
        let idx_param = fresh_params[caps.len()].clone();
        let elem_id = next_id;
        next_id += 1;
        let elem_local = crate::check::Local {
            id: elem_id,
            ty: info.src_elem.clone(),
            name: "$inplace_elem".into(),
            mutable: false,
            span: func.body.span,
            provenance: crate::syntax::Provenance::Generated,
        };
        let mut inline_body = func.body.clone();
        Self::remap_inline_expr_locals(&mut inline_body, &mut remap, &mut next_id);
        Self::replace_inplace_index_with_local(
            &mut inline_body,
            src_param_id,
            idx_param.id,
            elem_id,
            &info.src_elem,
        );

        // Build a synthetic `CheckedFunction` whose `other_caps` sit in `parameters[..capture_count]`
        // with `owned_captures = true` (so `LastUses` keeps them read-only across iterations) while
        // `elem_local` sits after `capture_count` (moveable with 0 clones).
        let mut synth_params = Vec::with_capacity(other_caps.len() + 2);
        for (idx, _, _) in &other_caps {
            synth_params.push(fresh_params[*idx].clone());
        }
        synth_params.push(idx_param.clone());
        synth_params.push(elem_local.clone());
        let mut synth_fn = func.clone();
        synth_fn.parameters = synth_params;
        synth_fn.capture_count = other_caps.len();
        synth_fn.owned_captures = true;
        synth_fn.body = inline_body.clone();

        let inline_last_uses = last_use::LastUses::analyze(&synth_fn, self.module, false);
        let inline_single_use = Self::collect_single_use_locals(&synth_fn);
        let inline_mutated = call_specialization::mutated_locals(&synth_fn);

        // Bind `other_caps` as read-only borrowed locals for the duration of the loop.
        let mut bound_other_ids = Vec::with_capacity(other_caps.len());
        for (idx, ty, val) in &other_caps {
            let p_id = fresh_params[*idx].id;
            let slot = self.slot(ty);
            self.instruction(format!("store {} {val}, ptr {slot}", self.ty(ty)));
            self.locals.insert(p_id, slot);
            self.borrowed_locals.insert(p_id);
            bound_other_ids.push(p_id);
        }

        let unwind = (!self.try_targets.is_empty()).then(|| {
            let written_slot = self.slot(&Type::I64);
            let consumed_slot = self.slot(&Type::I64);
            let exc_slot = self.slot(&Type::Integer(32, true));
            let cleanup_label = self.label();
            let done_label = self.label();
            self.instruction(format!("store i64 0, ptr {written_slot}"));
            self.instruction(format!("store i64 0, ptr {consumed_slot}"));
            self.try_targets.push(TryTarget {
                handler: cleanup_label.clone(),
                slot: exc_slot.clone(),
                scope_base: self.scopes.len(),
                temporary_base: self.temporaries.len(),
            });
            (
                written_slot,
                consumed_slot,
                exc_slot,
                cleanup_label,
                done_label,
            )
        });

        let src_elem = info.src_elem.clone();
        let saved_last_uses = std::mem::replace(&mut self.last_uses, inline_last_uses);
        let saved_single_use = std::mem::replace(&mut self.single_use, inline_single_use);
        let mut added_mutated = Vec::new();
        for id in inline_mutated {
            if self.mutated_locals.insert(id) {
                added_mutated.push(id);
            }
        }

        self.array_loop(&len, |emitter, index| {
            let elem_ptr = emitter.element_pointer(&src_elem, &data, index);
            let old_a = emitter.value(format!("load {}, ptr {elem_ptr}", emitter.ty(&src_elem)));
            if let Some((_, consumed_slot, _, _, _)) = &unwind {
                let next_i = emitter.value(format!("add nuw i64 {index}, 1"));
                emitter.instruction(format!("store i64 {next_i}, ptr {consumed_slot}"));
            }
            emitter.scopes.push(Vec::new());
            let elem_slot = emitter.slot(&src_elem);
            emitter.instruction(format!(
                "store {} {old_a}, ptr {elem_slot}",
                emitter.ty(&src_elem)
            ));
            emitter.locals.insert(elem_id, elem_slot.clone());
            emitter.own_slot(elem_id, elem_slot, &src_elem);
            emitter.ssa_locals.insert(idx_param.id, index.to_owned());

            let val = emitter.expression(&inline_body);

            emitter.ssa_locals.remove(&idx_param.id);
            emitter.locals.remove(&elem_id);
            let scope = emitter.scopes.pop().unwrap();
            emitter.drop_scope(&scope);

            let dst_ptr = emitter.element_pointer(dst_elem, &data, index);
            emitter.instruction(format!(
                "store {} {val}, ptr {dst_ptr}",
                emitter.ty(dst_elem)
            ));
            if let Some((written_slot, _, _, _, _)) = &unwind {
                let next_i = emitter.value(format!("add nuw i64 {index}, 1"));
                emitter.instruction(format!("store i64 {next_i}, ptr {written_slot}"));
            }
        });

        self.last_uses = saved_last_uses;
        self.single_use = saved_single_use;
        for id in added_mutated {
            self.mutated_locals.remove(&id);
        }
        for p_id in bound_other_ids {
            self.locals.remove(&p_id);
            self.borrowed_locals.remove(&p_id);
        }

        if let Some((written_slot, consumed_slot, exc_slot, cleanup_label, done_label)) = unwind {
            self.try_targets.pop();
            self.jump(&done_label);
            self.begin(&cleanup_label);
            self.emit_inplace_split_cleanup(
                &data,
                &len,
                &src_elem,
                dst_elem,
                src_needs_drop,
                dst_needs_drop,
                &written_slot,
                &consumed_slot,
            );
            for (ty, value, frames) in other_cleanup.iter().rev() {
                self.drop_framed(ty, value, frames);
            }
            let code = self.value(format!("load i32, ptr {exc_slot}"));
            self.raise(&code);
            self.begin(&done_label);
        }
        for (ty, value, frames) in other_cleanup.into_iter().rev() {
            self.drop_framed(&ty, &value, &frames);
        }
        if self.try_targets.is_empty() {
            self.moved_slots.insert(src_slot.to_owned());
        }
        Some(arr)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_inplace_split_cleanup(
        &mut self,
        data: &str,
        len: &str,
        src_elem: &Type,
        dst_elem: &Type,
        src_needs_drop: bool,
        dst_needs_drop: bool,
        written_slot: &str,
        consumed_slot: &str,
    ) {
        // 1. Drop transformed prefix `[0 .. written)` as `dst_elem`.
        if dst_needs_drop {
            let written = self.value(format!("load i64, ptr {written_slot}"));
            self.array_loop(&written, |emitter, idx| {
                let ptr = emitter.element_pointer(dst_elem, data, idx);
                let val = emitter.value(format!("load {}, ptr {ptr}", emitter.ty(dst_elem)));
                emitter.drop_value(dst_elem, &val);
            });
        }
        // 2. Drop unconsumed suffix `[consumed .. len)` as `src_elem`.
        if src_needs_drop {
            let consumed = self.value(format!("load i64, ptr {consumed_slot}"));
            let remaining = self.value(format!("sub i64 {len}, {consumed}"));
            let has_rem = self.value(format!("icmp sgt i64 {remaining}, 0"));
            let rem_blk = self.label();
            let after_rem = self.label();
            self.branch(&has_rem, &rem_blk, &after_rem);
            self.begin(&rem_blk);
            self.array_loop(&remaining, |emitter, offset| {
                let idx = emitter.value(format!("add nuw i64 {consumed}, {offset}"));
                let ptr = emitter.element_pointer(src_elem, data, &idx);
                let val = emitter.value(format!("load {}, ptr {ptr}", emitter.ty(src_elem)));
                emitter.drop_value(src_elem, &val);
            });
            self.jump(&after_rem);
            self.begin(&after_rem);
        }
        // 3. Free the stolen buffer once.
        self.instruction(format!("call void @tz.free(ptr {data})"));
    }

    pub(super) fn expr_contains_return(expr: &TypedExpr) -> bool {
        match &expr.kind {
            TypedExprKind::Return(_) => true,
            TypedExprKind::Lambda(_) => false,
            _ => expr.children().into_iter().any(Self::expr_contains_return),
        }
    }

    fn remap_inline_expr_locals(
        expr: &mut TypedExpr,
        remap: &mut BTreeMap<usize, usize>,
        next_id: &mut usize,
    ) {
        match &mut expr.kind {
            TypedExprKind::Local(id) => {
                if let Some(&mapped) = remap.get(id) {
                    *id = mapped;
                }
            }
            TypedExprKind::Block { bindings, result } => {
                let mut saved = Vec::new();
                for (l, init) in bindings {
                    Self::remap_inline_expr_locals(init, remap, next_id);
                    let nid = *next_id;
                    *next_id += 1;
                    saved.push((l.id, remap.insert(l.id, nid)));
                    l.id = nid;
                }
                Self::remap_inline_expr_locals(result, remap, next_id);
                for (orig, prev) in saved.into_iter().rev() {
                    if let Some(p) = prev {
                        remap.insert(orig, p);
                    } else {
                        remap.remove(&orig);
                    }
                }
            }
            TypedExprKind::ForEach(fe) => {
                Self::remap_inline_expr_locals(&mut fe.source, remap, next_id);
                let oid = *next_id;
                *next_id += 1;
                let lid = *next_id;
                *next_id += 1;
                let prev_o = remap.insert(fe.owner.id, oid);
                let prev_l = remap.insert(fe.local.id, lid);
                let orig_o = fe.owner.id;
                let orig_l = fe.local.id;
                fe.owner.id = oid;
                fe.local.id = lid;
                Self::remap_inline_expr_locals(&mut fe.body, remap, next_id);
                if let Some(p) = prev_l {
                    remap.insert(orig_l, p);
                } else {
                    remap.remove(&orig_l);
                }
                if let Some(p) = prev_o {
                    remap.insert(orig_o, p);
                } else {
                    remap.remove(&orig_o);
                }
            }
            TypedExprKind::ForRange(fr) => {
                Self::remap_inline_expr_locals(&mut fr.start, remap, next_id);
                Self::remap_inline_expr_locals(&mut fr.step, remap, next_id);
                Self::remap_inline_expr_locals(&mut fr.finish, remap, next_id);
                let lid = *next_id;
                *next_id += 1;
                let orig_l = fr.local.id;
                let prev_l = remap.insert(orig_l, lid);
                fr.local.id = lid;
                Self::remap_inline_expr_locals(&mut fr.body, remap, next_id);
                if let Some(p) = prev_l {
                    remap.insert(orig_l, p);
                } else {
                    remap.remove(&orig_l);
                }
            }
            TypedExprKind::Match(m) => {
                Self::remap_inline_expr_locals(&mut m.value, remap, next_id);
                let mid = *next_id;
                *next_id += 1;
                let orig_m = m.local.id;
                let prev_m = remap.insert(orig_m, mid);
                m.local.id = mid;
                for arm in &mut m.arms {
                    let mut saved = Vec::new();
                    let mut arm_bound: BTreeMap<usize, usize> = BTreeMap::new();
                    for alt in &mut arm.alternatives {
                        for step in &mut alt.steps {
                            match step {
                                crate::check::PatternStep::Test(e) => {
                                    Self::remap_inline_expr_locals(e, remap, next_id);
                                }
                                crate::check::PatternStep::Bind(l, e) => {
                                    Self::remap_inline_expr_locals(e, remap, next_id);
                                    let nid = *arm_bound.entry(l.id).or_insert_with(|| {
                                        let id = *next_id;
                                        *next_id += 1;
                                        saved.push((l.id, remap.insert(l.id, id)));
                                        id
                                    });
                                    l.id = nid;
                                }
                            }
                        }
                        for (l, e) in &mut alt.bindings {
                            Self::remap_inline_expr_locals(e, remap, next_id);
                            let nid = *arm_bound.entry(l.id).or_insert_with(|| {
                                let id = *next_id;
                                *next_id += 1;
                                saved.push((l.id, remap.insert(l.id, id)));
                                id
                            });
                            l.id = nid;
                        }
                    }
                    arm.borrowed = arm
                        .borrowed
                        .iter()
                        .map(|id| remap.get(id).copied().unwrap_or(*id))
                        .collect();
                    if let Some(g) = &mut arm.guard {
                        Self::remap_inline_expr_locals(g, remap, next_id);
                    }
                    Self::remap_inline_expr_locals(&mut arm.body, remap, next_id);
                    for (orig, prev) in saved.into_iter().rev() {
                        if let Some(p) = prev {
                            remap.insert(orig, p);
                        } else {
                            remap.remove(&orig);
                        }
                    }
                }
                if let Some(p) = prev_m {
                    remap.insert(orig_m, p);
                } else {
                    remap.remove(&orig_m);
                }
            }
            _ => {
                let _ = expr.try_for_each_child_mut(&mut |child| {
                    Self::remap_inline_expr_locals(child, remap, next_id);
                    Ok(())
                });
            }
        }
    }

    fn replace_inplace_index_with_local(
        expr: &mut TypedExpr,
        src_param_id: usize,
        idx_param_id: usize,
        elem_id: usize,
        elem_ty: &Type,
    ) {
        if let TypedExprKind::Index(base, idx) = &expr.kind {
            let mut b = base.as_ref();
            while let TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner) = &b.kind
            {
                b = inner;
            }
            if matches!(b.kind, TypedExprKind::Local(id) if id == src_param_id)
                && matches!(idx.kind, TypedExprKind::Local(id) if id == idx_param_id)
            {
                expr.kind = TypedExprKind::Local(elem_id);
                expr.ty = elem_ty.clone();
                return;
            }
        }
        let _ = expr.try_for_each_child_mut(&mut |child| {
            Self::replace_inplace_index_with_local(
                child,
                src_param_id,
                idx_param_id,
                elem_id,
                elem_ty,
            );
            Ok(())
        });
    }

    fn collect_single_use_locals(function: &CheckedFunction) -> BTreeSet<usize> {
        let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut stack = vec![&function.body];
        while let Some(node) = stack.pop() {
            if let TypedExprKind::Local(id) = node.kind {
                *counts.entry(id).or_default() += 1;
            }
            let _ = node.try_for_each_child(&mut |child| {
                stack.push(child);
                Ok(())
            });
        }
        counts
            .into_iter()
            .filter_map(|(id, n)| (n == 1).then_some(id))
            .collect()
    }

    /// Returns `Some(None)` for an all-bits-zero initializer (including tuples/records/fixed arrays
    /// and `Default.default()`), `Some(Some(byte))` for a uniform non-zero byte fill on integer or
    /// `bool` elements, or `None` when the general initialization loop is required.
    fn constant_array_fill(&self, element: &Type, initializer: &TypedExpr) -> Option<Option<u8>> {
        let mut init = initializer;
        while let TypedExprKind::Cast(inner) = &init.kind {
            if inner.ty.function_purity().is_some() && init.ty.function_purity().is_some() {
                init = inner;
            } else {
                break;
            }
        }
        let fn_id = match &init.kind {
            TypedExprKind::Closure(id, captures) if captures.is_empty() => *id,
            TypedExprKind::Function(FunctionRef::User(id)) => *id,
            _ => return None,
        };
        let function = &self.module.functions[fn_id];
        if function.capture_count != 0 || function.parameters.len() != 1 {
            return None;
        }
        if self.is_zero_constant(&function.body, 8) {
            return Some(None);
        }
        if matches!(
            element,
            Type::Integer(8 | 16 | 32 | 64 | 128, _) | Type::Bool
        ) && let Some(byte) = self.uniform_byte_constant(&function.body, 8)
        {
            return Some(if byte == 0 { None } else { Some(byte) });
        }
        None
    }

    /// Unwraps empty blocks and unconditional wildcard matches on a local/unit parameter
    /// (such as the lowered body of `\_ -> expr` or `fn default () = expr`).
    fn unwrap_wildcard_body(mut expr: &TypedExpr) -> &TypedExpr {
        loop {
            match &expr.kind {
                TypedExprKind::Block { bindings, result } if bindings.is_empty() => expr = result,
                TypedExprKind::Match(m)
                    if matches!(m.value.kind, TypedExprKind::Local(_) | TypedExprKind::Unit)
                        && m.arms.len() == 1
                        && m.arms[0].guard.is_none()
                        && m.arms[0].alternatives.len() == 1
                        && m.arms[0].alternatives[0].steps.is_empty()
                        && m.arms[0].alternatives[0].bindings.is_empty() =>
                {
                    expr = &m.arms[0].body;
                }
                _ => return expr,
            }
        }
    }

    /// Whether `expr` evaluates with no side effects and no dependence on any local variable to an
    /// all-bits-zero representation (`+0.0` only for floats — `-0.0` has its sign bit set and
    /// returns `false`; `Rational` default `{0, 1}` and records with drop flags return `false`).
    fn is_zero_constant(&self, expr: &TypedExpr, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let expr = Self::unwrap_wildcard_body(expr);
        match &expr.kind {
            TypedExprKind::Int(0) | TypedExprKind::Bool(false) | TypedExprKind::Unit => true,
            TypedExprKind::Float(text) => match expr.ty {
                Type::Binary(32 | 64) => text == "0x0000000000000000",
                Type::Binary(16 | 128) | Type::Decimal(_) => text == "0",
                _ => false,
            },
            TypedExprKind::Array(elements) if matches!(expr.ty, Type::Array(_)) => {
                elements.is_empty()
            }
            TypedExprKind::ByteString(bytes) => bytes.is_empty(),
            TypedExprKind::List(elements) if matches!(expr.ty, Type::List(_)) => {
                elements.is_empty()
            }
            TypedExprKind::Array(elements) if matches!(expr.ty, Type::FixedArray(..)) => elements
                .iter()
                .all(|element| self.is_zero_constant(element, depth - 1)),
            TypedExprKind::Tuple(elements) => elements
                .iter()
                .all(|element| self.is_zero_constant(element, depth - 1)),
            TypedExprKind::Record(fields) => {
                drop_flag(&expr.ty, self.module).is_none()
                    && fields
                        .iter()
                        .all(|(_, field)| self.is_zero_constant(field, depth - 1))
            }
            TypedExprKind::Block { bindings, result } if bindings.is_empty() => {
                self.is_zero_constant(result, depth - 1)
            }
            TypedExprKind::Cast(inner) => match (&inner.ty, &expr.ty) {
                (
                    Type::Integer(..) | Type::Char | Type::Utf8Char,
                    Type::Integer(..) | Type::Char | Type::Utf8Char | Type::Binary(..),
                )
                | (Type::Binary(..), Type::Binary(..)) => self.is_zero_constant(inner, depth - 1),
                (Type::Integer(..), Type::Record(id, _))
                | (Type::Record(id, _), Type::Integer(..))
                    if self.module.records[*id].packed.is_some() =>
                {
                    self.is_zero_constant(inner, depth - 1)
                }
                _ if inner.ty == expr.ty => self.is_zero_constant(inner, depth - 1),
                _ => false,
            },
            TypedExprKind::Call(callee, args)
                if args
                    .iter()
                    .all(|arg| matches!(arg.kind, TypedExprKind::Unit)) =>
            {
                match &callee.kind {
                    TypedExprKind::Function(FunctionRef::Builtin(instance))
                        if instance.builtin == Builtin::Default =>
                    {
                        !matches!(expr.ty, Type::Rational(_))
                    }
                    TypedExprKind::Function(FunctionRef::User(id)) => {
                        let callee_fn = &self.module.functions[*id];
                        callee_fn.capture_count == 0
                            && callee_fn.parameters.len() == args.len()
                            && self.is_zero_constant(&callee_fn.body, depth - 1)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Returns the repeated byte value if `expr` is a pure constant integer or `bool` whose bytes
    /// are all equal.
    fn uniform_byte_constant(&self, expr: &TypedExpr, depth: usize) -> Option<u8> {
        if depth == 0 {
            return None;
        }
        let expr = Self::unwrap_wildcard_body(expr);
        let uniform_int = |raw: u128, bits: u16| -> Option<u8> {
            let byte = (raw & 0xFF) as u8;
            let count = usize::from(bits / 8);
            (0..count)
                .all(|index| ((raw >> (index * 8)) & 0xFF) as u8 == byte)
                .then_some(byte)
        };
        match &expr.kind {
            TypedExprKind::Bool(value) if expr.ty == Type::Bool => Some(u8::from(*value)),
            TypedExprKind::Int(raw) => match expr.ty {
                Type::Integer(bits @ (8 | 16 | 32 | 64 | 128), _) => uniform_int(*raw, bits),
                _ => None,
            },
            TypedExprKind::Unary(UnaryOp::Negate, inner)
                if self.globals.overflow.is_none()
                    && matches!(expr.ty, Type::Integer(8 | 16 | 32 | 64 | 128, true)) =>
            {
                let TypedExprKind::Int(raw) = inner.kind else {
                    return None;
                };
                let Type::Integer(bits, true) = expr.ty else {
                    unreachable!()
                };
                uniform_int(0u128.wrapping_sub(raw), bits)
            }
            TypedExprKind::Cast(inner) if matches!(expr.ty, Type::Integer(8, _)) => {
                match (&inner.kind, &inner.ty) {
                    (TypedExprKind::Int(raw), Type::Integer(..) | Type::Char | Type::Utf8Char) => {
                        Some(*raw as u8)
                    }
                    _ => None,
                }
            }
            TypedExprKind::Block { bindings, result } if bindings.is_empty() => {
                self.uniform_byte_constant(result, depth - 1)
            }
            _ => None,
        }
    }

    pub(in crate::llvm) fn allocation_size(&mut self, ty: &str, length: &str) -> String {
        let size = format!("ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64)");
        let zero = self.value(format!("icmp eq i64 {size}, 0"));
        let stride = self.value(format!("select i1 {zero}, i64 1, i64 {size}"));
        let limit = self.value(format!("udiv i64 {}, {stride}", i64::MAX));
        // Unsigned comparison rejects negative lengths as well as byte-size overflow.
        let valid = self.value(format!("icmp ule i64 {length}, {limit}"));
        self.guard(&valid, TrapKind::AllocationSize);
        self.value(format!("mul i64 {length}, {stride}"))
    }

    pub(in crate::llvm) fn element_pointer(
        &mut self,
        element: &Type,
        data: &str,
        index: &str,
    ) -> String {
        self.value(format!(
            "getelementptr inbounds {}, ptr {data}, i64 {index}",
            self.ty(element)
        ))
    }

    pub(in crate::llvm) fn bound_value(&mut self, bound: &TypedExpr, length: &str) -> String {
        match &bound.kind {
            TypedExprKind::FromEnd { offset, after } => {
                let offset = self.expression(offset);
                let shifted = self.value(format!("sub i64 {length}, {offset}"));
                if *after {
                    shifted
                } else {
                    self.value(format!("sub i64 {shifted}, 1"))
                }
            }
            _ => self.expression(bound),
        }
    }

    /// The view `{ ptr, length }` of `source[start .. end]` (the bounds as the typed IR holds them),
    /// after the check `start <= end <= length` unless the range facts prove it (`proven`, PR15).
    pub(in crate::llvm) fn array_slice(
        &mut self,
        source: &TypedExpr,
        start: Option<&TypedExpr>,
        end: Option<&TypedExpr>,
        proven: bool,
    ) -> String {
        let view = if matches!(source.ty, Type::FixedArray(..)) {
            // A16: a fixed-length array place is viewed in place as `{ ptr, N }`.
            let base = self.place(source);
            let view = self.value(format!(
                "insertvalue %tz.array zeroinitializer, ptr {base}, 0"
            ));
            self.value(format!(
                "insertvalue %tz.array {view}, i64 {}, 1",
                fixed_length(&source.ty)
            ))
        } else {
            self.expression_mode(source, false)
        };
        let length = self.value(format!("extractvalue %tz.array {view}, 1"));
        let whole_slice = start.is_none() && end.is_none();
        let start = start.map_or_else(|| "0".into(), |start| self.bound_value(start, &length));
        let end = end.map_or_else(|| length.clone(), |end| self.bound_value(end, &length));
        if !proven && !whole_slice {
            let ordered = self.value(format!("icmp ule i64 {start}, {end}"));
            let bounded = self.value(format!("icmp ule i64 {end}, {length}"));
            let valid = self.value(format!("and i1 {ordered}, {bounded}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        }
        let data = self.value(format!("extractvalue %tz.array {view}, 0"));
        let (Type::Array(element) | Type::FixedArray(element, _)) = &source.ty else {
            unreachable!("slice source type checked")
        };
        let pointer = self.element_pointer(element, &data, &start);
        let length = self.value(format!("sub i64 {end}, {start}"));
        let view = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {pointer}, 0"
        ));
        self.value(format!("insertvalue %tz.array {view}, i64 {length}, 1"))
    }

    /// `Dyn.of value` (A14 D3): moves the value into a new allocation and pairs it with the
    /// vtable of its type. A dyn value whose type specialization chose to upcast keeps its data
    /// and takes the target's vtable from its own vtable's upcast table (Phase 2).
    pub(in crate::llvm) fn dyn_of(
        &mut self,
        instance: &BuiltinInstance,
        argument: &TypedExpr,
    ) -> String {
        let [ty, Type::Dyn(target)] = instance.types.as_slice() else {
            unreachable!("Dyn.of stores a value in a dyn type")
        };
        let key = target.vtable_key();
        let value = self.expression(argument);
        if self.module.vtables.contains_key(&(key.clone(), ty.clone())) {
            let wasm32 = self.globals.wasm && !self.globals.memory64;
            let data = if is_inline_dyn_payload(ty, self.module, wasm32) {
                let (size, _) = target_storage_layout(ty, self.module, wasm32);
                if size == 0 {
                    "null".to_owned()
                } else {
                    let slot = self.fresh();
                    self.allocas.push(format!("{slot} = alloca ptr"));
                    self.instruction(format!("store ptr null, ptr {slot}"));
                    self.instruction(format!("store {} {value}, ptr {slot}", self.ty(ty)));
                    self.value(format!("load ptr, ptr {slot}"))
                }
            } else {
                let size = self.cell_size(ty);
                let cell = self.value(format!("call ptr @tz.alloc(i64 {size})"));
                self.instruction(format!("store {} {value}, ptr {cell}", self.ty(ty)));
                cell
            };
            let pair = self.value(format!(
                "insertvalue %tz.dyn zeroinitializer, ptr {data}, 0"
            ));
            let vtable = dyn_vtable_symbol(&key, ty, self.module);
            return self.value(format!("insertvalue %tz.dyn {pair}, ptr {vtable}, 1"));
        }
        let Type::Dyn(source) = ty else {
            unreachable!("only a dyn value is stored without a vtable of its type")
        };
        let source = source.vtable_key();
        if source == key {
            return value;
        }
        let layout = &self.module.dyn_layouts[&source];
        let index = layout
            .upcasts
            .iter()
            .position(|candidate| *candidate == key)
            .expect("an upcast is in its source's table");
        let table = dyn_vtable_type(layout);
        let vtable = self.value(format!("extractvalue %tz.dyn {value}, 1"));
        let pointer = self.value(format!(
            "getelementptr inbounds {table}, ptr {vtable}, i32 0, i32 {}, i64 {index}",
            DYN_SLOTS + 1
        ));
        let upcast = self.value(format!("load ptr, ptr {pointer}"));
        self.value(format!("insertvalue %tz.dyn {value}, ptr {upcast}, 1"))
    }

    /// `FixedArray.init` (A16, PB46): allocates a slot of array type `ty`, fills it either with
    /// `@llvm.memset` when `fill` is `Some` (a constant initializer without `--coverage`) or by
    /// storing `element(index)` for index 0, 1, ..., N - 1, and returns the slot pointer.
    pub(in crate::llvm) fn fill_fixed_array_slot(
        &mut self,
        ty: &Type,
        fill: Option<Option<u8>>,
        mut element: impl FnMut(&mut Self, &str) -> String,
    ) -> String {
        let Type::FixedArray(element_type, _) = ty else {
            unreachable!("FixedArray.init creates a fixed-length array")
        };
        let slot = self.slot(ty);
        let length = fixed_length(ty);
        if let Some(fill) = fill {
            if length > 0 {
                let array_ty = self.ty(ty);
                let byte = fill.unwrap_or(0).to_string();
                let bytes =
                    format!("ptrtoint (ptr getelementptr ({array_ty}, ptr null, i32 1) to i64)");
                self.memset_bytes(&slot, &byte, &bytes);
            }
            return slot;
        }
        self.array_loop(&length.to_string(), |emitter, index| {
            let value = element(emitter, index);
            let pointer = emitter.fixed_pointer(ty, &slot, index);
            emitter.instruction(format!(
                "store {} {value}, ptr {pointer}",
                emitter.ty(element_type)
            ));
        });
        slot
    }

    /// `FixedArray.init` (A16): stores `element(index)` for index 0, 1, ..., N - 1 into a slot of
    /// the array type `ty` and reads the filled array back.
    pub(in crate::llvm) fn fill_fixed_array(
        &mut self,
        ty: &Type,
        element: impl FnMut(&mut Self, &str) -> String,
    ) -> String {
        let slot = self.fill_fixed_array_slot(ty, None, element);
        self.value(format!("load {}, ptr {slot}", self.ty(ty)))
    }

    /// Recognizes a direct `FixedArray.init f` call (A16, PB46), returning `(array_ty, initializer)`.
    fn direct_fixed_array_init(expression: &TypedExpr) -> Option<(Type, &TypedExpr)> {
        let mut inner = expression;
        while let TypedExprKind::Cast(sub) = &inner.kind
            && inner.ty == sub.ty
        {
            inner = sub;
        }
        if let TypedExprKind::Call(callee, arguments) = &inner.kind
            && let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin == Builtin::FixedArrayInit
            && let [initializer] = arguments.as_slice()
        {
            Some((callee.ty.after_arguments(1), initializer))
        } else {
            None
        }
    }

    /// Emits a direct `FixedArray.init f` into a freshly allocated slot and returns the slot
    /// pointer (A16, PB46). Constant initializers (PR13) use `@llvm.memset` unless `--coverage`
    /// is active.
    fn emit_fixed_array_init_slot(&mut self, ty: &Type, initializer: &TypedExpr) -> String {
        let Type::FixedArray(element, _) = ty else {
            unreachable!("FixedArray.init creates a fixed-length array")
        };
        if self.globals.coverage.is_none()
            && let Some(fill) = self.constant_array_fill(element, initializer)
        {
            return self.fill_fixed_array_slot(ty, Some(fill), |_, _| unreachable!());
        }
        let direct = self.prepare_known_call(initializer, 1);
        let function = direct.is_none().then(|| self.expression(initializer));
        let slot = self.fill_fixed_array_slot(ty, None, |emitter, index| match &direct {
            Some(call) => emitter.emit_borrowed_call(call, &[index.to_owned()]),
            None => {
                emitter
                    .apply_value(
                        function.as_ref().unwrap(),
                        &initializer.ty,
                        Some((&Type::I64, index)),
                        true,
                    )
                    .0
            }
        });
        match &direct {
            Some(call) => self.finish_borrowed_call(call),
            None => self.drop_value(&initializer.ty, function.as_ref().unwrap()),
        }
        slot
    }

    /// The address of a fixed-length array operand (A16): a place stays where it is, and any other
    /// value is spilled, returned with its operand to release after use.
    pub(in crate::llvm) fn fixed_base(
        &mut self,
        array: &TypedExpr,
    ) -> (String, Option<(String, Vec<Frame>)>) {
        if self.is_place(array) {
            return (self.place(array), None);
        }
        let (value, frames) = self.read_operand(array);
        let slot = self.spill(&array.ty, &value);
        (slot, Some((value, frames)))
    }

    /// The address of element `index` of the `[N x T]` at `base`, without a bounds check.
    ///
    /// When `base` is a global (`@tz.static.*`), wasm32 narrows the bounds-checked index via
    /// `static_index` so WebAssemblyFastISel (`-O0`) never passes an `i64` to `i32.load8_u`
    /// (GD95). Note: if a future range-proof pass elides the bounds check in
    /// `fixed_element_pointer` so two GEPs off a global (e.g. `TABLE[1][n]`) land in the same
    /// basic block, the inner GEP will also need pointer-width indexing on wasm32.
    pub(in crate::llvm) fn fixed_pointer(&mut self, ty: &Type, base: &str, index: &str) -> String {
        let (ity, idx) = if base.starts_with('@') {
            self.static_index(index)
        } else {
            ("i64", index.to_owned())
        };
        self.value(format!(
            "getelementptr inbounds {}, ptr {base}, {ity} 0, {ity} {idx}",
            self.ty(ty)
        ))
    }

    /// The checked address of element `position` (the value of `index`) of the `[N x T]` at
    /// `base`. An integer literal index below N needs no check (A16 D6); any other index, even a
    /// literal past the end, traps at run time.
    pub(in crate::llvm) fn fixed_element_pointer(
        &mut self,
        ty: &Type,
        base: &str,
        index: &TypedExpr,
        position: &str,
    ) -> String {
        let length = fixed_length(ty);
        let constant = matches!(index.kind, TypedExprKind::Int(value) if value < length as u128);
        if !constant {
            let valid = self.value(format!("icmp ult i64 {position}, {length}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        }
        self.fixed_pointer(ty, base, position)
    }

    pub(in crate::llvm) fn checked_element_pointer(
        &mut self,
        ty: &Type,
        collection: &str,
        index: &str,
    ) -> String {
        let length = self.value(format!("extractvalue {} {collection}, 1", self.ty(ty)));
        let valid = self.value(format!("icmp ult i64 {index}, {length}"));
        self.guard(&valid, TrapKind::BoundsCheck);
        let data = self.value(format!("extractvalue {} {collection}, 0", self.ty(ty)));
        match ty {
            Type::Array(element) | Type::Vec(element) => {
                self.element_pointer(element, &data, index)
            }
            Type::List(element) => self.list_locate(element, &data, &length, index),
            _ => unreachable!("indexing requires a collection"),
        }
    }

    /// The element address of an index that `ranges` proved in bounds, else the checked one.
    pub(in crate::llvm) fn indexed_pointer(
        &mut self,
        proven: bool,
        ty: &Type,
        collection: &str,
        index: &str,
    ) -> String {
        if !proven {
            return self.checked_element_pointer(ty, collection, index);
        }
        let (Type::Array(element) | Type::Vec(element)) = ty else {
            unreachable!("range facts only prove arrays and vectors")
        };
        let data = self.value(format!("extractvalue {} {collection}, 0", self.ty(ty)));
        self.element_pointer(element, &data, index)
    }

    fn operand_place(&mut self, expression: &TypedExpr) -> String {
        let previous = std::mem::replace(&mut self.heap_initializer, false);
        let previous_array = std::mem::replace(&mut self.array_heap_initializer, false);
        let previous_vec = self.vec_max_pushes.take();
        let slot = self.place(expression);
        self.vec_max_pushes = previous_vec;
        self.array_heap_initializer = previous_array;
        self.heap_initializer = previous;
        slot
    }

    /// PR31: addresses an element of a memory-resident `%tz.vec` through scalar field GEPs (`ptr`
    /// at field 0, `i64` length at field 1) so `wasm32`'s padded `%tz.vec` never emits an
    /// unpackable aggregate reload beside `Vec.len`'s scalar `load i64`.
    pub(in crate::llvm) fn indexed_vec_slot(
        &mut self,
        proven: bool,
        element: &Type,
        slot: &str,
        index: &TypedExpr,
    ) -> String {
        let data_field = self.value(format!(
            "getelementptr inbounds %tz.vec, ptr {slot}, i32 0, i32 0"
        ));
        let data = self.value(format!("load ptr, ptr {data_field}"));
        if proven && !matches!(index.kind, TypedExprKind::FromEnd { .. }) {
            let index = self.expression(index);
            return self.element_pointer(element, &data, &index);
        }
        let len_field = self.value(format!(
            "getelementptr inbounds %tz.vec, ptr {slot}, i32 0, i32 1"
        ));
        let length = self.value(format!("load i64, ptr {len_field}"));
        let index = if matches!(index.kind, TypedExprKind::FromEnd { .. }) {
            self.bound_value(index, &length)
        } else {
            self.expression(index)
        };
        if !proven {
            let valid = self.value(format!("icmp ult i64 {index}, {length}"));
            self.guard(&valid, TrapKind::BoundsCheck);
        }
        self.element_pointer(element, &data, &index)
    }

    /// PM33 / PS06: resolves a user function id that unwraps (through 0+ thin forwarding wrappers)
    /// to an inline-lowered sort builtin (`ArraySortBy` / `ArraySortWith` / `ArraySortWithMut`)
    /// for 2-argument or 1-argument (`Array.sort` / `Array.rsort`) call sites. Shared with
    /// `src/effects.rs` so caller-local `Effect::Alloc` matches the emitted IR.
    pub(crate) fn resolve_sort_builtin_id(
        module: &CheckedModule,
        callee_id: usize,
        arity: usize,
    ) -> Option<Builtin> {
        let synthetic = TypedExpr {
            kind: TypedExprKind::Function(FunctionRef::User(callee_id)),
            ty: Type::Unit,
            span: Span::default(),
        };
        match arity {
            2 => {
                Self::resolve_sort_builtin(module, &synthetic).map(|(instance, _)| instance.builtin)
            }
            1 => Self::resolve_unary_sort_builtin(module, &synthetic)
                .map(|(instance, _, _)| instance.builtin),
            _ => None,
        }
    }

    /// PR24: a `Vec.at` call whose index `ranges` proved in bounds.
    /// Evaluates an expression into a local or temporary slot without duplicating the value.
    pub(in crate::llvm) fn resolve_sort_builtin<'m>(
        module: &'m CheckedModule,
        mut callee: &'m TypedExpr,
    ) -> Option<(&'m BuiltinInstance, Option<usize>)> {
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
        let mut outer_wrapper: Option<usize> = None;
        loop {
            match &callee.kind {
                TypedExprKind::Function(FunctionRef::Builtin(instance))
                    if matches!(
                        instance.builtin,
                        Builtin::ArraySortBy | Builtin::ArraySortWith | Builtin::ArraySortWithMut
                    ) =>
                {
                    return Some((instance, outer_wrapper));
                }
                TypedExprKind::Function(FunctionRef::User(id)) => {
                    if !visited.insert(*id) {
                        return None;
                    }
                    let function = module.functions.get(*id)?;
                    if function.capture_count != 0
                        || function.parameters.len() != 2
                        || !matches!(function.parameters[1].ty, Type::Reference(..))
                        || function.read_by_default.first().copied().unwrap_or(false)
                    {
                        return None;
                    }
                    let TypedExprKind::Call(inner, args) = &function.body.kind else {
                        return None;
                    };
                    if args.len() != 2
                        || !forwards_param(&args[0], &function.parameters[0])
                        || !forwards_param(&args[1], &function.parameters[1])
                    {
                        return None;
                    }
                    outer_wrapper.get_or_insert(*id);
                    callee = inner;
                }
                _ => return None,
            }
        }
    }

    fn sort_borrow_inner(array: &TypedExpr) -> Option<&TypedExpr> {
        match &array.kind {
            TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner)
                if matches!(inner.ty, Type::Array(_)) =>
            {
                Some(inner)
            }
            _ => None,
        }
    }

    fn can_steal_sort_array(&self, array: &TypedExpr, comparator: &TypedExpr) -> bool {
        let Some(inner) = Self::sort_borrow_inner(array) else {
            return false;
        };
        if let TypedExprKind::Local(id) = inner.kind {
            if self.borrowed_locals.contains(&id)
                || self.readonly_byval_locals.contains(&id)
                || self.borrowed_field_paths.contains_key(&id)
                || self.ssa_locals.contains_key(&id)
                || call_specialization::mentions_local(comparator, id)
                || !self.last_uses.borrows_last_at(inner.span, id)
            {
                return false;
            }
            let Some(slot) = self.locals.get(&id) else {
                return false;
            };
            !self.unowned_slots.contains(slot) && !self.frame_slots.contains_key(slot)
        } else {
            !self.is_place(inner)
        }
    }

    fn eval_sort_array_arg(
        &mut self,
        array: &TypedExpr,
        comparator: &TypedExpr,
        allow_steal: bool,
        cleanup: &mut Vec<(Type, String, String, Vec<Frame>)>,
    ) -> (String, bulk::SortBufferMode) {
        if allow_steal
            && self.can_steal_sort_array(array, comparator)
            && let Some(inner) = Self::sort_borrow_inner(array)
        {
            if let TypedExprKind::Local(id) = inner.kind {
                let slot = self.locals[&id].clone();
                let loaded = self.value(format!("load %tz.array, ptr {slot}"));
                self.instruction(format!("store %tz.array zeroinitializer, ptr {slot}"));
                self.make_dynamic(id);
                if self.try_targets.is_empty() {
                    self.moved_slots.insert(slot);
                }
                return (loaded, bulk::SortBufferMode::StealOwned);
            }
            let evaluated = self.expression(inner);
            if self.is_unowned_ssa(&inner.ty, &evaluated) {
                self.forget_temporary(&evaluated);
                return (evaluated, bulk::SortBufferMode::CloneInput);
            }
            self.forget_temporary(&evaluated);
            return (evaluated, bulk::SortBufferMode::StealOwned);
        }
        let value = if let TypedExprKind::BorrowOperand(operand) = &array.kind {
            self.operand_borrow(array, operand, cleanup)
        } else {
            self.expression(array)
        };
        (value, bulk::SortBufferMode::CloneInput)
    }

    /// PS09 (FP-D17): resolves a 1-arg pure sort wrapper (`Array.sort`, `Array.rsort`) whose body
    /// forwards its array parameter directly to `Array.__sort_with` / `Array.__sort_with_value`
    /// with a self-contained comparator.
    fn resolve_unary_sort_builtin<'m>(
        module: &'m CheckedModule,
        callee: &'m TypedExpr,
    ) -> Option<(&'m BuiltinInstance, &'m TypedExpr, usize)> {
        let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
            return None;
        };
        let function = module.functions.get(id)?;
        if function.capture_count != 0
            || function.parameters.len() != 1
            || !matches!(function.parameters[0].ty, Type::Reference(..))
        {
            return None;
        }
        let TypedExprKind::Call(inner, args) = &function.body.kind else {
            return None;
        };
        let [comparator, array_arg] = args.as_slice() else {
            return None;
        };
        let (instance, _) = Self::resolve_sort_builtin(module, inner)?;
        // Preserve PS14's specialized LSD radix sort / introsort for primitive integer/char/bool
        // `Array.sort` / `Array.rsort`; only steal owned buffers via `stable_array_sort` for
        // non-primitive element types (e.g. records, strings, floats).
        if instance.builtin == Builtin::ArraySortWithMut
            || matches!(
                instance.types.first(),
                Some(Type::Integer(..) | Type::Char | Type::Utf8Char | Type::Bool)
            )
            || call_specialization::mentions_local(comparator, function.parameters[0].id)
            || Self::expr_contains_jump(comparator)
        {
            return None;
        }
        let mut expr = array_arg;
        loop {
            match &expr.kind {
                TypedExprKind::Local(pid) if *pid == function.parameters[0].id => {
                    return Some((instance, comparator, id));
                }
                TypedExprKind::Borrow(inner, _)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner) => expr = inner,
                _ => return None,
            }
        }
    }

    fn try_emit_array_sort_call(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<String> {
        let (instance, wrapper_id, comparator, array) = match arguments {
            [comparator, array] => {
                let (instance, wrapper_id) = Self::resolve_sort_builtin(self.module, callee)?;
                (instance, wrapper_id, comparator, array)
            }
            [array] => {
                if let TypedExprKind::Call(inner_callee, partial) = &callee.kind
                    && let [comparator] = partial.as_slice()
                    && let Some((instance, wrapper_id)) =
                        Self::resolve_sort_builtin(self.module, inner_callee)
                {
                    (instance, wrapper_id, comparator, array)
                } else if let Some((instance, comparator, wrapper_id)) =
                    Self::resolve_unary_sort_builtin(self.module, callee)
                {
                    (instance, Some(wrapper_id), comparator, array)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        if matches!(comparator.kind, TypedExprKind::BorrowOperand(_)) {
            return None;
        }
        let is_mut = instance.builtin == Builtin::ArraySortWithMut;
        let by_value = matches!(
            instance.builtin,
            Builtin::ArraySortWith | Builtin::ArraySortWithMut
        );
        let unaffected = self.closure_unaffected_by(comparator, std::slice::from_ref(array));
        if unaffected && let Some(direct) = self.prepare_known_call_before(comparator, 2, &[array])
        {
            let mut cleanup = Vec::new();
            let (array_value, mode) = if is_mut {
                let value = if let TypedExprKind::BorrowOperand(operand) = &array.kind {
                    self.operand_borrow(array, operand, &mut cleanup)
                } else {
                    self.expression(array)
                };
                (value, bulk::SortBufferMode::InPlaceMut)
            } else {
                self.eval_sort_array_arg(array, comparator, true, &mut cleanup)
            };
            let result = self.stable_array_sort(
                &instance.types[0],
                &array_value,
                None,
                Some(&direct),
                by_value,
                mode,
            );
            self.finish_borrowed_call(&direct);
            self.release_operands(cleanup);
            if let Some(id) = wrapper_id {
                self.cover_call(id);
            }
            return Some(result);
        }
        if !is_mut && unaffected && self.can_steal_sort_array(array, comparator) {
            let cmp_val = self.expression(comparator);
            let mut cleanup = Vec::new();
            let (array_value, mode) =
                self.eval_sort_array_arg(array, comparator, true, &mut cleanup);
            let result = self.stable_array_sort(
                &instance.types[0],
                &array_value,
                Some((&cmp_val, &comparator.ty)),
                None,
                by_value,
                mode,
            );
            self.release_operands(cleanup);
            if let Some(id) = wrapper_id {
                self.cover_call(id);
            }
            return Some(result);
        }
        None
    }

    fn try_emit_array_sort_pipe(
        &mut self,
        argument: &TypedExpr,
        callee: &TypedExpr,
    ) -> Option<String> {
        let (instance, wrapper_id, comparator) = if let TypedExprKind::Call(inner_callee, partial) =
            &callee.kind
            && let [comparator] = partial.as_slice()
            && let Some((instance, wrapper_id)) =
                Self::resolve_sort_builtin(self.module, inner_callee)
        {
            (instance, wrapper_id, comparator)
        } else if let Some((instance, comparator, wrapper_id)) =
            Self::resolve_unary_sort_builtin(self.module, callee)
        {
            (instance, Some(wrapper_id), comparator)
        } else {
            return None;
        };
        if Self::expr_contains_jump(comparator)
            || matches!(comparator.kind, TypedExprKind::BorrowOperand(_))
        {
            return None;
        }
        let is_mut = instance.builtin == Builtin::ArraySortWithMut;
        let by_value = matches!(
            instance.builtin,
            Builtin::ArraySortWith | Builtin::ArraySortWithMut
        );
        let can_steal = !is_mut
            && self.closure_unaffected_by(comparator, std::slice::from_ref(argument))
            && self.can_steal_sort_array(argument, comparator);
        if !is_mut && !can_steal {
            return None;
        }
        let mut cleanup = Vec::new();
        let (array_value, mode) = if is_mut {
            let value = if let TypedExprKind::BorrowOperand(operand) = &argument.kind {
                self.operand_borrow(argument, operand, &mut cleanup)
            } else {
                self.expression(argument)
            };
            (value, bulk::SortBufferMode::InPlaceMut)
        } else {
            self.eval_sort_array_arg(argument, comparator, true, &mut cleanup)
        };
        let result = if let Some(direct) = self.prepare_known_call(comparator, 2) {
            let out = self.stable_array_sort(
                &instance.types[0],
                &array_value,
                None,
                Some(&direct),
                by_value,
                mode,
            );
            self.finish_borrowed_call(&direct);
            out
        } else {
            let cmp_val = self.expression(comparator);
            self.stable_array_sort(
                &instance.types[0],
                &array_value,
                Some((&cmp_val, &comparator.ty)),
                None,
                by_value,
                mode,
            )
        };
        self.release_operands(cleanup);
        if let Some(id) = wrapper_id {
            self.cover_call(id);
        }
        Some(result)
    }

    fn unchecked_vec_element_pointer(
        &mut self,
        element: &Type,
        arguments: &[TypedExpr],
    ) -> (usize, String) {
        let temporary_base = self.temporaries.len();
        let index = self.expression(&arguments[0]);
        let vec_ptr = self.expression(&arguments[1]);
        let data_field = self.value(format!(
            "getelementptr inbounds %tz.vec, ptr {vec_ptr}, i32 0, i32 0"
        ));
        let data = self.value(format!("load ptr, ptr {data_field}"));
        let pointer = self.element_pointer(element, &data, &index);
        (temporary_base, pointer)
    }

    pub(in crate::llvm) fn unchecked_vec_at(
        &mut self,
        element: &Type,
        arguments: &[TypedExpr],
    ) -> String {
        let (temporary_base, pointer) = self.unchecked_vec_element_pointer(element, arguments);
        let result = self.borrowed_element(element, &pointer);
        self.temporaries.truncate(temporary_base);
        result
    }

    pub(in crate::llvm) fn unchecked_vec_at_mut(
        &mut self,
        element: &Type,
        arguments: &[TypedExpr],
    ) -> String {
        let (temporary_base, pointer) = self.unchecked_vec_element_pointer(element, arguments);
        self.temporaries.truncate(temporary_base);
        pointer
    }

    pub(in crate::llvm) fn unchecked_vec_get(
        &mut self,
        element: &Type,
        result_ty: &Type,
        arguments: &[TypedExpr],
    ) -> String {
        let (temporary_base, pointer) = self.unchecked_vec_element_pointer(element, arguments);
        let loaded = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
        let cloned = self.clone_value(element, &loaded);
        let result = self.integer_some(result_ty, element, &cloned);
        self.temporaries.truncate(temporary_base);
        result
    }

    pub(in crate::llvm) fn array_loop(&mut self, length: &str, body: impl FnOnce(&mut Self, &str)) {
        self.array_loop_control(length, |emitter, index, _, _| body(emitter, index));
    }

    pub(in crate::llvm) fn array_loop_control(
        &mut self,
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str, &str),
    ) {
        let entry = self.block.clone();
        let condition = self.label();
        let element = self.label();
        let advance = self.label();
        let step = self.increment_block(&advance);
        let exit = self.label();
        let index = self.fresh();
        let next = self.fresh();
        self.jump(&condition);
        self.begin(&condition);
        self.instruction(format!(
            "{index} = phi i64 [ 0, %{entry} ], [ {next}, %{step} ]"
        ));
        let more = self.value(format!("icmp ult i64 {index}, {length}"));
        self.branch(&more, &element, &exit);
        self.begin(&element);
        body(self, &index, &exit, &advance);
        self.jump(&advance);
        self.begin(&advance);
        // `index < length` as unsigned numbers: the step cannot wrap (R3).
        self.audit_increment(&step, 64, &index, "1", Flags::UNSIGNED);
        let words = self.flag_text(Flags::UNSIGNED);
        self.instruction(format!("{next} = add {words}i64 {index}, 1"));
        self.jump(&condition);
        self.begin(&exit);
    }

    /// Iterates `index` from `length - 1` down to `0`, e.g. to drop prefix elements in LIFO order.
    pub(in crate::llvm) fn array_loop_reverse(
        &mut self,
        length: &str,
        body: impl FnOnce(&mut Self, &str),
    ) {
        let entry = self.block.clone();
        let condition = self.label();
        let element = self.label();
        let advance = self.label();
        let exit = self.label();
        let remaining = self.fresh();
        let index = self.fresh();
        self.jump(&condition);
        self.begin(&condition);
        self.instruction(format!(
            "{remaining} = phi i64 [ {length}, %{entry} ], [ {index}, %{advance} ]"
        ));
        let more = self.value(format!("icmp ne i64 {remaining}, 0"));
        self.branch(&more, &element, &exit);
        self.begin(&element);
        self.instruction(format!("{index} = sub nuw i64 {remaining}, 1"));
        body(self, &index);
        self.jump(&advance);
        self.begin(&advance);
        self.jump(&condition);
        self.begin(&exit);
    }

    pub(in crate::llvm) fn closure_capture_value(
        &mut self,
        function: &CheckedFunction,
        count: usize,
        index: usize,
        environment: &str,
    ) -> String {
        if let Some(plan) = immediate_capture_plan(function, count, self.module, self.globals) {
            self.unpack_immediate_capture(function, &plan, index, environment)
        } else {
            let ty = &function.signature.parameters[index];
            let env_layout =
                environment_layout(function, count, self.module, target_is_wasm32(self.globals));
            let slot = env_layout.slot_of[index];
            let pointer = self.value(format!(
                "getelementptr inbounds {}, ptr {environment}, i32 0, i32 {slot}",
                env_layout.llvm_type
            ));
            self.value(format!("load {}, ptr {pointer}", self.ty(ty)))
        }
    }

    pub(in crate::llvm) fn owned_capture_values(
        &mut self,
        captures: &[TypedExpr],
        span: Span,
    ) -> Vec<String> {
        let located = self.debug_span.replace(span);
        let values = captures
            .iter()
            .map(|capture| self.expression(capture))
            .collect();
        self.debug_span = located;
        values
    }

    pub(in crate::llvm) fn make_closure(&mut self, id: usize, values: &[String]) -> String {
        let function = &self.module.functions[id];
        let count = values.len();
        let environment = if count == 0 {
            "null".to_owned()
        } else if let Some(plan) =
            immediate_capture_plan(function, count, self.module, self.globals)
        {
            self.pack_immediate_captures(function, &plan, values)
        } else {
            let env_layout =
                environment_layout(function, count, self.module, target_is_wasm32(self.globals));
            let ty = &env_layout.llvm_type;
            let environment = self.value(format!("call ptr @tz.alloc(i64 ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64))"));
            for (index, value) in values.iter().enumerate() {
                let slot = env_layout.slot_of[index];
                let pointer = self.value(format!(
                    "getelementptr inbounds {ty}, ptr {environment}, i32 0, i32 {slot}"
                ));
                self.instruction(format!(
                    "store {} {value}, ptr {pointer}",
                    self.ty(&function.signature.parameters[index])
                ));
            }
            environment
        };
        self.closure_descriptor(id, count, &environment)
    }

    pub(in crate::llvm) fn closure_descriptor(
        &mut self,
        id: usize,
        count: usize,
        environment: &str,
    ) -> String {
        self.globals.closure_wrappers.insert(id);
        let name = self.globals.function_name(id);
        if environment == "null" {
            return format!("{{ ptr @tz.desc.{name}.{count}, ptr null }}");
        }
        let value = self.value(format!(
            "insertvalue %tz.closure zeroinitializer, ptr @tz.desc.{name}.{count}, 0"
        ));
        self.value(format!(
            "insertvalue %tz.closure {value}, ptr {environment}, 1"
        ))
    }

    pub(in crate::llvm) fn stack_closure(
        &mut self,
        target: ClosureTarget,
        values: &[String],
    ) -> String {
        if values.is_empty() {
            return self.closure_descriptor(target.function, 0, "null");
        }
        let function = &self.module.functions[target.function];
        if immediate_capture(function, target.bound, self.module, self.globals) {
            return self.make_closure(target.function, values);
        }
        let env_layout = environment_layout(
            function,
            target.bound,
            self.module,
            target_is_wasm32(self.globals),
        );
        let environment_ty = &env_layout.llvm_type;
        let alloca_align = env_layout.align.max(target_ptr_bytes(self.globals)).min(16);
        let environment = self.fresh();
        self.allocas.push(format!(
            "{environment} = alloca {environment_ty}, align {alloca_align}"
        ));
        for (index, value) in values.iter().enumerate() {
            let slot = env_layout.slot_of[index];
            let pointer = self.value(format!(
                "getelementptr inbounds {environment_ty}, ptr {environment}, i32 0, i32 {slot}"
            ));
            self.instruction(format!(
                "store {} {value}, ptr {pointer}",
                self.ty(&function.signature.parameters[index])
            ));
        }
        self.closure_descriptor(target.function, target.bound, &environment)
    }

    /// `tzroutine { body }` (TZ02): moves the captures into the closure of the lifted run-once
    /// body and hands it to the runtime, which runs it once on a tzroutine and returns at once. The
    /// body's adapter returns the `i8` of `unit` and frees the environment, and the runtime calls a
    /// `void (ptr)`, so each site has a start function that forwards to its adapter.
    pub(in crate::llvm) fn routine_go(&mut self, task: &TypedExpr) -> String {
        let closure = self.expression(task);
        let (code, environment) = self.closure_parts(&closure);
        // The lowering turns every lambda into a `Closure` of its lifted function; anything else
        // would still run through the adapter it points to.
        let start = if let TypedExprKind::Closure(id, captures) = &task.kind {
            self.globals.closure_wrappers.insert(*id);
            let name = self.globals.function_name(*id);
            let count = captures.len();
            self.intrinsics.insert(format!(
                "define internal void @tz.tzroutine.start.{name}.{count}(ptr %env) {{\nentry:\n  %unit = call i8 @tz.apply.{name}.{count}(ptr %env)\n  ret void\n}}\n"
            ));
            format!("@tz.tzroutine.start.{name}.{count}")
        } else {
            code
        };
        self.intrinsics
            .insert("declare void @tsuzuri_tz_go(ptr, ptr)".into());
        self.instruction(format!(
            "call void @tsuzuri_tz_go(ptr {start}, ptr {environment})"
        ));
        "0".into()
    }

    /// The `Routine` builtins (TZ02). `Routine.go` boxes the owned function's closure for
    /// `@tz.tzroutine.owned`, which calls it once with the environment borrowed (as `Owned.call`),
    /// then drops the closure and frees the box.
    pub(in crate::llvm) fn routine_builtin(&mut self, builtin: Builtin, ty: &Type) -> String {
        let (declaration, call) = match builtin {
            Builtin::RoutineWithLockedThread => {
                let Type::Function(parameters, _) = ty else {
                    unreachable!("builtin has function type")
                };
                let value = self.emit_routine_with_locked_thread(|emitter| {
                    emitter
                        .apply_value("%arg0", &parameters[0], Some((&Type::Unit, "0")), true)
                        .0
                });
                self.drop_value(&parameters[0], "%arg0");
                return value;
            }
            Builtin::RoutineGo => {
                let Type::Function(parameters, _) = ty else {
                    unreachable!("builtin has function type")
                };
                let owned = self.ty(&parameters[0]);
                let closure = self.value(format!("extractvalue {owned} %arg0, 0"));
                let slot = self.value("call ptr @tz.alloc(i64 16)");
                self.instruction(format!("store %tz.closure {closure}, ptr {slot}"));
                self.intrinsics.insert(ROUTINE_OWNED_START.into());
                self.intrinsics
                    .insert("declare void @tsuzuri_tz_go(ptr, ptr)".into());
                self.instruction(format!(
                    "call void @tsuzuri_tz_go(ptr @tz.tzroutine.owned, ptr {slot})"
                ));
                return "0".into();
            }
            Builtin::RoutineYield => {
                self.intrinsics
                    .insert("declare void @tsuzuri_tz_yield()".into());
                self.instruction("call void @tsuzuri_tz_yield()");
                return "0".into();
            }
            Builtin::RoutineCount => ("declare i64 @tsuzuri_tz_count()", "@tsuzuri_tz_count"),
            Builtin::RoutineMaxProcs => (
                "declare i64 @tsuzuri_tz_max_procs()",
                "@tsuzuri_tz_max_procs",
            ),
            Builtin::RoutineCpuCount => (
                "declare i64 @tsuzuri_tz_cpu_count()",
                "@tsuzuri_tz_cpu_count",
            ),
            _ => unreachable!("not a Routine builtin"),
        };
        self.intrinsics.insert(declaration.into());
        self.value(format!("call i64 {call}()"))
    }

    pub(in crate::llvm) fn emit_routine_with_locked_thread(
        &mut self,
        body: impl FnOnce(&mut Self) -> String,
    ) -> String {
        // TZ08: a native G stays on its M from the lock to the unlock; WebAssembly runs one
        // thread, so the function is just called there.
        let native = !self.globals.wasm;
        if native {
            self.intrinsics
                .insert("declare void @tsuzuri_tz_lock_thread()".into());
            self.intrinsics
                .insert("declare void @tsuzuri_tz_unlock_thread()".into());
            self.instruction("call void @tsuzuri_tz_lock_thread()");
        }
        let value = body(self);
        if native {
            self.instruction("call void @tsuzuri_tz_unlock_thread()");
        }
        value
    }

    /// The code pointer and the environment of the function value `closure`. The code is the first
    /// entry of the static descriptor that the value points to.
    pub(in crate::llvm) fn closure_parts(&mut self, closure: &str) -> (String, String) {
        let descriptor = self.value(format!("extractvalue %tz.closure {closure}, 0"));
        let code = self.value(format!("load ptr, ptr {descriptor}"));
        let environment = self.value(format!("extractvalue %tz.closure {closure}, 1"));
        (code, environment)
    }

    pub(in crate::llvm) fn apply_value(
        &mut self,
        callee: &str,
        ty: &Type,
        argument: Option<(&Type, &str)>,
        borrowed: bool,
    ) -> (String, Type) {
        let (code, environment) = self.closure_parts(callee);
        let result = ty.after_arguments(usize::from(argument.is_some()));
        let argument = argument.map_or_else(String::new, |(ty, value)| {
            format!("{} {value}, ", self.ty(ty))
        });
        let value = self.value(format!(
            "call fastcc {} {code}({argument}ptr {environment}, i1 {borrowed})",
            self.ty(&result)
        ));
        (value, result)
    }

    /// PS05: applies the function value `callee` of type `ty` to `count` arguments, which
    /// `argument` evaluates one after the other. `ty` takes all of them before its result
    /// (`takes_all`). A closure that takes exactly these arguments is called once, through the
    /// entry of its descriptor that takes all of them (`whole_entry`), and builds no closure on
    /// the way. Any other closure takes each argument as soon as it is evaluated, as `apply_value`
    /// does: a function that returns a function after an effect runs the effect before the next
    /// argument is evaluated.
    fn apply_all(
        &mut self,
        callee: &str,
        ty: &Type,
        borrowed: bool,
        count: usize,
        mut argument: impl FnMut(&mut Self, usize) -> (Type, String),
    ) -> (String, Type) {
        let descriptor = self.value(format!("extractvalue %tz.closure {callee}, 0"));
        let slot = self.value(format!(
            "getelementptr inbounds %tz.closure.desc, ptr {descriptor}, i32 0, i32 4"
        ));
        let taken = self.value(format!("load i32, ptr {slot}"));
        let whole = self.value(format!("icmp eq i32 {taken}, {count}"));
        let mut partial = callee.to_owned();
        let mut partial_ty = ty.clone();
        let mut passed = String::new();
        for index in 0..count - 1 {
            let (argument_ty, value) = argument(self, index);
            passed.push_str(&format!("{} {value}, ", self.ty(&argument_ty)));
            let before = self.block.clone();
            let step = self.label();
            let next = self.label();
            self.branch(&whole, &next, &step);
            self.begin(&step);
            let (applied, applied_ty) = self.apply_value(
                &partial,
                &partial_ty,
                Some((&argument_ty, &value)),
                borrowed && index == 0,
            );
            let after = self.block.clone();
            self.jump(&next);
            self.begin(&next);
            partial = self.value(format!(
                "phi %tz.closure [ {partial}, %{before} ], [ {applied}, %{after} ]"
            ));
            partial_ty = applied_ty;
        }
        let (last_ty, last) = argument(self, count - 1);
        let result_ty = ty.after_arguments(count);
        let result = self.ty(&result_ty);
        let direct = self.label();
        let step = self.label();
        let done = self.label();
        self.branch(&whole, &direct, &step);
        self.begin(&direct);
        let entry = self.value(format!(
            "getelementptr inbounds %tz.closure.desc, ptr {descriptor}, i32 0, i32 3"
        ));
        let code = self.value(format!("load ptr, ptr {entry}"));
        let environment = self.value(format!("extractvalue %tz.closure {callee}, 1"));
        let at_once = self.value(format!(
            "call fastcc {result} {code}({passed}{} {last}, ptr {environment}, i1 {borrowed})",
            self.ty(&last_ty)
        ));
        let direct_end = self.block.clone();
        self.jump(&done);
        self.begin(&step);
        let (stepwise, _) = self.apply_value(&partial, &partial_ty, Some((&last_ty, &last)), false);
        let step_end = self.block.clone();
        self.jump(&done);
        self.begin(&done);
        let value = self.value(format!(
            "phi {result} [ {at_once}, %{direct_end} ], [ {stepwise}, %{step_end} ]"
        ));
        (value, result_ty)
    }

    /// PS05: whether a function value of type `ty` can take `count` arguments in one call: there
    /// are 2 to 4 of them, and the parameters that `ty` names before its result take them all. A
    /// type whose result is a function of another purity (`i64 -> pure (i64 -> i64)`) names one
    /// parameter, and its values return a function after it, so they take one argument at a time.
    fn takes_all(ty: &Type, count: usize) -> bool {
        (2..=4).contains(&count)
            && matches!(ty, Type::Function(parameters, _) if count <= parameters.len())
    }

    /// PS05: whether a call of a function value of type `ty` that is not known passes its `count`
    /// arguments through `apply_all`. No jump leaves the arguments `later`, the ones that are
    /// evaluated after the first, so nothing is to be dropped between two of them.
    fn applies_all<'e>(
        &self,
        ty: &Type,
        count: usize,
        mut later: impl Iterator<Item = &'e TypedExpr>,
    ) -> bool {
        Self::takes_all(ty, count)
            && self.try_targets.is_empty()
            && !later.any(Self::expr_contains_jump)
    }

    /// PS05: whether the function value in the place `callee` lasts until `apply_all` has evaluated
    /// every one of `arguments`. A call that passes them at once reads a `borrowed` environment
    /// after the last of them, where a call that applies them one at a time is done with it after
    /// the first, so none of them may free the lent value. A value that the call owns always lasts.
    fn lends_through(&self, callee: &TypedExpr, arguments: &[TypedExpr], borrowed: bool) -> bool {
        !borrowed || !self.frees_lent(callee, &arguments.iter().collect::<Vec<_>>())
    }

    pub(in crate::llvm) fn comparison_call(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> String {
        if !matches!(callee.kind, TypedExprKind::Function(_))
            && let Some(target) = call_specialization::target_with_fields(
                callee,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
            && target.bound + arguments.len()
                == self.module.functions[target.function].parameters.len()
            && self.closure_unaffected_by(callee, arguments)
            && self.specializations.can_borrow(target, self.module)
            && let Some(call) =
                self.prepare_borrowed_call(callee, target, &arguments.iter().collect::<Vec<_>>())
        {
            let mut operand_cleanup = Vec::new();
            let mut values = Vec::with_capacity(arguments.len());
            for argument in arguments {
                let value = if let TypedExprKind::BorrowOperand(operand) = &argument.kind {
                    self.operand_borrow(argument, operand, &mut operand_cleanup)
                } else {
                    self.expression(argument)
                };
                values.push(value);
            }
            let result = self.emit_borrowed_call(&call, &values);
            self.release_operands(operand_cleanup);
            self.finish_borrowed_call(&call);
            return result;
        }
        let direct = match callee.kind {
            TypedExprKind::Function(FunctionRef::User(id)) => Some(id),
            _ => None,
        };
        if let Some(id) = direct
            && arguments.len() == self.module.functions[id].parameters.len()
            && call_specialization::can_emit_saturated_direct_call(self.module, id)
        {
            let sat = call_specialization::SaturatedDirectCall {
                function: id,
                arguments: arguments.iter().collect(),
                eval_order: (0..arguments.len()).collect(),
            };
            let callbacks = self.collect_specialized_callbacks(&sat);
            if !callbacks.is_empty() {
                return self.emit_saturated_direct_call_with_callbacks(&sat, callbacks);
            }
        }
        let borrowed = self.borrows_callee(callee, arguments, arguments.len());
        let mut function = direct
            .is_none()
            .then(|| self.expression_mode(callee, !borrowed));
        let mut cleanup = Vec::new();
        let mut values = Vec::new();
        for argument in arguments {
            let value = if let TypedExprKind::BorrowOperand(operand) = &argument.kind {
                self.operand_borrow(argument, operand, &mut cleanup)
            } else {
                self.expression(argument)
            };
            values.push(value);
        }
        let result = if direct.is_some() {
            self.comparison_values(callee, &values)
        } else if Self::takes_all(&callee.ty, arguments.len()) {
            let function = function.as_ref().unwrap().clone();
            self.apply_all(
                &function,
                &callee.ty,
                borrowed,
                arguments.len(),
                |_, index| (arguments[index].ty.clone(), values[index].clone()),
            )
            .0
        } else {
            let mut ty = callee.ty.clone();
            for (index, (argument, value)) in arguments.iter().zip(&values).enumerate() {
                let (result, result_type) = self.apply_value(
                    function.as_ref().unwrap(),
                    &ty,
                    Some((&argument.ty, value)),
                    borrowed && index == 0,
                );
                function = Some(result);
                ty = result_type;
            }
            function.unwrap()
        };
        self.release_operands(cleanup);
        result
    }

    /// The borrow of a `BorrowOperand`: a place is borrowed where it is and
    /// any other value is spilled to a slot that `release_operands` drops.
    pub(in crate::llvm) fn operand_borrow(
        &mut self,
        argument: &TypedExpr,
        operand: &TypedExpr,
        cleanup: &mut Vec<(Type, String, String, Vec<Frame>)>,
    ) -> String {
        if argument.ty.is_descriptor_ref() {
            let needs_utf8_resolve = matches!(
                &argument.ty,
                Type::Reference(inner, false) if **inner == Type::Utf8String
            ) && self.uses_sso();
            if self.is_place(operand) {
                if needs_utf8_resolve && operand.ty == Type::Utf8String {
                    if let Some(reference) = Self::shared_array_deref(operand) {
                        self.expression_mode(reference, false)
                    } else {
                        let slot = self.place(operand);
                        self.resolve_utf8_ref_from_ptr(&slot)
                    }
                } else {
                    self.expression_mode(operand, false)
                }
            } else {
                let previous_array = std::mem::replace(&mut self.array_heap_initializer, false);
                let previous_vec = self.vec_max_pushes.take();
                let (value, frames) = self.frame_value(operand);
                self.vec_max_pushes = previous_vec;
                self.array_heap_initializer = previous_array;
                let slot = self.spill(&operand.ty, &value);
                cleanup.push((operand.ty.clone(), slot.clone(), value.clone(), frames));
                if needs_utf8_resolve && operand.ty == Type::Utf8String {
                    self.resolve_utf8_ref_from_ptr(&slot)
                } else {
                    value
                }
            }
        } else if self.is_place(operand) {
            self.place(operand)
        } else {
            let previous_array = std::mem::replace(&mut self.array_heap_initializer, false);
            let previous_vec = self.vec_max_pushes.take();
            let (value, frames) = self.frame_value(operand);
            self.vec_max_pushes = previous_vec;
            self.array_heap_initializer = previous_array;
            let slot = self.spill(&operand.ty, &value);
            cleanup.push((operand.ty.clone(), slot.clone(), value, frames));
            slot
        }
    }

    pub(in crate::llvm) fn release_operands(
        &mut self,
        cleanup: Vec<(Type, String, String, Vec<Frame>)>,
    ) {
        for (ty, slot, value, frames) in cleanup {
            if self.is_unowned_ssa(&ty, &value) {
                for frame in &frames {
                    self.end_frame(frame);
                }
                continue;
            }
            self.drop_framed(&ty, &value, &frames);
            self.zero_dropped(None, &ty, &slot);
        }
    }

    fn try_emit_std_len(
        &mut self,
        id: usize,
        function: &CheckedFunction,
        arg: &TypedExpr,
    ) -> Option<String> {
        if self.debug_scope.is_some()
            || function.origin.module != ModuleOrigin::Std
            || !(function.name == "len" || function.name.starts_with("len.$mono."))
            || function.signature.parameters.len() != 1
            || function.signature.result != Type::I64
        {
            return None;
        }
        let peeled = Self::peel_ref_operand(arg);
        match (function.module.as_str(), &function.signature.parameters[0]) {
            ("String", Type::Reference(inner, false)) if **inner == Type::String => {
                self.cover_call(id);
                if peeled.ty == Type::String {
                    return Some(self.emit_string_length(peeled));
                }
                Some(self.with_temp_scope(|this| {
                    let ptr_val = this.expression(arg);
                    let loaded = this.value(format!("load %tz.string, ptr {ptr_val}"));
                    let word = this.string_word(&Type::String, &loaded);
                    this.assume_length(&word);
                    this.string_count(&Type::String, &word)
                }))
            }
            ("Utf8String", Type::Reference(inner, false)) if **inner == Type::Utf8String => {
                self.cover_call(id);
                if peeled.ty == Type::Utf8String {
                    return Some(self.emit_string_length(peeled));
                }
                Some(self.with_temp_scope(|this| {
                    let loaded = this.expression_mode(arg, false);
                    let word = this.string_word(&Type::Utf8String, &loaded);
                    this.assume_length(&word);
                    this.string_count(&Type::Utf8String, &word)
                }))
            }
            ("Array", param)
                if matches!(param, Type::Reference(_, false))
                    && param.slice_element().is_some() =>
            {
                self.cover_call(id);
                if matches!(peeled.ty, Type::Array(_) | Type::FixedArray(..)) {
                    return Some(self.emit_array_length(peeled));
                }
                Some(self.with_temp_scope(|this| {
                    let desc = this.expression_mode(arg, false);
                    let length = this.value(format!("extractvalue %tz.array {desc}, 1"));
                    this.assume_length(&length);
                    length
                }))
            }
            _ => None,
        }
    }

    #[inline(never)]
    pub(in crate::llvm) fn call(&mut self, callee: &TypedExpr, arguments: &[TypedExpr]) -> String {
        // E12 D9 / W01 / W24: callback externs and extern views have no function body and lower inline.
        if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind
            && let TypedExprKind::HostCall(import, _) = &self.module.functions[id].body.kind
        {
            if let Some(data) = &import.data {
                return self.data_symbol(
                    data,
                    arguments,
                    &self.module.functions[id].signature.result,
                    self.module.functions[id].span,
                );
            }
            if let Some(direction) = import.view {
                return self.extern_view(
                    direction,
                    arguments,
                    &self.module.functions[id].signature.result,
                );
            }
            // M02, W25: a message send or COM slot call lowers where it is called, like a callback extern.
            if import.callbacks || import.objc.is_some() || import.com.is_some() {
                return self.host_call(
                    import,
                    arguments,
                    &self.module.functions[id].signature.result,
                );
            }
        }
        if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
            let function = &self.module.functions[id];
            if let [arg] = arguments
                && let Some(length) = self.try_emit_std_len(id, function, arg)
            {
                return length;
            }
            if arguments.len() == 1
                && call_specialization::is_domain_run_wrapper(function)
                && self.specializations.eligible[id]
                    .contains(&call_specialization::CallbackSlot::direct(0))
                && let Some(value) = self.domain_run_call(id, &arguments[0])
            {
                return value;
            }
            if let Some(instance) = call_specialization::builtin_wrapper(function)
                && call_specialization::is_inline_higher_order_builtin(instance.builtin)
                && arguments.len() == function.parameters.len()
            {
                return self.higher_order_builtin_call(instance, &callee.ty, arguments);
            }
        }
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && call_specialization::is_inline_higher_order_builtin(instance.builtin)
            && arguments.len() == instance.builtin.scheme().parameters.len()
            && (!self.known_closures.is_empty() || !self.borrowed_locals.is_empty())
        {
            return self.higher_order_builtin_call(instance, &callee.ty, arguments);
        }
        if let Some(result) = self.try_emit_direct_output(callee, arguments) {
            return result;
        }
        if let Some(result) = self.try_emit_direct_io_call(callee, arguments) {
            return result;
        }
        if let Some(result) = self.try_emit_fused_string_join_call(callee, arguments) {
            return result;
        }
        if let Some(result) = self.try_emit_fast_string_find_from(callee, arguments) {
            return result;
        }
        // PR34 + PM33: direct comparator calls, last-use/rvalue buffer theft (`CloneInput` ->
        // `StealOwned`), and single-scratch in-place `Array.sort_with_mut` (`InPlaceMut`) for
        // `Array.__sort_with`, `Array.__sort_with_value`, `Array.__sort_with_value_mut`, and their
        // thin 2-argument forwarding wrappers (`Array.sort_with`, `Array.sort_with_mut`). Must run
        // before the generic `BorrowOperand` -> `comparison_call` fallback so temporary rvalues
        // such as `indices keys.length` and `make_items n` steal their buffers instead of cloning.
        if let Some(result) = self.try_emit_array_sort_call(callee, arguments) {
            return result;
        }
        if let Some(result) = self.try_emit_list_skip_call(callee, arguments) {
            return result;
        }
        // W25 / GD26: the built-ins of `Com` lower inline at their call sites, including when
        // `Com.clone` or `Com.cast` receives a temporary `BorrowOperand`.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin.is_com()
        {
            let result = callee.ty.after_arguments(arguments.len());
            return self.com_builtin(instance, arguments, &result);
        }
        if arguments
            .iter()
            .any(|argument| matches!(argument.kind, TypedExprKind::BorrowOperand(_)))
        {
            return self.comparison_call(callee, arguments);
        }
        // A14: `Dyn.of value` stores the value with its vtable, or upcasts a dyn value.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin == Builtin::DynOf
            && let [value] = arguments
        {
            return self.dyn_of(instance, value);
        }
        // M01, M03, M04: the functions of the built-in module `ObjC` lower inline; only a direct
        // call names one.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin.is_objc()
        {
            if instance.builtin == Builtin::ObjcSetState
                && let [key, object] = arguments
            {
                return self.objc_set_state(instance, key, object);
            }
            if instance.builtin == Builtin::ObjcBlock
                && let [fn_arg, key_arg] = arguments
            {
                let result = callee.ty.after_arguments(2);
                return self.objc_make_block(instance, fn_arg, key_arg, &result);
            }
            if instance.builtin == Builtin::ObjcCallBlock {
                let result = callee.ty.after_arguments(arguments.len());
                return self.objc_call_block(instance, arguments, &result);
            }
            if let [argument] = arguments {
                let result = callee.ty.after_arguments(1);
                return self.objc_builtin(instance, argument, &result);
            }
        }
        // W22: `FnPtr.of target` produces the static C callback wrapper address of `target`.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin == Builtin::FnPtrOf
            && let [target] = arguments
        {
            let mut target = target;
            while let TypedExprKind::Cast(inner) = &target.kind {
                target = inner;
            }
            let TypedExprKind::Function(FunctionRef::User(id)) = target.kind else {
                unreachable!("validate_callbacks checked FnPtr.of argument");
            };
            self.globals.callbacks.insert(id);
            return format!("@tz.callback.{}", self.globals.function_name(id));
        }
        // A16, PB46: a direct `FixedArray.init f` fills the array in place, calling a known `f`
        // directly or using `@llvm.memset` for a constant initializer.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && instance.builtin == Builtin::FixedArrayInit
            && let [initializer] = arguments
        {
            let ty = callee.ty.after_arguments(1);
            let slot = self.emit_fixed_array_init_slot(&ty, initializer);
            return self.value(format!("load {}, ptr {slot}", self.ty(&ty)));
        }
        // A23 D8: a full application of `Int.wrapping_add x y` (or `wrapping_sub`, `wrapping_mul`,
        // `wrapping_neg`) is the operator's instruction without flags, as `Add.add` is (PR02 D10):
        // here in the body of its `$builtin` wrapper, and below in a direct call of the wrapper.
        if let TypedExprKind::Function(FunctionRef::Builtin(instance)) = &callee.kind
            && let Some(value) = self.wrapping_call(instance.builtin, arguments)
        {
            return value;
        }
        if !self.globals.wasm
            && let Some(vector) = Self::simd_mask_splat_target(self.module, callee, arguments.len())
        {
            let scalar = self.expression(&arguments[0]);
            let value = self.simd_splat(vector, &scalar);
            if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
                self.cover_call(id);
            }
            return value;
        }
        // Emit direct SIMD comparison calls (`Simd.eq`/`ne`/`lt`/`le`/`gt`/`ge`) inline on native
        // targets, matching SIMD arithmetic operators and avoiding `<N x i1>` call returns that
        // crash LLVM 21-22's x86-64 AVX-512 FastISel at `-O0` (while avoiding LLVM 22's WebAssembly
        // simd128 FastISel bug that miscompiles inline `fcmp <4 x float>` to `f32.eq` at `-O0`).
        if !self.globals.wasm
            && let Some((builtin, vector)) =
                Self::simd_compare_target(self.module, callee, arguments.len())
        {
            let left = self.expression(&arguments[0]);
            let right = self.expression(&arguments[1]);
            let value = self.simd_compare(builtin, vector, &left, &right);
            if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
                self.cover_call(id);
            }
            return value;
        }
        if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
            let function = &self.module.functions[id];
            if arguments.len() == 1 && call_specialization::is_identity(function) {
                let value = self.expression(&arguments[0]);
                self.cover_call(id);
                return value;
            }
            // PR02 D10: a direct `Add.add x y` (or `Sub.sub`, `Mul.mul`) on numbers is `x + y`.
            if arguments.len() == 2
                && let Some(operator) = call_specialization::intrinsic_operation(function)
            {
                let value = self.binary(operator, &arguments[0], &arguments[1]);
                self.cover_call(id);
                return value;
            }
            if arguments.len() == function.parameters.len()
                && let Some(builtin) = call_specialization::wrapping_builtin(function)
                && let Some(value) = self.wrapping_call(builtin, arguments)
            {
                return value;
            }
            // F19: a `Simd.load`/`Simd.store` that the range facts prove in range has no check.
            if let Some((builtin, vector)) =
                crate::ranges::simd_access(self.module, callee, arguments.len())
                && self.ranges.access_in_bounds(&arguments[1])
            {
                let value = self.unchecked_simd_access(builtin, vector, arguments);
                self.cover_call(id);
                return value;
            }
            // PR15: so has a `Bytes` word load or store.
            if let Some((builtin, _)) =
                crate::ranges::bytes_access(self.module, callee, arguments.len())
                && self.ranges.access_in_bounds(&arguments[0])
            {
                let value = self.unchecked_bytes_access(builtin, arguments);
                self.cover_call(id);
                return value;
            }
            // PR24 + PS15: proven-in-bounds `Vec.at`, `Vec.get`, and `Vec.at_mut` (`Vec.__at_mut`).
            if let Some((builtin, element)) =
                crate::ranges::vec_indexed_access(self.module, callee, arguments.len())
                && self.ranges.access_in_bounds(&arguments[0])
            {
                let value = match builtin {
                    Builtin::VecAt => self.unchecked_vec_at(element, arguments),
                    Builtin::VecAtMut => self.unchecked_vec_at_mut(element, arguments),
                    Builtin::VecGet => {
                        let result_ty = self.module.functions[id].signature.result.clone();
                        self.unchecked_vec_get(element, &result_ty, arguments)
                    }
                    _ => unreachable!(),
                };
                self.cover_call(id);
                return value;
            }
            // PR31: inline scalar field loads for `Vec.len`, `Vec.cap`, and `Vec.is_empty`
            // so `Vec.len` matches `.length` and unifies with `v[i]` in EarlyCSE before CVP.
            if arguments.len() == 1
                && let Some(
                    builtin @ (Builtin::VecLength | Builtin::VecCapacity | Builtin::VecIsEmpty),
                ) = crate::kg::sites::called_builtin(self.module, callee)
            {
                let temporary_base = self.temporaries.len();
                let vec_ptr = self.expression(&arguments[0]);
                let part = if builtin == Builtin::VecCapacity {
                    2
                } else {
                    1
                };
                let field = self.value(format!(
                    "getelementptr inbounds %tz.vec, ptr {vec_ptr}, i32 0, i32 {part}"
                ));
                let size = self.value(format!("load i64, ptr {field}"));
                if builtin == Builtin::VecLength {
                    self.assume_length(&size);
                }
                let value = if builtin == Builtin::VecIsEmpty {
                    self.value(format!("icmp eq i64 {size}, 0"))
                } else {
                    size
                };
                self.temporaries.truncate(temporary_base);
                self.cover_call(id);
                return value;
            }
        }
        if matches!(callee.kind, TypedExprKind::Call(..))
            && let Some(sat) =
                call_specialization::as_saturated_call_parts(callee, arguments, self.module)
            && call_specialization::can_emit_saturated_direct_call(self.module, sat.function)
        {
            return self.emit_saturated_direct_call(&sat);
        }
        if !matches!(callee.kind, TypedExprKind::Function(_))
            && let Some((head, target, all_args)) = call_specialization::chained_closure_call_parts(
                callee,
                arguments,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
            && self.closure_unaffected_by_iter(head, all_args.iter().copied())
            && self.specializations.can_borrow(target, self.module)
        {
            let eval_order: Vec<usize> = (0..all_args.len()).collect();
            if let Some(value) =
                self.borrowed_call_ordered(head, target, &all_args, &eval_order, false)
            {
                return value;
            }
        }
        if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
            let function = &self.module.functions[id];
            if arguments.len() < function.parameters.len() {
                let values: Vec<_> = arguments
                    .iter()
                    .map(|argument| self.expression(argument))
                    .collect();
                return self.make_closure(id, &values);
            }
            if arguments.len() == function.parameters.len()
                && call_specialization::can_emit_saturated_direct_call(self.module, id)
            {
                let sat = call_specialization::SaturatedDirectCall {
                    function: id,
                    arguments: arguments.iter().collect(),
                    eval_order: (0..arguments.len()).collect(),
                };
                return self.emit_saturated_direct_call(&sat);
            }
        }
        let known = match &callee.kind {
            &TypedExprKind::Function(FunctionRef::User(id)) => {
                let function = &self.module.functions[id];
                let symbol = format!("@tz.fn.{}", self.globals.function_name(id));
                Some((symbol, function.signature.clone(), Some(id)))
            }
            TypedExprKind::Function(FunctionRef::Builtin(instance)) => {
                let count = instance.builtin.scheme().parameters.len();
                debug_assert!(
                    count <= arguments.len(),
                    "builtin wrappers apply every parameter"
                );
                let Type::Function(parameters, _) = &callee.ty else {
                    unreachable!("a builtin is a function")
                };
                let signature = crate::check::Signature {
                    parameters: parameters[..count].to_vec(),
                    result: callee.ty.after_arguments(count),
                };
                // The convention variants of an instance are one definition (A29).
                self.builtins
                    .entry(BuiltinInstance {
                        builtin: instance.builtin,
                        types: instance.types.iter().map(codegen_identity).collect(),
                    })
                    .or_insert_with(|| codegen_identity(&callee.ty));
                Some((builtin_symbol(instance, self.module), signature, None))
            }
            _ => None,
        };
        let mut borrowed = false;
        let mut whole = true;
        let (mut value, mut ty, consumed) = if let Some((symbol, signature, function)) = known {
            let temporary_base = self.temporaries.len();
            let count = signature.parameters.len();
            let direct_args = &arguments[..count];
            let mut owned_args = self.begin_owned_call_args();
            let mut values = Vec::new();
            let direct_refs: Vec<&TypedExpr> = direct_args.iter().collect();
            for (index, argument) in direct_args.iter().enumerate() {
                if let Some(id) = function {
                    match facts::promoted_param(&signature.parameters[index], self.module) {
                        Some(facts::PromotedParam::ReadOnlyByVal { align, .. }) => {
                            let ptr = if !symbol.starts_with("@tz.specialized.")
                                && self.globals.is_tail_reusable_byval(id, index)
                            {
                                self.eval_tail_reusable_byval_argument(
                                    argument,
                                    align,
                                    &mut owned_args,
                                )
                            } else {
                                self.eval_promoted_argument(argument, index, direct_args)
                            };
                            values.push(format!("ptr {ptr}"));
                            continue;
                        }
                        Some(facts::PromotedParam::OwnedMove { align, .. }) => {
                            let order: Vec<usize> = (0..count).collect();
                            let ptr = self.eval_owned_promoted_argument(
                                &direct_refs,
                                &order,
                                index,
                                align,
                                &mut owned_args,
                            );
                            values.push(format!("ptr {ptr}"));
                            continue;
                        }
                        None => {}
                    }
                }
                let value = self.expression(argument);
                values.push(format!("{} {value}", self.ty(&argument.ty)));
            }
            self.disarm_owned_call_args(&owned_args);
            let value = if let Some(id) = function {
                self.emit_fastcc_call(id, 0, &symbol, &values, None)
            } else {
                let values = values.join(", ");
                self.value(format!(
                    "call {} {symbol}({values})",
                    self.ty(&signature.result)
                ))
            };
            self.end_owned_call_args(&owned_args);
            self.temporaries.truncate(temporary_base);
            self.remember_temporary(&signature.result, &value, &[]);
            (value, signature.result, count)
        } else {
            borrowed = self.borrows_callee(callee, arguments, arguments.len().min(1));
            whole = self.lends_through(callee, arguments, borrowed);
            let value = self.expression_mode(callee, !borrowed);
            if arguments.is_empty() {
                return self.apply_value(&value, &callee.ty, None, borrowed).0;
            }
            (value, callee.ty.clone(), 0)
        };
        let rest = &arguments[consumed..];
        if whole && self.applies_all(&ty, rest.len(), rest.iter().skip(1)) {
            let (result, result_ty) =
                self.apply_all(&value, &ty, borrowed, rest.len(), |emitter, index| {
                    let next = emitter.expression(&rest[index]);
                    emitter.forget_temporary(&next);
                    (rest[index].ty.clone(), next)
                });
            if !borrowed {
                self.forget_temporary(&value);
            }
            self.remember_temporary(&result_ty, &result, &[]);
            return result;
        }
        for argument in rest {
            let next = self.expression(argument);
            let callee = value.clone();
            (value, ty) = self.apply_value(&value, &ty, Some((&argument.ty, &next)), borrowed);
            self.forget_temporary(&next);
            if !borrowed {
                self.forget_temporary(&callee);
            }
            self.remember_temporary(&ty, &value, &[]);
            borrowed = false;
        }
        value
    }

    /// PS06 (FP-C06): collects known closure targets stored in fields of a record/tuple initializer
    /// (or copied from an existing local) so passing `ref s` or `s` specializes on its callbacks.
    fn collect_binding_field_closures(
        &self,
        expr: &TypedExpr,
        path: &mut Vec<usize>,
        out: &mut Vec<(Vec<usize>, ClosureTarget)>,
    ) {
        let mut inner = expr;
        while let TypedExprKind::Block { bindings, result } = &inner.kind {
            if !bindings.is_empty() {
                break;
            }
            inner = result;
        }
        if path.is_empty()
            && let TypedExprKind::Local(src_id) = inner.kind
        {
            for ((local_id, field_path), &target) in &self.known_field_closures {
                if *local_id == src_id {
                    out.push((field_path.clone(), target));
                }
            }
            return;
        }
        if path.len() < 8 {
            match &inner.kind {
                TypedExprKind::Record(fields) if !inner.ty.has_user_drop(&self.module.types()) => {
                    for (field_index, field_expr) in fields {
                        path.push(*field_index);
                        self.collect_binding_field_closures(field_expr, path, out);
                        path.pop();
                    }
                    return;
                }
                TypedExprKind::Tuple(elements) => {
                    for (index, elem_expr) in elements.iter().enumerate() {
                        path.push(index);
                        self.collect_binding_field_closures(elem_expr, path, out);
                        path.pop();
                    }
                    return;
                }
                _ => {}
            }
        }
        if !path.is_empty()
            && matches!(inner.ty, Type::Function(..))
            && let Some(target) = call_specialization::target_with_fields(
                inner,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
        {
            out.push((path.clone(), target));
        }
    }

    /// PS06 (FP-C23): lowers `IO.run (f args...)` inside specialized higher-order `IO` combinators
    /// directly to the lifted body of `f`'s `IO.thunk` without building an `IO` closure thunk.
    fn try_emit_direct_io_call(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<String> {
        if self.counted {
            return None;
        }
        let TypedExprKind::Function(FunctionRef::User(run_id)) = callee.kind else {
            return None;
        };
        if !io_direct::is_io_run(&self.module.functions[run_id]) {
            return None;
        }
        let [action] = arguments else {
            return None;
        };
        let (head, target, call_args, eval_order) = call_specialization::chained_closure_call(
            action,
            &self.known_closures,
            &self.known_field_closures,
            self.module,
        )?;
        if matches!(action.kind, TypedExprKind::Binary(BinaryOp::Pipe, ..)) && !self.is_place(head)
        {
            return None;
        }
        let direct =
            io_direct::direct_io_function(&self.module.functions[target.function], self.module)?;
        let types = self.module.types();
        let watches = !self.globals.consuming_calls;
        if watches
            && (direct
                .captures
                .iter()
                .any(|capture| io_direct::seen_to_drop(&capture.ty, &types))
                || !io_direct::drops_unseen(self.function, &types, &|_| None))
        {
            return None;
        }
        let arg_ok = call_args.iter().enumerate().all(|(idx, arg)| {
            direct.sources.contains(&(target.bound + idx)) || io_direct::is_idle(arg, &types)
        });
        if !arg_ok {
            return None;
        }
        let env_count = direct
            .sources
            .iter()
            .filter(|&&source| source < target.bound)
            .count();
        let lambda_target = ClosureTarget {
            function: direct.lambda,
            bound: env_count,
        };
        if !self.specializations.can_borrow(lambda_target, self.module)
            || !self.closure_unaffected_by_iter(head, call_args.iter().copied())
        {
            return None;
        }
        let symbol = self.reserve_borrowed_symbol(lambda_target)?;
        let mut borrowed = self.materialize_borrowed_call(head, target, symbol.clone(), &call_args);
        borrowed.captures = direct.sources[..env_count]
            .iter()
            .map(|&source| borrowed.captures[source].clone())
            .collect();
        borrowed.target = lambda_target;
        let mut operand_cleanup = Vec::new();
        let mut evaluated: Vec<Option<String>> = vec![None; call_args.len()];
        for &idx in &eval_order {
            if !direct.sources.contains(&(target.bound + idx)) {
                continue;
            }
            let arg = call_args[idx];
            let val = if let TypedExprKind::BorrowOperand(operand) = &arg.kind {
                self.operand_borrow(arg, operand, &mut operand_cleanup)
            } else {
                self.expression(arg)
            };
            evaluated[idx] = Some(val);
        }
        let mut passed_args: Vec<String> = direct.sources[env_count..]
            .iter()
            .map(|&source| {
                evaluated[source - target.bound]
                    .take()
                    .expect("direct IO source argument evaluated")
            })
            .collect();
        passed_args.push("0".to_owned());
        let result = self.emit_borrowed_call(&borrowed, &passed_args);
        self.release_operands(operand_cleanup);
        self.finish_borrowed_call(&borrowed);
        Some(result)
    }

    /// `--report specialization` (GE19): the closure `callback`, which this call of `callee` knows,
    /// keeps its closure call for `reason`.
    fn report_excluded_callback(&self, callee: usize, callback: &TypedExpr, reason: Exclusion) {
        if optimization_report::collecting()
            && call_specialization::target_with_fields(
                callback,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
            .is_some()
        {
            optimization_report::excluded_callback(
                self.module,
                self.function,
                callee,
                callback.span,
                reason,
            );
        }
    }

    pub(in crate::llvm) fn collect_specialized_callbacks(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
    ) -> Vec<(call_specialization::CallbackSlot, ClosureTarget)> {
        let mut callbacks = Vec::new();
        for slot in self.specializations.eligible[sat.function].clone() {
            let Some(step) = sat.eval_order.iter().position(|&idx| idx == slot.param) else {
                continue;
            };
            let argument = sat.arguments[slot.param];
            if slot.path.is_empty() {
                // PS05: a read callback parameter borrows its operand. A temporary closure is then
                // dropped with the callbacks (`finish_direct_call`), before the other borrowed
                // operands, so its captures must not run code when they are dropped.
                let (callback, lent) = match &argument.kind {
                    TypedExprKind::BorrowOperand(operand)
                    | TypedExprKind::Borrow(operand, false) => (operand.as_ref(), true),
                    _ => (argument, false),
                };
                let later: Vec<&TypedExpr> = sat.eval_order[step + 1..]
                    .iter()
                    .map(|&later| sat.arguments[later])
                    .collect();
                if !self.closure_unmutated_by(callback, &later)
                    || self.frees_closure(callback, &later)
                {
                    self.report_excluded_callback(sat.function, callback, Exclusion::Mutated);
                    continue;
                }
                if let Some(target) = call_specialization::target_with_fields(
                    callback,
                    &self.known_closures,
                    &self.known_field_closures,
                    self.module,
                ) && self.specializations.can_borrow(target, self.module)
                    && (!lent
                        || self.is_place(callback)
                        || !self.module.functions[target.function].signature.parameters
                            [..target.bound]
                            .iter()
                            .any(|ty| ty.drop_runs_code(&self.module.types())))
                {
                    callbacks.push((slot, target));
                } else {
                    self.report_excluded_callback(sat.function, callback, Exclusion::Captures);
                }
            } else {
                let (inner_place, is_borrow) = match &argument.kind {
                    TypedExprKind::Borrow(inner, _) | TypedExprKind::BorrowOperand(inner) => {
                        (inner.as_ref(), true)
                    }
                    _ => (argument, false),
                };
                if (is_borrow || matches!(argument.kind, TypedExprKind::Local(_)))
                    && let Some((local_id, mut full_path)) =
                        call_specialization::place_path(inner_place)
                {
                    full_path.extend_from_slice(&slot.path);
                    if let Some(&target) = self.known_field_closures.get(&(local_id, full_path)) {
                        let later_mutates = sat.eval_order[step + 1..].iter().any(|&later| {
                            call_specialization::may_mutate(sat.arguments[later], self.module)
                        });
                        if !later_mutates && self.specializations.can_borrow(target, self.module) {
                            callbacks.push((slot, target));
                        }
                        continue;
                    }
                }
                if let Some((cb_expr, trailing)) =
                    call_specialization::extract_callback_expr_at_path(
                        argument,
                        &slot.path,
                        self.module,
                    )
                {
                    let later: Vec<&TypedExpr> = trailing
                        .into_iter()
                        .chain(
                            sat.eval_order[step + 1..]
                                .iter()
                                .map(|&later| sat.arguments[later]),
                        )
                        .collect();
                    if !self.closure_unmutated_by(cb_expr, &later)
                        || self.frees_closure(cb_expr, &later)
                    {
                        self.report_excluded_callback(sat.function, cb_expr, Exclusion::Mutated);
                        continue;
                    }
                    if let Some(target) = call_specialization::target_with_fields(
                        cb_expr,
                        &self.known_closures,
                        &self.known_field_closures,
                        self.module,
                    ) && self.specializations.can_borrow(target, self.module)
                    {
                        callbacks.push((slot, target));
                    } else {
                        self.report_excluded_callback(sat.function, cb_expr, Exclusion::Captures);
                    }
                }
            }
        }
        callbacks
    }

    fn emit_saturated_direct_call(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
    ) -> String {
        let callbacks = self.collect_specialized_callbacks(sat);
        self.emit_saturated_direct_call_with_callbacks(sat, callbacks)
    }

    fn emit_saturated_direct_call_into(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
        dest_sret: Option<&str>,
    ) -> String {
        let callbacks = self.collect_specialized_callbacks(sat);
        self.emit_saturated_direct_call_with_callbacks_into(sat, callbacks, dest_sret)
    }

    fn emit_saturated_direct_call_with_callbacks(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
        callbacks: Vec<(call_specialization::CallbackSlot, ClosureTarget)>,
    ) -> String {
        self.emit_saturated_direct_call_with_callbacks_into(sat, callbacks, None)
    }

    fn emit_saturated_direct_call_with_callbacks_into(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
        callbacks: Vec<(call_specialization::CallbackSlot, ClosureTarget)>,
        dest_sret: Option<&str>,
    ) -> String {
        let result_ty = &self.module.functions[sat.function].signature.result;
        let result = match self.globals.convention(self.module, sat.function, 0) {
            Some(convention) => self.call_for_value(sat, callbacks, &convention, dest_sret),
            None => {
                let mut call = self.prepare_direct_call(sat, callbacks, None, &[]);
                let scratch = (!call.symbol.starts_with("@tz.specialized."))
                    .then(|| self.globals.tail_scratch.scratch_bytes(sat.function))
                    .flatten()
                    .map(|bytes| {
                        let buf = self.fresh();
                        self.allocas
                            .push(format!("{buf} = alloca [{bytes} x i8], align 16"));
                        self.emit_lifetime_start_unsized(&buf);
                        call.values.push(format!("ptr {buf}"));
                        buf
                    });
                let result =
                    self.emit_returning_call(result_ty, &call.symbol, &call.values, dest_sret);
                if let Some(buf) = scratch {
                    self.emit_lifetime_end_unsized(&buf);
                }
                self.finish_direct_call(call);
                result
            }
        };
        if dest_sret.is_none() {
            self.remember_temporary(result_ty, &result, &[]);
        }
        result
    }

    /// Evaluates the arguments of the direct call `sat`. Those that come back by `convention` go to
    /// the `places` of their parts of the result.
    pub(in crate::llvm) fn prepare_direct_call(
        &mut self,
        sat: &call_specialization::SaturatedDirectCall<'_>,
        mut callbacks: Vec<(call_specialization::CallbackSlot, ClosureTarget)>,
        convention: Option<&Convention>,
        places: &[Option<forward::Slot>],
    ) -> PreparedCall {
        let id = sat.function;
        let signature = self.module.functions[id].signature.clone();
        let types = self.module.types();
        let mut rule1_slots = BTreeSet::new();
        let mut any_rule2 = false;
        for (slot, _) in &callbacks {
            // PS05: the caller of a read callback parameter keeps the function value that it lends.
            let lent = slot.path.is_empty()
                && matches!(signature.parameters[slot.param], Type::Reference(..));
            let is_rule1 = lent
                || (self.specializations.keeps_last[id].contains(slot)
                    && !signature.parameters[..slot.param]
                        .iter()
                        .any(|ty| ty.drop_runs_code(&types))
                    && !call_specialization::sibling_drop_runs_code(
                        &signature.parameters[slot.param],
                        &slot.path,
                        &types,
                    ));
            if is_rule1 {
                rule1_slots.insert(slot.clone());
            } else {
                any_rule2 = true;
            }
        }
        let mut room_reservation = None;
        if !callbacks.is_empty() {
            let key_no_owned = Specialization {
                function: id,
                callbacks: callbacks.clone(),
                borrowed: 0,
                owned_captures: Vec::new(),
            };
            match self.specializations.reserve_room(
                self.globals.deferred.is_some(),
                &key_no_owned,
                any_rule2,
            ) {
                Some(reservation) => room_reservation = Some(reservation),
                None => callbacks.clear(),
            }
        }
        let temporary_base = self.temporaries.len();
        let lent_base = self.lent_closures.len();
        let mut operand_cleanup = Vec::new();
        let mut callback_cleanup: Vec<Vec<(Type, String, Vec<Frame>)>> = Vec::new();
        let mut owned_captures_map: BTreeMap<call_specialization::CallbackSlot, Vec<usize>> =
            BTreeMap::new();
        let mut owned_temp_vals: Vec<String> = Vec::new();
        let mut owned_args = self.begin_owned_call_args();
        let mut values = vec![String::new(); signature.parameters.len()];
        for (step, &param_index) in sat.eval_order.iter().enumerate() {
            let argument = sat.arguments[param_index];
            let active_paths: Vec<(Vec<usize>, ClosureTarget)> = callbacks
                .iter()
                .filter(|(slot, _)| slot.param == param_index)
                .map(|(slot, target)| (slot.path.clone(), *target))
                .collect();
            if !active_paths.is_empty() {
                let rule1_paths: BTreeSet<Vec<usize>> = rule1_slots
                    .iter()
                    .filter(|slot| slot.param == param_index)
                    .map(|slot| slot.path.clone())
                    .collect();
                let mut owned_out: BTreeMap<Vec<usize>, Vec<usize>> = BTreeMap::new();
                let later: Vec<&TypedExpr> = sat.eval_order[step + 1..]
                    .iter()
                    .map(|&idx| sat.arguments[idx])
                    .collect();
                let value = self.eval_specialized_arg(
                    argument,
                    &active_paths,
                    &[],
                    &rule1_paths,
                    &later,
                    &mut callback_cleanup,
                    &mut operand_cleanup,
                    &mut owned_out,
                    &mut owned_temp_vals,
                );
                for (path, mut indices) in owned_out {
                    if !indices.is_empty() {
                        indices.sort_unstable();
                        indices.dedup();
                        owned_captures_map.insert(
                            call_specialization::CallbackSlot {
                                param: param_index,
                                path,
                            },
                            indices,
                        );
                    }
                }
                if let Some(promoted) =
                    facts::promoted_param(&signature.parameters[param_index], self.module)
                {
                    let align = match promoted {
                        facts::PromotedParam::ReadOnlyByVal { align, .. }
                        | facts::PromotedParam::OwnedMove { align, .. } => align,
                    };
                    let slot = self.slot_aligned(&argument.ty, align);
                    self.emit_lifetime_start_unsized(&slot);
                    self.instruction(format!(
                        "store {} {value}, ptr {slot}",
                        self.ty(&argument.ty)
                    ));
                    self.forget_temporary(&value);
                    let borrowed_paths: Vec<Vec<usize>> = active_paths
                        .iter()
                        .filter(|(p, _)| !p.is_empty())
                        .map(|(p, _)| p.clone())
                        .collect();
                    self.stage_owned_call_slot(
                        &mut owned_args,
                        &slot,
                        &argument.ty,
                        (!borrowed_paths.is_empty()).then_some(borrowed_paths),
                    );
                    values[param_index] = format!("ptr {slot}");
                } else {
                    values[param_index] = format!("{} {value}", self.ty(&argument.ty));
                }
            } else if let TypedExprKind::BorrowOperand(operand) = &argument.kind {
                let value = self.operand_borrow(argument, operand, &mut operand_cleanup);
                values[param_index] = format!("{} {value}", self.ty(&argument.ty));
            } else if let Some(part) =
                convention.and_then(|convention| convention.part_in(param_index))
            {
                let slot = self.argument_in_place(
                    &sat.arguments,
                    &sat.eval_order,
                    param_index,
                    places.get(part).and_then(Option::as_ref),
                    &mut owned_args,
                );
                values[param_index] = format!("ptr {slot}");
            } else if callbacks.is_empty()
                && let Some(spec) = self
                    .globals
                    .tail_scratch
                    .scalar_param(id, param_index)
                    .cloned()
            {
                let scalars = self.emit_scalarized_argument(argument, &spec);
                values[param_index] = scalars.join(", ");
            } else if let Some(promoted) =
                facts::promoted_param(&signature.parameters[param_index], self.module)
            {
                let ptr = match promoted {
                    facts::PromotedParam::ReadOnlyByVal { align, .. } => {
                        if callbacks.is_empty()
                            && self.globals.is_tail_reusable_byval(id, param_index)
                        {
                            self.eval_tail_reusable_byval_argument(argument, align, &mut owned_args)
                        } else {
                            self.eval_promoted_argument_ordered(
                                argument,
                                param_index,
                                step,
                                &sat.arguments,
                                &sat.eval_order,
                            )
                        }
                    }
                    facts::PromotedParam::OwnedMove { align, .. } => self
                        .eval_owned_promoted_argument(
                            &sat.arguments,
                            &sat.eval_order,
                            param_index,
                            align,
                            &mut owned_args,
                        ),
                };
                values[param_index] = format!("ptr {ptr}");
            } else {
                let value = self.expression(argument);
                values[param_index] = format!("{} {value}", self.ty(&argument.ty));
            }
        }
        let symbol = if callbacks.is_empty() {
            debug_assert!(room_reservation.is_none());
            format!("@tz.fn.{}", self.globals.function_name(id))
        } else {
            if let Some(reservation) = room_reservation.take() {
                self.specializations.release_room(reservation);
            }
            let owned_captures: Vec<(call_specialization::CallbackSlot, Vec<usize>)> =
                owned_captures_map.into_iter().collect();
            self.specializations
                .request_symbol(
                    self.globals,
                    Specialization {
                        function: id,
                        callbacks,
                        borrowed: 0,
                        owned_captures,
                    },
                )
                .expect("specialization budget checked upfront")
        };
        self.lent_closures.truncate(lent_base);
        self.disarm_owned_call_args(&owned_args);
        PreparedCall {
            symbol,
            values,
            owned_args,
            operand_cleanup,
            callback_cleanup,
            temporary_base,
        }
    }

    /// Ends what the arguments of `call` needed until the callee returned.
    pub(in crate::llvm) fn finish_direct_call(&mut self, call: PreparedCall) {
        self.end_owned_call_args(&call.owned_args);
        for group in call.callback_cleanup.iter().rev() {
            for (ty, value, frames) in group {
                self.drop_framed(ty, value, frames);
            }
        }
        self.release_operands(call.operand_cleanup);
        self.temporaries.truncate(call.temporary_base);
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn eval_specialized_arg(
        &mut self,
        expression: &TypedExpr,
        active_paths: &[(Vec<usize>, ClosureTarget)],
        full_path: &[usize],
        rule1_paths: &BTreeSet<Vec<usize>>,
        later: &[&TypedExpr],
        callback_cleanup: &mut Vec<Vec<(Type, String, Vec<Frame>)>>,
        operand_cleanup: &mut Vec<(Type, String, String, Vec<Frame>)>,
        owned_out: &mut BTreeMap<Vec<usize>, Vec<usize>>,
        owned_temp_vals: &mut Vec<String>,
    ) -> String {
        if let Some((_, target)) = active_paths.iter().find(|(path, _)| path.is_empty()) {
            // PS05: a read callback parameter takes the address of the function value. A place is
            // lent where it is; a temporary closure is built in this frame from captures that
            // stay with the caller (rule 1), and `callback_cleanup` drops them after the call.
            if let TypedExprKind::BorrowOperand(lent) | TypedExprKind::Borrow(lent, false) =
                &expression.kind
            {
                let closure = self.skip_identity_calls(lent);
                if self.is_place(closure) {
                    return match &expression.kind {
                        TypedExprKind::BorrowOperand(operand) => {
                            self.operand_borrow(expression, operand, operand_cleanup)
                        }
                        _ => self.expression(expression),
                    };
                }
                let mut group = Vec::new();
                let captures = self.capture_values_borrowing(closure, *target, later, &mut group);
                if !group.is_empty() {
                    callback_cleanup.push(group);
                }
                let value = self.stack_closure(*target, &captures);
                return self.spill(&closure.ty, &value);
            }
            let argument = self.skip_identity_calls(expression);
            let is_rule1 = rule1_paths.contains(full_path);
            if self.is_place(argument) {
                if let Some((root_id, place_p)) = call_specialization::place_path(argument)
                    && let Some((target_owned, owned_indices)) = self
                        .owned_callback_captures
                        .get(&(root_id, place_p.clone()))
                        .cloned()
                    && !owned_indices.is_empty()
                {
                    let later_mentions_root = later
                        .iter()
                        .any(|expr| call_specialization::mentions_local(expr, root_id));
                    let last_use = !later_mentions_root
                        && (self.single_use.contains(&root_id)
                            || self.last_uses.moves_read_at(argument.span, root_id))
                        && !self.clones_on_take(argument)
                        && !self.frees_lent(argument, later);
                    let frames = vec![Frame::OwnedCaptures {
                        function: target_owned.function,
                        count: target_owned.bound,
                        captures: owned_indices.clone(),
                    }];
                    if last_use {
                        let slot = self.place(argument);
                        let value = self.value(format!("load %tz.closure, ptr {slot}"));
                        self.instruction(format!("store %tz.closure zeroinitializer, ptr {slot}"));
                        self.remember_temporary(&argument.ty, &value, &frames);
                        if is_rule1 {
                            callback_cleanup.push(vec![(
                                argument.ty.clone(),
                                value.clone(),
                                frames,
                            )]);
                        } else {
                            owned_out.insert(full_path.to_vec(), owned_indices);
                            owned_temp_vals.push(value.clone());
                        }
                        return value;
                    }
                    if is_rule1 && !later_mentions_root {
                        let value = self.expression_mode(argument, false);
                        self.lend_closure(argument, later);
                        return value;
                    }
                    let raw = self.expression_mode(argument, false);
                    let cloned =
                        self.clone_owned_captures_closure(&raw, target_owned, &owned_indices);
                    self.remember_temporary(&argument.ty, &cloned, &frames);
                    if is_rule1 {
                        callback_cleanup.push(vec![(argument.ty.clone(), cloned.clone(), frames)]);
                    } else {
                        owned_out.insert(full_path.to_vec(), owned_indices);
                        owned_temp_vals.push(cloned.clone());
                    }
                    return cloned;
                }
                let value = self.expression_mode(argument, false);
                self.lend_closure(argument, later);
                return value;
            }
            let mut transferred = Vec::new();
            let mut group = Vec::new();
            let captures = self.capture_values_borrowing_owned(
                argument,
                *target,
                later,
                &mut group,
                (!is_rule1).then_some(&mut transferred),
                owned_temp_vals,
            );
            if !group.is_empty() {
                callback_cleanup.push(group);
            }
            if !transferred.is_empty() {
                owned_out.insert(full_path.to_vec(), transferred);
            }
            return self.stack_closure(*target, &captures);
        }
        if let TypedExprKind::BorrowOperand(operand) = &expression.kind {
            return self.operand_borrow(expression, operand, operand_cleanup);
        }
        if matches!(expression.kind, TypedExprKind::Borrow(..)) {
            return self.expression(expression);
        }
        if let TypedExprKind::Local(id) = expression.kind {
            if let Some(paths) = self.borrowed_field_paths.get(&id).cloned() {
                let uncovered: Vec<Vec<usize>> = paths
                    .into_iter()
                    .filter(|path| !active_paths.iter().any(|(active, _)| active == path))
                    .collect();
                let previous = std::mem::replace(&mut self.preserve_borrowed_fields, true);
                let value = self.expression(expression);
                self.preserve_borrowed_fields = previous;
                self.forget_temporary(&value);
                let value = if uncovered.is_empty() {
                    value
                } else {
                    self.clone_borrowed_field_paths(&expression.ty, &value, &uncovered)
                };
                self.remember_specialized_record(&expression.ty, &value, active_paths);
                return value;
            }
            return self.expression(expression);
        }
        if let TypedExprKind::Tuple(elements) = &expression.kind {
            let mut tuple = "zeroinitializer".to_owned();
            for (pos, elem_expr) in elements.iter().enumerate() {
                let sub: Vec<(Vec<usize>, ClosureTarget)> = active_paths
                    .iter()
                    .filter(|(path, _)| path.first() == Some(&pos))
                    .map(|(path, target)| (path[1..].to_vec(), *target))
                    .collect();
                let value = if sub.is_empty() {
                    self.expression(elem_expr)
                } else {
                    let mut child_path = full_path.to_vec();
                    child_path.push(pos);
                    let mut sub_later: Vec<&TypedExpr> = elements[pos + 1..].iter().collect();
                    sub_later.extend_from_slice(later);
                    self.eval_specialized_arg(
                        elem_expr,
                        &sub,
                        &child_path,
                        rule1_paths,
                        &sub_later,
                        callback_cleanup,
                        operand_cleanup,
                        owned_out,
                        owned_temp_vals,
                    )
                };
                tuple = self.value(format!(
                    "insertvalue {} {tuple}, {} {value}, {pos}",
                    self.ty(&expression.ty),
                    self.ty(&elem_expr.ty)
                ));
            }
            return self.mark_live(&expression.ty, tuple);
        }
        if let TypedExprKind::Record(fields) = &expression.kind {
            let mut record = "zeroinitializer".to_owned();
            for (pos, (field_index, field_expr)) in fields.iter().enumerate() {
                let sub: Vec<(Vec<usize>, ClosureTarget)> = active_paths
                    .iter()
                    .filter(|(path, _)| path.first() == Some(field_index))
                    .map(|(path, target)| (path[1..].to_vec(), *target))
                    .collect();
                let value = if sub.is_empty() {
                    self.expression(field_expr)
                } else {
                    let mut child_path = full_path.to_vec();
                    child_path.push(*field_index);
                    let mut sub_later: Vec<&TypedExpr> =
                        fields[pos + 1..].iter().map(|(_, e)| e).collect();
                    sub_later.extend_from_slice(later);
                    self.eval_specialized_arg(
                        field_expr,
                        &sub,
                        &child_path,
                        rule1_paths,
                        &sub_later,
                        callback_cleanup,
                        operand_cleanup,
                        owned_out,
                        owned_temp_vals,
                    )
                };
                let indices = self.record_val_indices(&expression.ty, *field_index);
                record = self.value(format!(
                    "insertvalue {} {record}, {} {value}, {indices}",
                    self.ty(&expression.ty),
                    self.ty(&field_expr.ty)
                ));
            }
            return self.mark_live(&expression.ty, record);
        }
        if let Some(sat) = call_specialization::as_saturated_direct_call(expression, self.module)
            && call_specialization::can_emit_saturated_direct_call(self.module, sat.function)
        {
            let mut sub_by_param: BTreeMap<usize, Vec<(Vec<usize>, Vec<usize>, ClosureTarget)>> =
                BTreeMap::new();
            let mut all_mapped = true;
            for (path, target) in active_paths {
                if let Some(param_idx) = call_specialization::record_wrapper_field_param(
                    &self.module.functions[sat.function],
                    path[0],
                    self.module,
                ) {
                    let mut child_full = full_path.to_vec();
                    child_full.push(path[0]);
                    sub_by_param.entry(param_idx).or_default().push((
                        path[1..].to_vec(),
                        child_full,
                        *target,
                    ));
                } else {
                    all_mapped = false;
                    break;
                }
            }
            if all_mapped {
                let signature = self.module.functions[sat.function].signature.clone();
                let symbol = format!("@tz.fn.{}", self.globals.function_name(sat.function));
                let mut values = vec![String::new(); signature.parameters.len()];
                let mut owned_args = self.begin_owned_call_args();
                let temp_base = self.temporaries.len();
                let cb_base = callback_cleanup.len();
                let op_base = operand_cleanup.len();
                let owned_temp_base = owned_temp_vals.len();
                for (step, &param_index) in sat.eval_order.iter().enumerate() {
                    let arg = sat.arguments[param_index];
                    if let Some(sub_with_full) = sub_by_param.get(&param_index) {
                        let sub: Vec<(Vec<usize>, ClosureTarget)> = sub_with_full
                            .iter()
                            .map(|(p, _, t)| (p.clone(), *t))
                            .collect();
                        let child_full = &sub_with_full[0].1;
                        let mut sub_later: Vec<&TypedExpr> = sat.eval_order[step + 1..]
                            .iter()
                            .map(|&idx| sat.arguments[idx])
                            .collect();
                        sub_later.extend_from_slice(later);
                        let val = self.eval_specialized_arg(
                            arg,
                            &sub,
                            child_full,
                            rule1_paths,
                            &sub_later,
                            callback_cleanup,
                            operand_cleanup,
                            owned_out,
                            owned_temp_vals,
                        );
                        if let Some(promoted) =
                            facts::promoted_param(&signature.parameters[param_index], self.module)
                        {
                            let align = match promoted {
                                facts::PromotedParam::ReadOnlyByVal { align, .. }
                                | facts::PromotedParam::OwnedMove { align, .. } => align,
                            };
                            let slot = self.slot_aligned(&arg.ty, align);
                            self.emit_lifetime_start_unsized(&slot);
                            self.instruction(format!(
                                "store {} {val}, ptr {slot}",
                                self.ty(&arg.ty)
                            ));
                            self.forget_temporary(&val);
                            let borrowed_paths: Vec<Vec<usize>> = sub
                                .iter()
                                .filter(|(p, _)| !p.is_empty())
                                .map(|(p, _)| p.clone())
                                .collect();
                            self.stage_owned_call_slot(
                                &mut owned_args,
                                &slot,
                                &arg.ty,
                                (!borrowed_paths.is_empty()).then_some(borrowed_paths),
                            );
                            values[param_index] = format!("ptr {slot}");
                        } else {
                            values[param_index] = format!("{} {val}", self.ty(&arg.ty));
                        }
                    } else if let TypedExprKind::BorrowOperand(operand) = &arg.kind {
                        let val = self.operand_borrow(arg, operand, operand_cleanup);
                        values[param_index] = format!("{} {val}", self.ty(&arg.ty));
                    } else if let Some(promoted) =
                        facts::promoted_param(&signature.parameters[param_index], self.module)
                    {
                        let ptr = match promoted {
                            facts::PromotedParam::ReadOnlyByVal { align, .. } => {
                                if !symbol.starts_with("@tz.specialized.")
                                    && self
                                        .globals
                                        .is_tail_reusable_byval(sat.function, param_index)
                                {
                                    self.eval_tail_reusable_byval_argument(
                                        arg,
                                        align,
                                        &mut owned_args,
                                    )
                                } else {
                                    self.eval_promoted_argument_ordered(
                                        arg,
                                        param_index,
                                        step,
                                        &sat.arguments,
                                        &sat.eval_order,
                                    )
                                }
                            }
                            facts::PromotedParam::OwnedMove { align, .. } => self
                                .eval_owned_promoted_argument(
                                    &sat.arguments,
                                    &sat.eval_order,
                                    param_index,
                                    align,
                                    &mut owned_args,
                                ),
                        };
                        values[param_index] = format!("ptr {ptr}");
                    } else {
                        let val = self.expression(arg);
                        values[param_index] = format!("{} {val}", self.ty(&arg.ty));
                    }
                }
                self.disarm_owned_call_args(&owned_args);
                let result = self.emit_fastcc_call(sat.function, 0, &symbol, &values, None);
                self.end_owned_call_args(&owned_args);
                // Drop temporaries consumed by the wrapper call while keeping entries owned by
                // `callback_cleanup` or `operand_cleanup` for `finish_direct_call` (GB01).
                if self.temporaries.len() > temp_base {
                    let keep_cb = &callback_cleanup[cb_base..];
                    let keep_op = &operand_cleanup[op_base..];
                    let keep_owned = &owned_temp_vals[owned_temp_base..];
                    let mut idx = temp_base;
                    while idx < self.temporaries.len() {
                        let held = &self.temporaries[idx].1;
                        let kept = keep_cb
                            .iter()
                            .any(|group| group.iter().any(|(_, v, _)| v == held))
                            || keep_op.iter().any(|(_, _, v, _)| v == held)
                            || keep_owned.iter().any(|v| v == held);
                        if kept {
                            idx += 1;
                        } else {
                            self.temporaries.remove(idx);
                        }
                    }
                }
                self.remember_specialized_record(&expression.ty, &result, active_paths);
                return result;
            }
        }
        self.expression(expression)
    }

    /// Registers a specialized record argument in `self.temporaries` with its caller-owned
    /// `active_paths` callback fields zeroed so a jump out of a later argument drops only the
    /// fields that this value owns (GB01).
    fn remember_specialized_record(
        &mut self,
        ty: &Type,
        value: &str,
        active_paths: &[(Vec<usize>, ClosureTarget)],
    ) {
        debug_assert!(facts::promoted_param(ty, self.module).is_none());
        if value == "poison" || !self.can_jump_out() {
            return;
        }
        let paths: Vec<Vec<usize>> = active_paths.iter().map(|(path, _)| path.clone()).collect();
        if !self.needs_drop_outside_paths(ty, &[], &paths) {
            return;
        }
        let slot = self.spill(ty, value);
        self.zero_borrowed_field_paths(&slot, ty, &paths);
        let reloaded = self.value(format!("load {}, ptr {slot}", self.ty(ty)));
        self.remember_temporary(ty, &reloaded, &[]);
    }

    fn borrowed_call_ordered(
        &mut self,
        callee: &TypedExpr,
        target: ClosureTarget,
        arguments: &[&TypedExpr],
        eval_order: &[usize],
        first_before_callee: bool,
    ) -> Option<String> {
        let symbol = self.reserve_borrowed_symbol(target)?;
        let params = self.module.functions[target.function]
            .signature
            .parameters
            .clone();
        let bound = target.bound;
        let convention = self.globals.convention(self.module, target.function, bound);
        let comes_back = |index: usize| {
            convention
                .as_ref()
                .is_some_and(|convention| convention.part_in(bound + index).is_some())
        };
        let temporary_base = self.temporaries.len();
        let mut operand_cleanup = Vec::new();
        let mut owned_args = self.begin_owned_call_args();
        let mut arg_values = vec![String::new(); arguments.len()];
        let mut step_start = 0;
        let mut first_arg_slot: Option<(usize, String)> = None;
        if first_before_callee && !eval_order.is_empty() {
            let idx = eval_order[0];
            let arg = arguments[idx];
            if let TypedExprKind::BorrowOperand(operand) = &arg.kind {
                let val = self.operand_borrow(arg, operand, &mut operand_cleanup);
                arg_values[idx] = format!("{} {val}", self.ty(&params[bound + idx]));
            } else if comes_back(idx) {
                let slot =
                    self.argument_in_place(arguments, eval_order, idx, None, &mut owned_args);
                arg_values[idx] = format!("ptr {slot}");
            } else if let Some(promoted) = facts::promoted_param(&params[bound + idx], self.module)
            {
                let ptr = match promoted {
                    facts::PromotedParam::ReadOnlyByVal { align, .. } => {
                        if !symbol.starts_with("@tz.specialized.")
                            && self
                                .globals
                                .is_tail_reusable_byval(target.function, bound + idx)
                        {
                            self.eval_tail_reusable_byval_argument(arg, align, &mut owned_args)
                        } else {
                            self.eval_promoted_argument_ordered(arg, idx, 0, arguments, eval_order)
                        }
                    }
                    facts::PromotedParam::OwnedMove { align, .. } => self
                        .eval_owned_promoted_argument(
                            arguments,
                            eval_order,
                            idx,
                            align,
                            &mut owned_args,
                        ),
                };
                first_arg_slot = Some((idx, format!("ptr {ptr}")));
            } else {
                let val = self.expression(arg);
                arg_values[idx] = format!("{} {val}", self.ty(&params[bound + idx]));
            }
            step_start = 1;
        }
        let later: Vec<&TypedExpr> = eval_order[step_start..]
            .iter()
            .map(|&idx| arguments[idx])
            .collect();
        let call = self.materialize_borrowed_call(callee, target, symbol, &later);
        for (offset, &idx) in eval_order[step_start..].iter().enumerate() {
            let step = step_start + offset;
            let arg = arguments[idx];
            if let TypedExprKind::BorrowOperand(operand) = &arg.kind {
                let val = self.operand_borrow(arg, operand, &mut operand_cleanup);
                arg_values[idx] = format!("{} {val}", self.ty(&params[bound + idx]));
            } else if comes_back(idx) {
                let slot =
                    self.argument_in_place(arguments, eval_order, idx, None, &mut owned_args);
                arg_values[idx] = format!("ptr {slot}");
            } else if let Some(promoted) = facts::promoted_param(&params[bound + idx], self.module)
            {
                let ptr = match promoted {
                    facts::PromotedParam::ReadOnlyByVal { align, .. } => {
                        if !call.symbol.starts_with("@tz.specialized.")
                            && self
                                .globals
                                .is_tail_reusable_byval(target.function, bound + idx)
                        {
                            self.eval_tail_reusable_byval_argument(arg, align, &mut owned_args)
                        } else {
                            self.eval_promoted_argument_ordered(
                                arg, idx, step, arguments, eval_order,
                            )
                        }
                    }
                    facts::PromotedParam::OwnedMove { align, .. } => self
                        .eval_owned_promoted_argument(
                            arguments,
                            eval_order,
                            idx,
                            align,
                            &mut owned_args,
                        ),
                };
                arg_values[idx] = format!("ptr {ptr}");
            } else {
                let val = self.expression(arg);
                arg_values[idx] = format!("{} {val}", self.ty(&params[bound + idx]));
            }
        }
        if let Some((idx, formatted)) = first_arg_slot {
            arg_values[idx] = formatted;
        }
        let mut passed = Vec::with_capacity(params.len());
        for (value, ty) in call.captures.iter().zip(&params[..bound]) {
            if facts::promoted_param(ty, self.module).is_some() {
                let slot = self.spill(ty, value);
                passed.push(format!("ptr {slot}"));
            } else {
                passed.push(format!("{} {value}", self.ty(ty)));
            }
        }
        passed.extend(arg_values);
        let result_ty = &self.module.functions[call.target.function].signature.result;
        self.disarm_owned_call_args(&owned_args);
        let result =
            self.emit_fastcc_call(call.target.function, bound, &call.symbol, &passed, None);
        self.end_owned_call_args(&owned_args);
        for slot in owned_args.made.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
        self.release_operands(operand_cleanup);
        self.finish_borrowed_call(&call);
        self.temporaries.truncate(temporary_base);
        self.remember_temporary(result_ty, &result, &[]);
        Some(result)
    }

    /// Whether a call borrows the function value in the place `callee`, which it reads before it
    /// evaluates `arguments` and applies once it has evaluated the first `before` of them. The place
    /// keeps the value, and the adapter copies its environment for a body that consumes the captures.
    /// At the last use of the place the call consumes the value instead (PR65): the adapter moves the
    /// captures into the body and frees the environment.
    fn borrows_callee(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
        before: usize,
    ) -> bool {
        self.is_place(callee)
            && self.closure_unmutated_by(callee, &arguments.iter().collect::<Vec<_>>())
            && !self.frees_lent(callee, &arguments[..before].iter().collect::<Vec<_>>())
            && (!self.last_uses.consumes(callee)
                || self.clones_on_take(callee)
                || self.is_lent_or_framed(callee))
    }

    /// The locals bound to a known closure that moves none of its captures. A call of one is a direct
    /// call of a worker that borrows the captures where they are (`borrowed_call_ordered`), so the
    /// drop plan must not expect it to consume the closure.
    fn closures_called_in_place(&mut self) -> BTreeSet<usize> {
        fn bind(
            expression: &TypedExpr,
            known: &mut BTreeMap<usize, ClosureTarget>,
            module: &CheckedModule,
        ) {
            if let TypedExprKind::Block { bindings, .. } = &expression.kind {
                for (local, value) in bindings {
                    if !local.mutable
                        && let Some(target) = call_specialization::target(value, known, module)
                    {
                        known.insert(local.id, target);
                    }
                }
            }
            for child in expression.children() {
                bind(child, known, module);
            }
        }
        let mut known = self.known_closures.clone();
        bind(&self.function.body, &mut known, self.module);
        known.retain(|_, target| self.specializations.can_borrow(*target, self.module));
        known.into_keys().collect()
    }

    /// Whether the function value in `callee` is not to be consumed even at its last use: the caller
    /// of this worker owns it, or its environment is in this frame, which a consuming call would
    /// have to copy to the heap, and the body moves none of the captures.
    fn is_lent_or_framed(&mut self, callee: &TypedExpr) -> bool {
        if call_specialization::field_root(callee)
            .is_some_and(|(local, _)| self.borrowed_field_paths.contains_key(&local))
        {
            return true;
        }
        let frames = self.frame_of_place(callee);
        !frames.is_empty()
            && frames.iter().all(|frame| {
                matches!(frame, Frame::Environment { function, count, .. }
                if self.specializations.can_borrow(
                    ClosureTarget { function: *function, bound: *count },
                    self.module,
                ))
            })
    }

    /// Whether a direct call of the known closure `expression`, which reads the captures before it
    /// evaluates `later`, may use them after it.
    pub(in crate::llvm) fn closure_unaffected_by(
        &self,
        expression: &TypedExpr,
        later: &[TypedExpr],
    ) -> bool {
        self.closure_unaffected_by_iter(expression, later.iter())
    }

    fn closure_unaffected_by_iter<'e>(
        &self,
        expression: &'e TypedExpr,
        later: impl IntoIterator<Item = &'e TypedExpr>,
    ) -> bool {
        let later: Vec<&TypedExpr> = later.into_iter().collect();
        self.closure_unmutated_by(expression, &later) && !self.frees_captures(expression, &later)
    }

    /// Whether evaluating `later` may free the storage of a capture of the known closure `expression`,
    /// which was read before it. A capture without storage of its own outlives the environment.
    fn frees_captures<'e>(&self, expression: &'e TypedExpr, later: &[&'e TypedExpr]) -> bool {
        self.frees_closure(expression, later)
            && call_specialization::target_with_fields(
                expression,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
            .is_none_or(|target| {
                self.module.functions[target.function].signature.parameters[..target.bound]
                    .iter()
                    .any(|ty| ty.needs_drop(&self.module.types()))
            })
    }

    /// Whether evaluating `later` may free the environment of the known closure `expression` together
    /// with what holds it. A local keeps a closure that is lent (`lent_closures`).
    fn frees_closure<'e>(&self, expression: &'e TypedExpr, later: &[&'e TypedExpr]) -> bool {
        let closure = call_specialization::transparent(expression, self.module);
        !matches!(closure.kind, TypedExprKind::Local(_))
            && self.is_place(closure)
            && self.frees_lent(closure, later)
    }

    /// Whether `expression` (as a callee or callback argument) is the same closure after evaluating
    /// `later`: either nothing in `later` mutates, `expression` is an immutable local function value
    /// (or the value behind an immutable local shared reference) not mentioned in `later`, or
    /// `expression` is a non-place temporary whose captures are snapshotted into stack storage
    /// before `later` runs.
    fn closure_unmutated_by(&self, expression: &TypedExpr, later: &[&TypedExpr]) -> bool {
        if !later
            .iter()
            .any(|argument| call_specialization::may_change(expression, argument, self.module))
        {
            return true;
        }
        let expression = call_specialization::transparent(expression, self.module);
        let kept_local = |id: &usize| {
            !self.mutated_locals.contains(id)
                && !later
                    .iter()
                    .any(|argument| call_specialization::mentions_local(argument, *id))
        };
        match &expression.kind {
            TypedExprKind::Local(id) if matches!(expression.ty, Type::Function(..)) => {
                kept_local(id)
            }
            // PS05: the function value of a read callback parameter. Nothing writes through the
            // shared reference, so it changes only where the local is bound to another reference.
            // A call whose arguments may write copied the function value before PS05, and it still
            // does where the program can see the copy (`sees_copy`).
            TypedExprKind::Dereference(reference)
                if matches!(reference.ty, Type::Reference(_, false)) =>
            {
                matches!(&reference.kind, TypedExprKind::Local(id) if kept_local(id))
                    && !self.sees_copy(expression)
            }
            TypedExprKind::Closure(..)
            | TypedExprKind::Function(FunctionRef::User(_))
            | TypedExprKind::Call(..)
                if !self.is_place(expression) =>
            {
                true
            }
            _ => false,
        }
    }

    /// PS05: whether the program can see that a call works on a copy of the function value
    /// `expression`: it holds values whose owners and drops it reads (`io_direct::watches`), and the
    /// environment may hold one. A known closure is asked for its captures, as its entry for all
    /// arguments is (`environment_seen`); the environment of any other function value may hold
    /// anything.
    fn sees_copy(&self, expression: &TypedExpr) -> bool {
        let watches = !self.globals.consuming_calls;
        watches
            && call_specialization::target_with_fields(
                expression,
                &self.known_closures,
                &self.known_field_closures,
                self.module,
            )
            .is_none_or(|target| {
                let function = &self.module.functions[target.function];
                environment_seen(self.module, function, target.bound, watches)
            })
    }

    pub(in crate::llvm) fn capture_values(
        &mut self,
        expression: &TypedExpr,
    ) -> Vec<(String, Vec<Frame>)> {
        let expression = self.skip_identity_calls(expression);
        match &expression.kind {
            // Known temporary closures only lend their captures to a borrowing worker; the caller
            // drops them after the call, so stack values need not move to the heap.
            TypedExprKind::Closure(_, values) | TypedExprKind::Call(_, values) => values
                .iter()
                .map(|value| self.take_operand(value))
                .collect(),
            TypedExprKind::Function(_) => Vec::new(),
            _ => unreachable!("known temporary closures have explicit captures"),
        }
    }

    /// Like `capture_values` + `capture_cleanup`, but borrows immutable Copy-with-drop capture
    /// places (e.g., `[T]`, `string`, records of arrays) directly from their enclosing local slot
    /// whenever no later expression moves that local — avoiding an unnecessary deep clone and free
    /// before calling a `can_borrow` worker.
    fn capture_values_borrowing(
        &mut self,
        expression: &TypedExpr,
        target: ClosureTarget,
        later: &[&TypedExpr],
        cleanup: &mut Vec<(Type, String, Vec<Frame>)>,
    ) -> Vec<String> {
        let mut ignored = Vec::new();
        self.capture_values_borrowing_owned(expression, target, later, cleanup, None, &mut ignored)
    }

    fn capture_values_borrowing_owned(
        &mut self,
        expression: &TypedExpr,
        target: ClosureTarget,
        later: &[&TypedExpr],
        cleanup: &mut Vec<(Type, String, Vec<Frame>)>,
        mut owned_out: Option<&mut Vec<usize>>,
        owned_temp_vals: &mut Vec<String>,
    ) -> Vec<String> {
        let expression = self.skip_identity_calls(expression);
        let values = match &expression.kind {
            TypedExprKind::Closure(_, values) | TypedExprKind::Call(_, values) => values.as_slice(),
            TypedExprKind::Function(_) => return Vec::new(),
            _ => unreachable!("known temporary closures have explicit captures"),
        };
        let params: Vec<Type> =
            self.module.functions[target.function].signature.parameters[..target.bound].to_vec();
        let mut out = Vec::with_capacity(values.len());
        for (index, (value, ty)) in values.iter().zip(params.iter()).enumerate() {
            let types = self.module.types();
            let can_borrow_place = value.ty.is_copy(&types)
                && value.ty.needs_drop(&types)
                && !value.ty.has_user_drop(&types)
                && self.is_place(value)
                && call_specialization::field_root(value)
                    .is_some_and(|(root_id, _)| !self.mutated_locals.contains(&root_id))
                && {
                    let others = values[index + 1..].iter().chain(later.iter().copied());
                    !self.frees_lent(value, &others.collect::<Vec<_>>())
                };
            if can_borrow_place {
                out.push(self.expression_mode(value, false));
            } else if owned_out.is_some() && ty.drop_runs_code(&types) {
                let val = self.expression_mode(value, true);
                owned_out.as_deref_mut().unwrap().push(index);
                owned_temp_vals.push(val.clone());
                out.push(val);
            } else {
                let (val, frames) = self.take_operand(value);
                if ty.needs_drop(&types) {
                    cleanup.push((ty.clone(), val.clone(), frames));
                }
                out.push(val);
            }
        }
        out
    }

    fn clone_owned_captures_closure(
        &mut self,
        value: &str,
        target: ClosureTarget,
        owned_indices: &[usize],
    ) -> String {
        let function = &self.module.functions[target.function];
        let count = target.bound;
        let env_layout =
            environment_layout(function, count, self.module, target_is_wasm32(self.globals));
        let ty = &env_layout.llvm_type;
        let alloca_align = env_layout.align.max(target_ptr_bytes(self.globals)).min(16);
        let src_env = self.value(format!("extractvalue %tz.closure {value}, 1"));
        let dst_env = self.fresh();
        self.allocas
            .push(format!("{dst_env} = alloca {ty}, align {alloca_align}"));
        for (index, cap_ty) in function.signature.parameters.iter().take(count).enumerate() {
            let slot = env_layout.slot_of[index];
            let src_ptr = self.value(format!(
                "getelementptr inbounds {ty}, ptr {src_env}, i32 0, i32 {slot}"
            ));
            let loaded = self.value(format!("load {}, ptr {src_ptr}", self.ty(cap_ty)));
            let stored = if owned_indices.contains(&index) {
                self.clone_value(cap_ty, &loaded)
            } else {
                loaded
            };
            let dst_ptr = self.value(format!(
                "getelementptr inbounds {ty}, ptr {dst_env}, i32 0, i32 {slot}"
            ));
            self.instruction(format!("store {} {stored}, ptr {dst_ptr}", self.ty(cap_ty)));
        }
        self.closure_descriptor(target.function, count, &dst_env)
    }

    pub(in crate::llvm) fn prepare_known_call(
        &mut self,
        expression: &TypedExpr,
        arity: usize,
    ) -> Option<BorrowedCall> {
        self.prepare_known_call_before(expression, arity, &[])
    }

    /// `prepare_known_call` for a call that evaluates `later` before it uses the captures.
    fn prepare_known_call_before(
        &mut self,
        expression: &TypedExpr,
        arity: usize,
        later: &[&TypedExpr],
    ) -> Option<BorrowedCall> {
        let (target, symbol) = self.reserve_known_call(expression, arity)?;
        Some(self.materialize_borrowed_call(expression, target, symbol, later))
    }

    pub(in crate::llvm) fn prepare_borrowed_call(
        &mut self,
        callee: &TypedExpr,
        target: ClosureTarget,
        later: &[&TypedExpr],
    ) -> Option<BorrowedCall> {
        let symbol = self.reserve_borrowed_symbol(target)?;
        Some(self.materialize_borrowed_call(callee, target, symbol, later))
    }

    fn reserve_known_call(
        &mut self,
        expression: &TypedExpr,
        arity: usize,
    ) -> Option<(ClosureTarget, String)> {
        let target = call_specialization::target(expression, &self.known_closures, self.module)?;
        if target.bound + arity != self.module.functions[target.function].parameters.len()
            || !self.specializations.can_borrow(target, self.module)
        {
            return None;
        }
        let symbol = self.reserve_borrowed_symbol(target)?;
        Some((target, symbol))
    }

    fn reserve_borrowed_symbol(&mut self, target: ClosureTarget) -> Option<String> {
        if target.bound == 0 {
            Some(format!(
                "@tz.fn.{}",
                self.globals.function_name(target.function)
            ))
        } else {
            self.specializations.request_symbol(
                self.globals,
                Specialization {
                    function: target.function,
                    callbacks: Vec::new(),
                    borrowed: target.bound,
                    owned_captures: Vec::new(),
                },
            )
        }
    }

    /// `later` is what the call evaluates before it uses the captures.
    pub(in crate::llvm) fn materialize_borrowed_call(
        &mut self,
        callee: &TypedExpr,
        target: ClosureTarget,
        symbol: String,
        later: &[&TypedExpr],
    ) -> BorrowedCall {
        let function = &self.module.functions[target.function];
        // After the last early return: a caller without this call evaluates `callee` itself.
        let callee = self.skip_identity_calls(callee);
        let mut cleanup = Vec::new();
        let mut lent = None;
        let captures = if self.is_place(callee) {
            let value = self.expression_mode(callee, false);
            lent = self.lend_closure(callee, later);
            let environment = self.value(format!("extractvalue %tz.closure {value}, 1"));
            let mut values = Vec::new();
            for index in 0..target.bound {
                values.push(self.closure_capture_value(
                    function,
                    target.bound,
                    index,
                    &environment,
                ));
            }
            values
        } else {
            self.capture_values_borrowing(callee, target, later, &mut cleanup)
        };
        BorrowedCall {
            target,
            symbol,
            captures,
            lent,
            cleanup,
        }
    }

    pub(in crate::llvm) fn emit_borrowed_call(
        &mut self,
        call: &BorrowedCall,
        arguments: &[String],
    ) -> String {
        let ClosureTarget { function, bound } = call.target;
        let params = &self.module.functions[function].signature.parameters;
        let convention = self.globals.convention(self.module, function, bound);
        let mut passed = Vec::with_capacity(params.len());
        let mut owned_arg_cleanup = Vec::new();
        let values = call.captures.iter().chain(arguments);
        for (index, (value, ty)) in values.zip(params).enumerate() {
            let comes_back = convention
                .as_ref()
                .is_some_and(|convention| convention.part_in(index).is_some());
            if comes_back || facts::promoted_param(ty, self.module).is_some() {
                let slot = self.slot_aligned(ty, layout_bound(ty, self.module, true).1);
                self.emit_lifetime_start_unsized(&slot);
                self.instruction(format!("store {} {value}, ptr {slot}", self.ty(ty)));
                owned_arg_cleanup.push(slot.clone());
                passed.push(format!("ptr {slot}"));
            } else {
                passed.push(format!("{} {value}", self.ty(ty)));
            }
        }
        let result = self.emit_fastcc_call(function, bound, &call.symbol, &passed, None);
        for slot in owned_arg_cleanup.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
        result
    }

    /// Keeps the closure of the local `place`, which a call reads where it is and uses after evaluating
    /// `later`, if something there takes it. The call ends that by cutting `lent_closures` back to the
    /// length that this returns.
    fn lend_closure(&mut self, place: &TypedExpr, later: &[&TypedExpr]) -> Option<usize> {
        let TypedExprKind::Local(id) = place.kind else {
            return None;
        };
        if !self.frees_lent(place, later) {
            return None;
        }
        let around = self.lent_closures.len();
        self.lent_closures.push(self.locals[&id].clone());
        Some(around)
    }

    /// Whether `expression` is a closure that a call around this point uses where it is, or a binding
    /// that still names its storage.
    fn is_lent_closure(&self, expression: &TypedExpr) -> bool {
        matches!(expression.kind, TypedExprKind::Local(id)
            if self.locals.get(&id).is_some_and(|slot| self.lent_closures.contains(slot)))
    }

    pub(in crate::llvm) fn finish_borrowed_call(&mut self, call: &BorrowedCall) {
        if let Some(around) = call.lent {
            self.lent_closures.truncate(around);
        }
        for (ty, value, frames) in call.cleanup.iter().rev() {
            self.drop_framed(ty, value, frames);
        }
    }

    fn needs_drop_outside_paths(&self, ty: &Type, prefix: &[usize], paths: &[Vec<usize>]) -> bool {
        if !ty.needs_drop(&self.module.types()) {
            return false;
        }
        if paths.iter().any(|path| path.as_slice() == prefix) {
            return false;
        }
        if !ty.has_user_drop(&self.module.types())
            && ty.objc_weak_target(&self.module.types()).is_none()
            && !ty.is_objc_block(&self.module.types())
        {
            let fields = match ty {
                Type::Record(id, args) => Some(self.module.types().record_fields(*id, args)),
                Type::Tuple(items) => Some(items.clone()),
                _ => None,
            };
            if let Some(fields) = fields {
                let mut next = prefix.to_vec();
                for (index, field) in fields.iter().enumerate() {
                    next.push(index);
                    let needs = self.needs_drop_outside_paths(field, &next, paths);
                    next.pop();
                    if needs {
                        return true;
                    }
                }
                return false;
            }
        }
        true
    }

    fn clone_borrowed_field_path(&mut self, ty: &Type, value: &str, path: &[usize]) -> String {
        if path.is_empty() {
            return self.clone_value(ty, value);
        }
        let field_index = path[0];
        let field_ty = match ty {
            Type::Record(id, args) => {
                self.module.types().record_fields(*id, args)[field_index].clone()
            }
            Type::Tuple(items) => items[field_index].clone(),
            _ => return value.to_owned(),
        };
        let llvm_ty = self.ty(ty);
        let field_llvm = self.ty(&field_ty);
        let indices = self.record_val_indices(ty, field_index);
        let extracted = self.value(format!("extractvalue {llvm_ty} {value}, {indices}"));
        let cloned = self.clone_borrowed_field_path(&field_ty, &extracted, &path[1..]);
        self.value(format!(
            "insertvalue {llvm_ty} {value}, {field_llvm} {cloned}, {indices}"
        ))
    }

    fn clone_borrowed_field_paths(
        &mut self,
        ty: &Type,
        value: &str,
        paths: &[Vec<usize>],
    ) -> String {
        let mut current = value.to_owned();
        for path in paths {
            current = self.clone_borrowed_field_path(ty, &current, path);
        }
        current
    }

    fn zero_borrowed_field_paths(&mut self, slot: &str, ty: &Type, paths: &[Vec<usize>]) {
        for path in paths {
            let mut current_ptr = slot.to_owned();
            let mut current_ty = ty.clone();
            for &field_index in path {
                let field_ty = match &current_ty {
                    Type::Record(id, args) => {
                        self.module.types().record_fields(*id, args)[field_index].clone()
                    }
                    Type::Tuple(items) => items[field_index].clone(),
                    _ => break,
                };
                let indices = self.record_gep_indices(&current_ty, field_index);
                current_ptr = self.value(format!(
                    "getelementptr inbounds {}, ptr {current_ptr}, {indices}",
                    self.ty(&current_ty)
                ));
                current_ty = field_ty;
            }
            if matches!(current_ty, Type::Function(..)) {
                self.instruction(format!(
                    "store %tz.closure zeroinitializer, ptr {current_ptr}"
                ));
            }
        }
    }

    /// Field-by-field GEP drop for large non-user-drop records/tuples without frame attachments.
    /// Avoids loading a whole 100–400 B aggregate from a pointer parameter so LLVM GVN/DSE can
    /// forward earlier field-level `store zeroinitializer` instructions straight into each field's
    /// `@tz.free` check and delete every dead drop.
    ///
    /// Leaves out the parts `moved`, paths from `ty`. The storage belongs to `local`.
    pub(in crate::llvm) fn drop_slot_by_field(
        &mut self,
        local: Option<usize>,
        pointer: &str,
        ty: &Type,
        moved: &[Vec<usize>],
    ) {
        if !ty.needs_drop(&self.module.types()) || moved.iter().any(Vec::is_empty) {
            return;
        }
        if moved.is_empty() && self.can_outline_drop(ty) {
            self.call_drop_helper(ty, pointer);
            self.zero_dropped(local, ty, pointer);
            return;
        }
        // What has moved inside the field `index`.
        let inside = |index: usize| -> Vec<Vec<usize>> {
            moved
                .iter()
                .filter(|path| path[0] == index)
                .map(|path| path[1..].to_vec())
                .collect()
        };
        if !ty.has_user_drop(&self.module.types()) {
            match ty {
                Type::Record(id, args)
                    if self.packed_layout(ty).is_none()
                        && ty.objc_weak_target(&self.module.types()).is_none()
                        && !ty.is_objc_block(&self.module.types()) =>
                {
                    let rec_ty = self.ty(ty);
                    let fields = self.module.types().record_fields(*id, args);
                    for (index, field) in fields.iter().enumerate() {
                        let moved = inside(index);
                        if field.needs_drop(&self.module.types())
                            && !moved.iter().any(Vec::is_empty)
                        {
                            let llvm_slot = self.field_slot(ty, index);
                            let ptr = self.value(format!(
                                "getelementptr inbounds {rec_ty}, ptr {pointer}, i32 0, i32 {llvm_slot}"
                            ));
                            self.drop_slot_by_field(local, &ptr, field, &moved);
                        }
                    }
                    return;
                }
                Type::Tuple(elements) => {
                    let tup_ty = self.ty(ty);
                    for (index, elem) in elements.iter().enumerate() {
                        let moved = inside(index);
                        if elem.needs_drop(&self.module.types()) && !moved.iter().any(Vec::is_empty)
                        {
                            let ptr = self.value(format!(
                                "getelementptr inbounds {tup_ty}, ptr {pointer}, i32 0, i32 {index}"
                            ));
                            self.drop_slot_by_field(local, &ptr, elem, &moved);
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        let value = self.value(format!("load {}, ptr {pointer}", self.ty(ty)));
        self.drop_value(ty, &value);
        self.zero_dropped(local, ty, pointer);
    }

    /// Drops what `exit` leaves behind of `owned`; `None` is an exit that the drop plan does not know.
    pub(in crate::llvm) fn drop_slot(&mut self, owned: &Owned, exit: Option<Exit>) {
        let Owned { slot, ty, of, .. } = owned;
        let local = of.as_ref().map(|(local, _)| *local);
        if ty.needs_drop(&self.module.types()) {
            if self.moved_slots.contains(slot) {
                return;
            }
            if self.unowned_slots.contains(slot) {
                if let Some(frames) = self.frame_slots.get(slot).cloned() {
                    for frame in &frames {
                        self.end_frame(frame);
                    }
                }
                return;
            }
            if let Some(paths) = self.borrowed_slot_paths.get(slot).cloned() {
                if !self.needs_drop_outside_paths(ty, &[], &paths) {
                    if let Some(frames) = self.frame_slots.get(slot).cloned() {
                        for frame in &frames {
                            self.end_frame(frame);
                        }
                    }
                    return;
                }
                self.zero_borrowed_field_paths(slot, ty, &paths);
            }
            if self.drop_planned(owned, exit) {
                return;
            }
            let frames = self.frame_slots.get(slot).cloned().unwrap_or_default();
            if frames.is_empty() && self.can_outline_drop(ty) {
                self.call_drop_helper(ty, slot);
                self.zero_dropped(local, ty, slot);
                return;
            }
            if frames.is_empty()
                && !ty.has_user_drop(&self.module.types())
                && matches!(ty, Type::Record(..) | Type::Tuple(..))
                && facts::uses_sret_return(ty, self.module).is_some()
            {
                self.drop_slot_by_field(local, slot, ty, &[]);
                return;
            }
            let value = self.value(format!("load {}, ptr {slot}", self.ty(ty)));
            self.drop_framed(ty, &value, &frames);
            self.zero_dropped(local, ty, slot);
        }
    }

    pub(in crate::llvm) fn with_temp_scope<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.scopes.push(Vec::new());
        let out = f(self);
        let scope = self.scopes.pop().unwrap();
        self.drop_scope(&scope);
        out
    }

    /// Drops the slots of `scope` at its end.
    pub(in crate::llvm) fn drop_scope(&mut self, scope: &[Owned]) {
        let moved = self.moved_slots.clone();
        for owned in scope.iter().rev() {
            if !moved.contains(&owned.slot) {
                let exit = owned.of.as_ref().map(|(local, _)| Exit::Scope(*local));
                self.drop_slot(owned, exit);
            }
        }
    }

    /// Drops what a jump leaves behind at `exit`, newest first: the finished temporaries from
    /// `temporary_base`, among them the arguments that wait in staged slots (`own_until_call`) where
    /// they were made, then the slots of the scopes from `scope_base` inwards.
    pub(in crate::llvm) fn drop_on_jump(
        &mut self,
        temporary_base: usize,
        scope_base: usize,
        exit: Option<Exit>,
    ) {
        let empty = BTreeSet::new();
        self.drop_on_jump_except(temporary_base, scope_base, &empty, exit);
    }

    fn drop_on_jump_except(
        &mut self,
        temporary_base: usize,
        scope_base: usize,
        skip: &BTreeSet<String>,
        exit: Option<Exit>,
    ) {
        let temporaries = self.temporaries.clone();
        let mut combined = self.moved_slots.clone();
        combined.extend(skip.iter().cloned());
        // From the outermost scope in, so that the newest is the last.
        let mut staged: Vec<Owned> = self.scopes[scope_base..]
            .iter()
            .flatten()
            .filter(|owned| owned.staged.is_some() && !combined.contains(&owned.slot))
            .cloned()
            .collect();
        for (index, (ty, value, frames)) in
            temporaries.iter().enumerate().skip(temporary_base).rev()
        {
            while staged
                .last()
                .is_some_and(|owned| owned.staged.is_some_and(|made| made > index))
            {
                let owned = staged.pop().unwrap();
                self.drop_slot(&owned, exit);
            }
            self.drop_framed(ty, value, frames);
        }
        for owned in staged.iter().rev() {
            self.drop_slot(owned, exit);
        }
        for scope in self.scopes[scope_base..].to_vec().iter().rev() {
            let mut moved = self.moved_slots.clone();
            moved.extend(skip.iter().cloned());
            for owned in scope.iter().rev() {
                if owned.staged.is_none() && !moved.contains(&owned.slot) {
                    self.drop_slot(owned, exit);
                }
            }
        }
        self.temporaries = temporaries;
    }

    /// Drops every slot before the body returns the value of a tail position.
    pub(in crate::llvm) fn drop_all(&mut self) {
        let moved = self.moved_slots.clone();
        self.drop_all_except(&moved);
    }

    fn drop_all_except(&mut self, skip: &BTreeSet<String>) {
        let exit = Some(Exit::Tail(last_use::key(self.current_span)));
        self.drop_all_except_with_exit(skip, exit);
    }

    fn drop_all_except_with_exit(&mut self, skip: &BTreeSet<String>, exit: Option<Exit>) {
        let mut combined = self.moved_slots.clone();
        combined.extend(skip.iter().cloned());
        for scope in self.scopes.clone().iter().rev() {
            for owned in scope.iter().rev() {
                if !combined.contains(&owned.slot) {
                    self.drop_slot(owned, exit);
                }
            }
        }
    }

    pub(in crate::llvm) fn spill(&mut self, ty: &Type, value: &str) -> String {
        let slot = self.slot(ty);
        self.instruction(format!("store {} {value}, ptr {slot}", self.ty(ty)));
        slot
    }

    /// `SaturatingIndex`: the integer `expression` as an `i64`, `i64::MIN` or `i64::MAX` when
    /// `i64` cannot hold it, so that it fails the bounds check instead of wrapping onto an element.
    pub(in crate::llvm) fn saturating_index(&mut self, expression: &TypedExpr) -> String {
        let value = self.expression(expression);
        let Type::Integer(bits, signed) = expression.ty else {
            unreachable!("an index has an integer type")
        };
        let ty = self.ty(&expression.ty);
        if bits < 64 {
            let extension = if signed { "sext" } else { "zext" };
            return self.value(format!("{extension} {ty} {value} to i64"));
        }
        if bits == 64 && signed {
            return value;
        }
        let order = if signed { "s" } else { "u" };
        let above = self.value(format!("icmp {order}gt {ty} {value}, {}", i64::MAX));
        let mut clamped = self.value(format!(
            "select i1 {above}, {ty} {}, {ty} {value}",
            i64::MAX
        ));
        if signed {
            let below = self.value(format!("icmp slt {ty} {clamped}, {}", i64::MIN));
            clamped = self.value(format!(
                "select i1 {below}, {ty} {}, {ty} {clamped}",
                i64::MIN
            ));
        }
        if bits == 64 {
            clamped
        } else {
            self.value(format!("trunc {ty} {clamped} to i64"))
        }
    }

    pub(in crate::llvm) fn cast(&mut self, expression: &TypedExpr, to: &Type) -> String {
        let value = self.expression(expression);
        if expression.ty == *to {
            return value;
        }
        if self.packed_layout(&expression.ty).is_some() {
            return value;
        }
        if let Some(packed) = self.packed_layout(to) {
            return if packed.total_bits == packed.backing.bits() {
                value
            } else {
                let mask = packed.total_mask();
                self.value(format!("and {} {value}, {mask}", self.ty(to)))
            };
        }
        if expression.ty.function_purity().is_some() && to.function_purity().is_some() {
            return value;
        }
        if let (Type::Integer(from, signed), Type::Integer(bits, _)) = (&expression.ty, to) {
            if from == bits {
                return value;
            }
            let instruction = if bits < from {
                "trunc"
            } else if *signed {
                "sext"
            } else {
                "zext"
            };
            return self.value(format!(
                "{instruction} {} {value} to {}",
                self.ty(&expression.ty),
                self.ty(to)
            ));
        }
        let instruction = match (&expression.ty, to) {
            (Type::Integer(8 | 16 | 32 | 64, true), Type::Binary(32 | 64)) => Some("sitofp"),
            (Type::Integer(8 | 16 | 32 | 64, false), Type::Binary(32 | 64)) => Some("uitofp"),
            (Type::Binary(32), Type::Binary(64)) => Some("fpext"),
            (Type::Binary(64), Type::Binary(32)) => Some("fptrunc"),
            _ => None,
        };
        if let Some(instruction) = instruction {
            return self.value(format!(
                "{instruction} {} {value} to {}",
                self.ty(&expression.ty),
                self.ty(to)
            ));
        }
        if let (Type::Binary(from @ (32 | 64)), Type::Integer(bits @ (8 | 16 | 32 | 64), signed)) =
            (&expression.ty, to)
        {
            let intrinsic = saturating_cast(*from, *bits, *signed, self.intrinsics);
            return self.value(format!(
                "call {} @{intrinsic}({} {value})",
                self.ty(to),
                self.ty(&expression.ty)
            ));
        }
        if let Some(converted) = self.half_cast(&expression.ty, to, &value) {
            return converted;
        }
        match (&expression.ty, to) {
            (Type::Rational(from_bits), Type::Rational(to_bits)) => {
                if from_bits == to_bits {
                    return value;
                }
                if *from_bits == 64 && *to_bits == 128 {
                    let na = self.value(format!("extractvalue {{ i64, i64 }} {value}, 0"));
                    let da = self.value(format!("extractvalue {{ i64, i64 }} {value}, 1"));
                    let wn = self.value(format!("sext i64 {na} to i128"));
                    let wd = self.value(format!("sext i64 {da} to i128"));
                    let p0 =
                        self.value(format!("insertvalue {{ i128, i128 }} undef, i128 {wn}, 0"));
                    return self.value(format!("insertvalue {{ i128, i128 }} {p0}, i128 {wd}, 1"));
                }
                let na = self.value(format!("extractvalue {{ i128, i128 }} {value}, 0"));
                let da = self.value(format!("extractvalue {{ i128, i128 }} {value}, 1"));
                let (nlo, nhi) = self.split_fixed_words(128, &na);
                let (dlo, dhi) = self.split_fixed_words(128, &da);
                let out_n = self.slot(&Type::I64);
                let out_d = self.slot(&Type::I64);
                self.instruction(format!(
                    "call void @tsuzuri_rat128_to_rat64(ptr {out_n}, ptr {out_d}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi})"
                ));
                let rn = self.value(format!("load i64, ptr {out_n}"));
                let rd = self.value(format!("load i64, ptr {out_d}"));
                let p0 = self.value(format!("insertvalue {{ i64, i64 }} undef, i64 {rn}, 0"));
                return self.value(format!("insertvalue {{ i64, i64 }} {p0}, i64 {rd}, 1"));
            }
            (Type::FixedPoint(from_bits, from_scale), Type::Rational(to_bits)) => {
                let Type::Length(fs) = **from_scale else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                let (in_lo, in_hi) = self.split_fixed_words(*from_bits, &value);
                return self.call_rat_out(*to_bits, |this, nlo, nhi, dlo, dhi| {
                    this.instruction(format!(
                        "call void @tsuzuri_rat_from_fix(ptr {nlo}, ptr {nhi}, ptr {dlo}, ptr {dhi}, i64 {in_lo}, i64 {in_hi}, i32 {from_bits}, i32 {fs}, i32 {to_bits})"
                    ));
                });
            }
            (Type::Rational(from_bits), Type::FixedPoint(to_bits, to_scale)) => {
                let Type::Length(ts) = **to_scale else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                let na = self.value(format!(
                    "extractvalue {{ i{from_bits}, i{from_bits} }} {value}, 0"
                ));
                let da = self.value(format!(
                    "extractvalue {{ i{from_bits}, i{from_bits} }} {value}, 1"
                ));
                let (nlo, nhi) = self.split_fixed_words(*from_bits, &na);
                let (dlo, dhi) = self.split_fixed_words(*from_bits, &da);
                let lo_slot = self.slot(&Type::Integer(64, false));
                let hi_slot = self.slot(&Type::Integer(64, false));
                self.instruction(format!(
                    "call void @tsuzuri_rat_to_fix(ptr {lo_slot}, ptr {hi_slot}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi}, i32 {from_bits}, i32 {to_bits}, i32 {ts})"
                ));
                return self.join_fixed_words(*to_bits, &lo_slot, &hi_slot);
            }
            (from_ty, Type::Rational(to_bits)) => {
                if let Type::Integer(fb, signed) = from_ty {
                    let max_mag = (1u128 << (*to_bits - 1)) - 1;
                    let wn = if *fb < *to_bits {
                        let ext = if *signed { "sext" } else { "zext" };
                        self.value(format!("{ext} i{fb} {value} to i{to_bits}"))
                    } else if *fb == *to_bits {
                        if *signed {
                            let min_val = format!("-{}", 1u128 << (*to_bits - 1));
                            let neg_max = format!("-{max_mag}");
                            let is_min =
                                self.value(format!("icmp eq i{to_bits} {value}, {min_val}"));
                            self.value(format!(
                                "select i1 {is_min}, i{to_bits} {neg_max}, i{to_bits} {value}"
                            ))
                        } else {
                            let hi = self.value(format!("icmp ugt i{to_bits} {value}, {max_mag}"));
                            self.value(format!(
                                "select i1 {hi}, i{to_bits} {max_mag}, i{to_bits} {value}"
                            ))
                        }
                    } else if *signed {
                        let neg_max = format!("-{max_mag}");
                        let hi = self.value(format!("icmp sgt i{fb} {value}, {max_mag}"));
                        let c1 =
                            self.value(format!("select i1 {hi}, i{fb} {max_mag}, i{fb} {value}"));
                        let lo = self.value(format!("icmp slt i{fb} {c1}, {neg_max}"));
                        let c2 = self.value(format!("select i1 {lo}, i{fb} {neg_max}, i{fb} {c1}"));
                        self.value(format!("trunc i{fb} {c2} to i{to_bits}"))
                    } else {
                        let hi = self.value(format!("icmp ugt i{fb} {value}, {max_mag}"));
                        let c1 =
                            self.value(format!("select i1 {hi}, i{fb} {max_mag}, i{fb} {value}"));
                        self.value(format!("trunc i{fb} {c1} to i{to_bits}"))
                    };
                    let p0 = self.value(format!(
                        "insertvalue {{ i{to_bits}, i{to_bits} }} undef, i{to_bits} {wn}, 0"
                    ));
                    return self.value(format!(
                        "insertvalue {{ i{to_bits}, i{to_bits} }} {p0}, i{to_bits} 1, 1"
                    ));
                }
                let input = self.spill(from_ty, &value);
                return self.call_rat_out(*to_bits, |this, nlo, nhi, dlo, dhi| {
                    this.instruction(format!(
                        "call void @tsuzuri_rat_from_numeric(ptr {nlo}, ptr {nhi}, ptr {dlo}, ptr {dhi}, ptr {input}, i32 {}, i32 {to_bits})",
                        numeric_kind(from_ty)
                    ));
                });
            }
            (Type::Rational(from_bits), to_ty) => {
                let na = self.value(format!(
                    "extractvalue {{ i{from_bits}, i{from_bits} }} {value}, 0"
                ));
                let da = self.value(format!(
                    "extractvalue {{ i{from_bits}, i{from_bits} }} {value}, 1"
                ));
                if *from_bits == 64
                    && let Type::Integer(tb, signed) = to_ty
                {
                    let q = self.value(format!("sdiv i64 {na}, {da}"));
                    if *signed {
                        return match *tb {
                            64 => q,
                            128 => self.value(format!("sext i64 {q} to i128")),
                            _ => {
                                let hi_bound = (1i64 << (*tb - 1)) - 1;
                                let lo_bound = -(1i64 << (*tb - 1));
                                let hi = self.value(format!("icmp sgt i64 {q}, {hi_bound}"));
                                let c1 =
                                    self.value(format!("select i1 {hi}, i64 {hi_bound}, i64 {q}"));
                                let lo = self.value(format!("icmp slt i64 {c1}, {lo_bound}"));
                                let c2 =
                                    self.value(format!("select i1 {lo}, i64 {lo_bound}, i64 {c1}"));
                                self.value(format!("trunc i64 {c2} to i{tb}"))
                            }
                        };
                    } else {
                        let neg = self.value(format!("icmp slt i64 {q}, 0"));
                        let qpos = self.value(format!("select i1 {neg}, i64 0, i64 {q}"));
                        return match *tb {
                            64 => qpos,
                            128 => self.value(format!("zext i64 {qpos} to i128")),
                            _ => {
                                let hi_bound = (1i64 << *tb) - 1;
                                let hi = self.value(format!("icmp sgt i64 {qpos}, {hi_bound}"));
                                let c1 = self
                                    .value(format!("select i1 {hi}, i64 {hi_bound}, i64 {qpos}"));
                                self.value(format!("trunc i64 {c1} to i{tb}"))
                            }
                        };
                    }
                }
                let (nlo, nhi) = self.split_fixed_words(*from_bits, &na);
                let (dlo, dhi) = self.split_fixed_words(*from_bits, &da);
                let output = self.slot(to_ty);
                self.instruction(format!(
                    "call void @tsuzuri_rat_to_numeric(ptr {output}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi}, i32 {from_bits}, i32 {})",
                    numeric_kind(to_ty)
                ));
                return self.value(format!("load {}, ptr {output}", self.ty(to_ty)));
            }
            (Type::FixedPoint(from_bits, from_scale), Type::FixedPoint(to_bits, to_scale)) => {
                let (Type::Length(fs), Type::Length(ts)) = (&**from_scale, &**to_scale) else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                if from_bits == to_bits && fs == ts {
                    return value;
                }
                let (in_lo, in_hi) = self.split_fixed_words(*from_bits, &value);
                let lo_slot = self.slot(&Type::Integer(64, false));
                let hi_slot = self.slot(&Type::Integer(64, false));
                self.instruction(format!(
                    "call i32 @tsuzuri_fix_rescale_mode(ptr {lo_slot}, ptr {hi_slot}, i64 {in_lo}, i64 {in_hi}, i32 {from_bits}, i32 {fs}, i32 {to_bits}, i32 {ts}, i32 0, i32 1)"
                ));
                return self.join_fixed_words(*to_bits, &lo_slot, &hi_slot);
            }
            (from_ty, Type::FixedPoint(to_bits, to_scale)) => {
                let Type::Length(ts) = **to_scale else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                let input = self.spill(from_ty, &value);
                let lo_slot = self.slot(&Type::Integer(64, false));
                let hi_slot = self.slot(&Type::Integer(64, false));
                self.instruction(format!(
                    "call void @tsuzuri_fix_from_numeric(ptr {lo_slot}, ptr {hi_slot}, ptr {input}, i32 {}, i32 {to_bits}, i32 {ts})",
                    numeric_kind(from_ty)
                ));
                return self.join_fixed_words(*to_bits, &lo_slot, &hi_slot);
            }
            (Type::FixedPoint(from_bits, from_scale), to_ty) => {
                let Type::Length(fs) = **from_scale else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                let (in_lo, in_hi) = self.split_fixed_words(*from_bits, &value);
                let output = self.slot(to_ty);
                self.instruction(format!(
                    "call void @tsuzuri_fix_to_numeric(ptr {output}, i64 {in_lo}, i64 {in_hi}, i32 {from_bits}, i32 {fs}, i32 {})",
                    numeric_kind(to_ty)
                ));
                return self.value(format!("load {}, ptr {output}", self.ty(to_ty)));
            }
            (Type::Decimal(32), Type::Decimal(64)) => {
                return self.value(format!("call i64 @tsuzuri_bid32_to_bid64(i32 {value})"));
            }
            (Type::Decimal(64), Type::Decimal(32)) => {
                return self.value(format!("call i32 @tsuzuri_bid64_to_bid32(i64 {value})"));
            }
            (Type::Integer(from_bits, signed), Type::Decimal(to_bits @ (32 | 64))) => {
                let sgn = i32::from(*signed);
                if *from_bits == 128 {
                    let lo = self.value(format!("trunc i128 {value} to i64"));
                    let shifted = self.value(format!("lshr i128 {value}, 64"));
                    let hi = self.value(format!("trunc i128 {shifted} to i64"));
                    return self.value(format!(
                        "call i{to_bits} @tsuzuri_bid{to_bits}_from_i128(i64 {lo}, i64 {hi}, i32 {sgn})"
                    ));
                }
                let wide = if *from_bits == 64 {
                    value
                } else {
                    let ext = if *signed { "sext" } else { "zext" };
                    self.value(format!("{ext} i{from_bits} {value} to i64"))
                };
                return self.value(format!(
                    "call i{to_bits} @tsuzuri_bid{to_bits}_from_i64(i64 {wide}, i32 {sgn})"
                ));
            }
            (Type::Decimal(from_bits @ (32 | 64)), Type::Integer(to_bits, signed)) => {
                let sgn = i32::from(*signed);
                if *to_bits == 128 {
                    let lo_slot = self.slot(&Type::Integer(64, false));
                    let hi_slot = self.slot(&Type::Integer(64, false));
                    self.instruction(format!(
                        "call void @tsuzuri_bid{from_bits}_to_i128(ptr {lo_slot}, ptr {hi_slot}, i{from_bits} {value}, i32 {sgn})"
                    ));
                    let lo64 = self.value(format!("load i64, ptr {lo_slot}"));
                    let hi64 = self.value(format!("load i64, ptr {hi_slot}"));
                    let lo = self.value(format!("zext i64 {lo64} to i128"));
                    let hi_ext = self.value(format!("zext i64 {hi64} to i128"));
                    let hi = self.value(format!("shl i128 {hi_ext}, 64"));
                    return self.value(format!("or i128 {hi}, {lo}"));
                }
                let wide = self.value(format!(
                    "call i64 @tsuzuri_bid{from_bits}_to_i64(i{from_bits} {value}, i32 {to_bits}, i32 {sgn})"
                ));
                return if *to_bits == 64 {
                    wide
                } else {
                    self.value(format!("trunc i64 {wide} to i{to_bits}"))
                };
            }
            (Type::Decimal(from_bits @ (32 | 64)), Type::Binary(to_bits @ (32 | 64))) => {
                let raw = self.value(format!(
                    "call i{to_bits} @tsuzuri_bid{from_bits}_to_f{to_bits}(i{from_bits} {value})"
                ));
                return self.value(format!("bitcast i{to_bits} {raw} to {}", self.ty(to)));
            }
            (Type::Binary(from_bits @ (32 | 64)), Type::Decimal(to_bits @ (32 | 64))) => {
                let raw = self.value(format!(
                    "bitcast {} {value} to i{from_bits}",
                    self.ty(&expression.ty)
                ));
                return self.value(format!(
                    "call i{to_bits} @tsuzuri_bid{to_bits}_from_f{from_bits}(i{from_bits} {raw})"
                ));
            }
            _ => {}
        }
        let input = self.spill(&expression.ty, &value);
        let output = self.slot(to);
        self.instruction(format!(
            "call void @tsuzuri_soft_cast(ptr {output}, ptr {input}, i32 {}, i32 {})",
            numeric_kind(&expression.ty),
            numeric_kind(to)
        ));
        self.value(format!("load {}, ptr {output}", self.ty(to)))
    }

    #[inline(never)]
    pub(in crate::llvm) fn short_circuit(
        &mut self,
        operator: BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
    ) -> String {
        let left = self.with_temp_scope(|this| this.expression(left));
        let left_end = self.block.clone();
        let evaluate_right = self.label();
        let merge = self.label();
        let shortcut = if operator == BinaryOp::And {
            self.branch(&left, &evaluate_right, &merge);
            "0"
        } else {
            self.branch(&left, &merge, &evaluate_right);
            "1"
        };
        self.begin(&evaluate_right);
        self.cover(crate::coverage::RegionKind::ShortCircuit, right.span);
        let right = self.with_temp_scope(|this| this.expression(right));
        let right_end = self.block.clone();
        self.jump(&merge);
        self.begin(&merge);
        self.value(format!(
            "phi i1 [ {shortcut}, %{left_end} ], [ {right}, %{right_end} ]"
        ))
    }

    pub(in crate::llvm) fn fixed_mul_div_mode(
        &mut self,
        bits: u16,
        scale: u8,
        is_mul: bool,
        mode: i32,
        lhs: &str,
        rhs: &str,
    ) -> (String, String) {
        if bits == 64 {
            let st_slot = self.slot(&Type::Integer(32, true));
            let helper = if is_mul {
                "tsuzuri_fix64_mul_mode"
            } else {
                "tsuzuri_fix64_div_mode"
            };
            let val = self.value(format!(
                "call i64 @{helper}(i64 {lhs}, i64 {rhs}, i32 {scale}, i32 {mode}, ptr {st_slot})"
            ));
            let status = self.value(format!("load i32, ptr {st_slot}"));
            (val, status)
        } else {
            let (alo, ahi) = self.split_fixed_words(128, lhs);
            let (blo, bhi) = self.split_fixed_words(128, rhs);
            let lo_slot = self.slot(&Type::Integer(64, false));
            let hi_slot = self.slot(&Type::Integer(64, false));
            let helper = if is_mul {
                "tsuzuri_fix128_mul_mode"
            } else {
                "tsuzuri_fix128_div_mode"
            };
            let status = self.value(format!(
                "call i32 @{helper}(ptr {lo_slot}, ptr {hi_slot}, i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi}, i32 {scale}, i32 {mode})"
            ));
            let val = self.join_fixed_words(128, &lo_slot, &hi_slot);
            (val, status)
        }
    }

    pub(in crate::llvm) fn fixed_round_unit(
        &mut self,
        bits: u16,
        scale: u8,
        mode: i32,
        operand: &str,
    ) -> (String, String) {
        let (in_lo, in_hi) = self.split_fixed_words(bits, operand);
        let lo_slot = self.slot(&Type::Integer(64, false));
        let hi_slot = self.slot(&Type::Integer(64, false));
        let status = self.value(format!(
            "call i32 @tsuzuri_fix_round_unit(ptr {lo_slot}, ptr {hi_slot}, i64 {in_lo}, i64 {in_hi}, i32 {bits}, i32 {scale}, i32 {mode})"
        ));
        let val = self.join_fixed_words(bits, &lo_slot, &hi_slot);
        (val, status)
    }

    pub(in crate::llvm) fn fixed_overflow_builtin(
        &mut self,
        builtin: Builtin,
        bits: u16,
        scale: u8,
        operands: &[&str],
    ) -> (String, Option<String>) {
        use Builtin::*;
        match builtin {
            FixedFloor | FixedCeil | FixedRound | FixedRoundEven => {
                if scale == 0 {
                    return (operands[0].to_owned(), None);
                }
                let mode = match builtin {
                    FixedFloor => 0,
                    FixedCeil => 1,
                    FixedRound => 3,
                    _ => 4,
                };
                let (val, status) = self.fixed_round_unit(bits, scale, mode, operands[0]);
                let ovf = self.value(format!("icmp ne i32 {status}, 0"));
                (val, Some(ovf))
            }
            FixedMulTrunc => {
                let (val, status) =
                    self.fixed_mul_div_mode(bits, scale, true, 1, operands[0], operands[1]);
                let ovf = self.value(format!("icmp ne i32 {status}, 0"));
                (val, Some(ovf))
            }
            FixedDivTrunc => {
                let non_zero = self.value(format!("icmp ne i{bits} {}, 0", operands[1]));
                self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
                let (val, status) =
                    self.fixed_mul_div_mode(bits, scale, false, 1, operands[0], operands[1]);
                let ovf = self.value(format!("icmp ne i32 {status}, 0"));
                (val, Some(ovf))
            }
            _ => unreachable!("unexpected fixed overflow builtin"),
        }
    }

    pub(in crate::llvm) fn fixed_builtin(
        &mut self,
        instance: &BuiltinInstance,
        signature: &Type,
    ) -> String {
        use Builtin::*;
        let Type::FixedPoint(bits, ref scale_ty) = instance.types[0] else {
            unreachable!("Fixed builtin expects FixedPoint type");
        };
        let Type::Length(scale) = **scale_ty else {
            unreachable!("specialization substitutes fixed-point scale");
        };
        let scale = scale as u8;
        let ty = format!("i{bits}");
        match instance.builtin {
            FixedFromRaw | FixedToRaw => "%arg0".to_owned(),
            FixedScale => scale.to_string(),
            FixedMulExact | FixedDivExact | FixedCheckedMul | FixedCheckedDiv => {
                let is_mul = matches!(instance.builtin, FixedMulExact | FixedCheckedMul);
                let mode = if matches!(instance.builtin, FixedMulExact | FixedDivExact) {
                    2
                } else {
                    0
                };
                let (val, status) =
                    self.fixed_mul_div_mode(bits, scale, is_mul, mode, "%arg0", "%arg1");
                let bad = self.value(format!("icmp ne i32 {status}, 0"));
                let result = signature.after_arguments(2);
                self.integer_none_on(&result, &bad);
                self.integer_some(&result, &instance.types[0], &val)
            }
            FixedMulTrunc => {
                self.fixed_mul_div_mode(bits, scale, true, 1, "%arg0", "%arg1")
                    .0
            }
            FixedDivTrunc => {
                let non_zero = self.value(format!("icmp ne {ty} %arg1, 0"));
                self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
                self.fixed_mul_div_mode(bits, scale, false, 1, "%arg0", "%arg1")
                    .0
            }
            FixedSaturatingMul => {
                self.fixed_mul_div_mode(bits, scale, true, 3, "%arg0", "%arg1")
                    .0
            }
            FixedCheckedAdd | FixedCheckedSub | FixedCheckedNeg => {
                let (op, left, right, arity) = match instance.builtin {
                    FixedCheckedAdd => ("add", "%arg0", "%arg1", 2),
                    FixedCheckedSub => ("sub", "%arg0", "%arg1", 2),
                    _ => ("sub", "0", "%arg0", 1),
                };
                let (val, ovf) = self.checked_integer_arithmetic(bits, true, op, left, right);
                let result = signature.after_arguments(arity);
                self.integer_none_on(&result, &ovf);
                self.integer_some(&result, &instance.types[0], &val)
            }
            FixedSaturatingAdd | FixedSaturatingSub => {
                let op = if instance.builtin == FixedSaturatingAdd {
                    "add"
                } else {
                    "sub"
                };
                let name = format!("@llvm.s{op}.sat.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {name}({ty}, {ty})"));
                self.value(format!("call {ty} {name}({ty} %arg0, {ty} %arg1)"))
            }
            FixedWrappingAdd => self.value(format!("add {ty} %arg0, %arg1")),
            FixedWrappingSub => self.value(format!("sub {ty} %arg0, %arg1")),
            FixedAbs => {
                let name = format!("@llvm.abs.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {name}({ty}, i1 immarg)"));
                self.value(format!("call {ty} {name}({ty} %arg0, i1 false)"))
            }
            FixedMin | FixedMax => {
                let op = if instance.builtin == FixedMin {
                    "smin"
                } else {
                    "smax"
                };
                let name = format!("@llvm.{op}.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {name}({ty}, {ty})"));
                self.value(format!("call {ty} {name}({ty} %arg0, {ty} %arg1)"))
            }
            FixedClamp => {
                // `Fixed.clamp low high value`: `%arg0` = low, `%arg1` = high, `%arg2` = value.
                let ordered = self.value(format!("icmp sle {ty} %arg0, %arg1"));
                self.guard(&ordered, TrapKind::NumericRuntime);
                let smin = format!("@llvm.smin.{ty}");
                let smax = format!("@llvm.smax.{ty}");
                self.intrinsics
                    .insert(format!("declare {ty} {smin}({ty}, {ty})"));
                self.intrinsics
                    .insert(format!("declare {ty} {smax}({ty}, {ty})"));
                let raised = self.value(format!("call {ty} {smax}({ty} %arg2, {ty} %arg0)"));
                self.value(format!("call {ty} {smin}({ty} {raised}, {ty} %arg1)"))
            }
            FixedFloor | FixedCeil | FixedTrunc | FixedRound | FixedRoundEven => {
                if scale == 0 {
                    return "%arg0".to_owned();
                }
                let mode = match instance.builtin {
                    FixedFloor => 0,
                    FixedCeil => 1,
                    FixedTrunc => 2,
                    FixedRound => 3,
                    _ => 4,
                };
                self.fixed_round_unit(bits, scale, mode, "%arg0").0
            }
            FixedRescaleExact | FixedRescaleRoundEven | FixedRescaleTrunc => {
                let Type::FixedPoint(to_bits, ref to_scale_ty) = instance.types[1] else {
                    unreachable!("FixedRescale target is FixedPoint");
                };
                let Type::Length(to_scale) = **to_scale_ty else {
                    unreachable!("specialization substitutes fixed-point scale");
                };
                let mode = match instance.builtin {
                    FixedRescaleRoundEven => 0,
                    FixedRescaleTrunc => 1,
                    _ => 2,
                };
                let (in_lo, in_hi) = self.split_fixed_words(bits, "%arg0");
                let lo_slot = self.slot(&Type::Integer(64, false));
                let hi_slot = self.slot(&Type::Integer(64, false));
                let status = self.value(format!(
                    "call i32 @tsuzuri_fix_rescale_mode(ptr {lo_slot}, ptr {hi_slot}, i64 {in_lo}, i64 {in_hi}, i32 {bits}, i32 {scale}, i32 {to_bits}, i32 {to_scale}, i32 {mode}, i32 0)"
                ));
                let val = self.join_fixed_words(to_bits, &lo_slot, &hi_slot);
                let bad = self.value(format!("icmp ne i32 {status}, 0"));
                let result = signature.after_arguments(1);
                self.integer_none_on(&result, &bad);
                self.integer_some(&result, &instance.types[1], &val)
            }
            FixedScalarDiv => {
                let non_zero = self.value(format!("icmp ne {ty} %arg1, 0"));
                self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
                if bits == 64 {
                    let st_slot = self.slot(&Type::Integer(32, true));
                    self.value(format!(
                        "call i64 @tsuzuri_fix64_div_mode(i64 %arg0, i64 %arg1, i32 0, i32 0, ptr {st_slot})"
                    ))
                } else {
                    let (alo, ahi) = self.split_fixed_words(128, "%arg0");
                    let (blo, bhi) = self.split_fixed_words(128, "%arg1");
                    let lo_slot = self.slot(&Type::Integer(64, false));
                    let hi_slot = self.slot(&Type::Integer(64, false));
                    self.instruction(format!(
                        "call i32 @tsuzuri_fix128_div_mode(ptr {lo_slot}, ptr {hi_slot}, i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi}, i32 0, i32 0)"
                    ));
                    self.join_fixed_words(128, &lo_slot, &hi_slot)
                }
            }
            _ => unreachable!("Fixed builtin handled"),
        }
    }

    pub(in crate::llvm) fn call_rat_out<F>(&mut self, bits: u16, emit_call: F) -> String
    where
        F: FnOnce(&mut Self, &str, &str, &str, &str),
    {
        let nlo = self.slot(&Type::Integer(64, false));
        let nhi = self.slot(&Type::Integer(64, false));
        let dlo = self.slot(&Type::Integer(64, false));
        let dhi = self.slot(&Type::Integer(64, false));
        emit_call(self, &nlo, &nhi, &dlo, &dhi);
        let rn = self.join_fixed_words(bits, &nlo, &nhi);
        let rd = self.join_fixed_words(bits, &dlo, &dhi);
        let p0 = self.value(format!(
            "insertvalue {{ i{bits}, i{bits} }} undef, i{bits} {rn}, 0"
        ));
        self.value(format!(
            "insertvalue {{ i{bits}, i{bits} }} {p0}, i{bits} {rd}, 1"
        ))
    }

    pub(in crate::llvm) fn rational_op_with_overflow(
        &mut self,
        bits: u16,
        op: u8,
        lhs: &str,
        rhs: &str,
    ) -> (String, String) {
        self.rational_op_with_overflow_guarded(bits, op, lhs, rhs, false)
    }

    pub(in crate::llvm) fn rational_op_with_overflow_guarded(
        &mut self,
        bits: u16,
        op: u8,
        lhs: &str,
        rhs: &str,
        skip_zero_guard: bool,
    ) -> (String, String) {
        let pair_ty = format!("{{ i{bits}, i{bits} }}");
        if matches!(op, 3 | 4) && !skip_zero_guard {
            let nb = self.value(format!("extractvalue {pair_ty} {rhs}, 0"));
            let nz = self.value(format!("icmp ne i{bits} {nb}, 0"));
            self.guard(&nz, TrapKind::IntegerDivisionByZero);
        }
        if op <= 3 {
            let sym = format!("@tz.rat.op{op}.b{bits}");
            let res_pair = self.value(format!(
                "call {{ {pair_ty}, i1 }} {sym}({pair_ty} {lhs}, {pair_ty} {rhs})"
            ));
            let val = self.value(format!("extractvalue {{ {pair_ty}, i1 }} {res_pair}, 0"));
            let ovf = self.value(format!("extractvalue {{ {pair_ty}, i1 }} {res_pair}, 1"));
            return (val, ovf);
        }
        let na = self.value(format!("extractvalue {pair_ty} {lhs}, 0"));
        let da = self.value(format!("extractvalue {pair_ty} {lhs}, 1"));
        let nb = self.value(format!("extractvalue {pair_ty} {rhs}, 0"));
        let db = self.value(format!("extractvalue {pair_ty} {rhs}, 1"));
        if bits == 64 {
            let sn_slot = self.slot(&Type::I64);
            let sd_slot = self.slot(&Type::I64);
            let st = self.value(format!(
                "call i32 @tsuzuri_rat64_op(ptr {sn_slot}, ptr {sd_slot}, i64 {na}, i64 {da}, i64 {nb}, i64 {db}, i32 {op})"
            ));
            let rn = self.value(format!("load i64, ptr {sn_slot}"));
            let rd = self.value(format!("load i64, ptr {sd_slot}"));
            let p0 = self.value(format!("insertvalue {pair_ty} undef, i64 {rn}, 0"));
            let p1 = self.value(format!("insertvalue {pair_ty} {p0}, i64 {rd}, 1"));
            let ovf = self.value(format!("icmp ne i32 {st}, 0"));
            (p1, ovf)
        } else {
            let (alo, ahi) = self.split_fixed_words(128, &na);
            let (dalo, dahi) = self.split_fixed_words(128, &da);
            let (blo, bhi) = self.split_fixed_words(128, &nb);
            let (dblo, dbhi) = self.split_fixed_words(128, &db);
            let mut st_val = String::new();
            let val = self.call_rat_out(128, |this, nlo, nhi, dlo, dhi| {
                st_val = this.value(format!(
                    "call i32 @tsuzuri_rat128_op(ptr {nlo}, ptr {nhi}, ptr {dlo}, ptr {dhi}, i64 {alo}, i64 {ahi}, i64 {dalo}, i64 {dahi}, i64 {blo}, i64 {bhi}, i64 {dblo}, i64 {dbhi}, i32 {op})"
                ));
            });
            let ovf = self.value(format!("icmp ne i32 {st_val}, 0"));
            (val, ovf)
        }
    }

    pub(in crate::llvm) fn rational_scalar_op_with_overflow(
        &mut self,
        bits: u16,
        mode: i32,
        rat_val: &str,
        int_val: &str,
    ) -> (String, String) {
        let pair_ty = format!("{{ i{bits}, i{bits} }}");
        if mode == 4 {
            let nz = self.value(format!("icmp ne i{bits} {int_val}, 0"));
            self.guard(&nz, TrapKind::IntegerDivisionByZero);
        } else if mode == 5 {
            let r_na = self.value(format!("extractvalue {pair_ty} {rat_val}, 0"));
            let nz = self.value(format!("icmp ne i{bits} {r_na}, 0"));
            self.guard(&nz, TrapKind::IntegerDivisionByZero);
        }
        let min_val = format!("-{}", 1u128 << (bits - 1));
        let is_min = self.value(format!("icmp eq i{bits} {int_val}, {min_val}"));
        let fast_lbl = self.label();
        let slow_lbl = self.label();
        let merge_lbl = self.label();
        self.branch(&is_min, &slow_lbl, &fast_lbl);

        // Non-MIN integer fits directly in `{ int_val, 1 }` and uses `@tz.rat.op*`.
        self.begin(&fast_lbl);
        let ip0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {int_val}, 0"));
        let ip1 = self.value(format!("insertvalue {pair_ty} {ip0}, i{bits} 1, 1"));
        let (op_code, left, right) = match mode {
            0 => (0u8, rat_val, ip1.as_str()),
            1 => (1u8, rat_val, ip1.as_str()),
            2 => (1u8, ip1.as_str(), rat_val),
            3 => (2u8, rat_val, ip1.as_str()),
            4 => (3u8, rat_val, ip1.as_str()),
            5 => (3u8, ip1.as_str(), rat_val),
            _ => unreachable!(),
        };
        let (f_val, f_ovf) = self.rational_op_with_overflow(bits, op_code, left, right);
        let fast_end = self.block.clone();
        self.jump(&merge_lbl);

        // `i64::MIN` / `i128::MIN` goes through `@tsuzuri_rat*_op` which handles full unsigned magnitude `2^(bits-1)`.
        self.begin(&slow_lbl);
        let r_na = self.value(format!("extractvalue {pair_ty} {rat_val}, 0"));
        let r_da = self.value(format!("extractvalue {pair_ty} {rat_val}, 1"));
        let one = "1";
        let (sna, sda, snb, sdb) = match mode {
            0 | 1 | 3 | 4 => (r_na.as_str(), r_da.as_str(), int_val, one),
            2 | 5 => (int_val, one, r_na.as_str(), r_da.as_str()),
            _ => unreachable!(),
        };
        let (s_val, s_ovf) = if bits == 64 {
            let sn_slot = self.slot(&Type::I64);
            let sd_slot = self.slot(&Type::I64);
            let st = self.value(format!(
                "call i32 @tsuzuri_rat64_op(ptr {sn_slot}, ptr {sd_slot}, i64 {sna}, i64 {sda}, i64 {snb}, i64 {sdb}, i32 {op_code})"
            ));
            let rn = self.value(format!("load i64, ptr {sn_slot}"));
            let rd = self.value(format!("load i64, ptr {sd_slot}"));
            let p0 = self.value(format!("insertvalue {pair_ty} undef, i64 {rn}, 0"));
            let p1 = self.value(format!("insertvalue {pair_ty} {p0}, i64 {rd}, 1"));
            let ovf = self.value(format!("icmp ne i32 {st}, 0"));
            (p1, ovf)
        } else {
            let (alo, ahi) = self.split_fixed_words(128, sna);
            let (dalo, dahi) = self.split_fixed_words(128, sda);
            let (blo, bhi) = self.split_fixed_words(128, snb);
            let (dblo, dbhi) = self.split_fixed_words(128, sdb);
            let mut st_val = String::new();
            let val = self.call_rat_out(128, |this, nlo, nhi, dlo, dhi| {
                st_val = this.value(format!(
                    "call i32 @tsuzuri_rat128_op(ptr {nlo}, ptr {nhi}, ptr {dlo}, ptr {dhi}, i64 {alo}, i64 {ahi}, i64 {dalo}, i64 {dahi}, i64 {blo}, i64 {bhi}, i64 {dblo}, i64 {dbhi}, i32 {op_code})"
                ));
            });
            let ovf = self.value(format!("icmp ne i32 {st_val}, 0"));
            (val, ovf)
        };
        let slow_end = self.block.clone();
        self.jump(&merge_lbl);

        self.begin(&merge_lbl);
        let val = self.value(format!(
            "phi {pair_ty} [ {f_val}, %{fast_end} ], [ {s_val}, %{slow_end} ]"
        ));
        let ovf = self.value(format!(
            "phi i1 [ {f_ovf}, %{fast_end} ], [ {s_ovf}, %{slow_end} ]"
        ));
        (val, ovf)
    }

    pub(in crate::llvm) fn rational_builtin(
        &mut self,
        instance: &BuiltinInstance,
        signature: &Type,
    ) -> String {
        use Builtin::*;
        let Type::Rational(bits) = instance.types[0] else {
            unreachable!("Rational builtin expects Rational type");
        };
        let pair_ty = format!("{{ i{bits}, i{bits} }}");
        let canonical_arg = |this: &mut Self, arg: &str| -> (String, String) {
            let na = this.value(format!("extractvalue {pair_ty} {arg}, 0"));
            let da = this.value(format!("extractvalue {pair_ty} {arg}, 1"));
            if bits == 64 {
                let cn_s = this.slot(&Type::I64);
                let cd_s = this.slot(&Type::I64);
                this.instruction(format!(
                    "call void @tsuzuri_rat64_canonical(ptr {cn_s}, ptr {cd_s}, i64 {na}, i64 {da})"
                ));
                (
                    this.value(format!("load i64, ptr {cn_s}")),
                    this.value(format!("load i64, ptr {cd_s}")),
                )
            } else {
                let (nlo, nhi) = this.split_fixed_words(128, &na);
                let (dlo, dhi) = this.split_fixed_words(128, &da);
                let cn_lo = this.slot(&Type::Integer(64, false));
                let cn_hi = this.slot(&Type::Integer(64, false));
                let cd_lo = this.slot(&Type::Integer(64, false));
                let cd_hi = this.slot(&Type::Integer(64, false));
                this.instruction(format!(
                    "call void @tsuzuri_rat128_canonical(ptr {cn_lo}, ptr {cn_hi}, ptr {cd_lo}, ptr {cd_hi}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi})"
                ));
                (
                    this.join_fixed_words(128, &cn_lo, &cn_hi),
                    this.join_fixed_words(128, &cd_lo, &cd_hi),
                )
            }
        };
        match instance.builtin {
            RationalMake | RationalCheckedMake => {
                let mut status = String::new();
                let val = if bits == 64 {
                    let out_n = self.slot(&Type::I64);
                    let out_d = self.slot(&Type::I64);
                    status = self.value(format!(
                        "call i32 @tsuzuri_rat64_make(ptr {out_n}, ptr {out_d}, i64 %arg0, i64 %arg1)"
                    ));
                    let rn = self.value(format!("load i64, ptr {out_n}"));
                    let rd = self.value(format!("load i64, ptr {out_d}"));
                    let p0 = self.value(format!("insertvalue {pair_ty} undef, i64 {rn}, 0"));
                    self.value(format!("insertvalue {pair_ty} {p0}, i64 {rd}, 1"))
                } else {
                    let (nlo, nhi) = self.split_fixed_words(128, "%arg0");
                    let (dlo, dhi) = self.split_fixed_words(128, "%arg1");
                    self.call_rat_out(128, |this, onlo, onhi, odlo, odhi| {
                        status = this.value(format!(
                            "call i32 @tsuzuri_rat128_make(ptr {onlo}, ptr {onhi}, ptr {odlo}, ptr {odhi}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi})"
                        ));
                    })
                };
                if instance.builtin == RationalMake {
                    let non_zero = self.value(format!("icmp ne i32 {status}, 3"));
                    self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
                    let ok = self.value(format!("icmp eq i32 {status}, 0"));
                    self.guard(&ok, TrapKind::RationalOverflow);
                    val
                } else {
                    let bad = self.value(format!("icmp ne i32 {status}, 0"));
                    let result = signature.after_arguments(2);
                    self.integer_none_on(&result, &bad);
                    self.integer_some(&result, &instance.types[0], &val)
                }
            }
            RationalNum => canonical_arg(self, "%arg0").0,
            RationalDen => canonical_arg(self, "%arg0").1,
            RationalToPair => {
                let (cn, cd) = canonical_arg(self, "%arg0");
                let p0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {cn}, 0"));
                self.value(format!("insertvalue {pair_ty} {p0}, i{bits} {cd}, 1"))
            }
            RationalReciprocal | RationalCheckedReciprocal => {
                let na = self.value(format!("extractvalue {pair_ty} %arg0, 0"));
                let da = self.value(format!("extractvalue {pair_ty} %arg0, 1"));
                if instance.builtin == RationalReciprocal {
                    let nz = self.value(format!("icmp ne i{bits} {na}, 0"));
                    self.guard(&nz, TrapKind::IntegerDivisionByZero);
                } else {
                    let is_zero = self.value(format!("icmp eq i{bits} {na}, 0"));
                    let result = signature.after_arguments(1);
                    self.integer_none_on(&result, &is_zero);
                }
                let neg = self.value(format!("icmp slt i{bits} {na}, 0"));
                let neg_na = self.value(format!("sub i{bits} 0, {na}"));
                let abs_na = self.value(format!("select i1 {neg}, i{bits} {neg_na}, i{bits} {na}"));
                let neg_da = self.value(format!("sub i{bits} 0, {da}"));
                let rn = self.value(format!("select i1 {neg}, i{bits} {neg_da}, i{bits} {da}"));
                let p0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {rn}, 0"));
                let val = self.value(format!("insertvalue {pair_ty} {p0}, i{bits} {abs_na}, 1"));
                if instance.builtin == RationalReciprocal {
                    val
                } else {
                    let result = signature.after_arguments(1);
                    self.integer_some(&result, &instance.types[0], &val)
                }
            }
            RationalAbs => {
                let na = self.value(format!("extractvalue {pair_ty} %arg0, 0"));
                let neg = self.value(format!("icmp slt i{bits} {na}, 0"));
                let neg_na = self.value(format!("sub i{bits} 0, {na}"));
                let abs_na = self.value(format!("select i1 {neg}, i{bits} {neg_na}, i{bits} {na}"));
                self.value(format!("insertvalue {pair_ty} %arg0, i{bits} {abs_na}, 0"))
            }
            RationalPowi => {
                let na = self.value(format!("extractvalue {pair_ty} %arg1, 0"));
                let da = self.value(format!("extractvalue {pair_ty} %arg1, 1"));
                let (nlo, nhi) = self.split_fixed_words(bits, &na);
                let (dlo, dhi) = self.split_fixed_words(bits, &da);
                let mut status = String::new();
                let val = self.call_rat_out(bits, |this, onlo, onhi, odlo, odhi| {
                    status = this.value(format!(
                        "call i32 @tsuzuri_rat_powi(ptr {onlo}, ptr {onhi}, ptr {odlo}, ptr {odhi}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi}, i32 {bits}, i32 %arg0)"
                    ));
                });
                let non_zero = self.value(format!("icmp ne i32 {status}, 3"));
                self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
                let ok = self.value(format!("icmp eq i32 {status}, 0"));
                self.guard(&ok, TrapKind::RationalOverflow);
                val
            }
            RationalFloor | RationalCeil | RationalTrunc | RationalRound | RationalRoundEven => {
                let mode = match instance.builtin {
                    RationalFloor => 0,
                    RationalCeil => 1,
                    RationalTrunc => 2,
                    RationalRound => 3,
                    RationalRoundEven => 4,
                    _ => unreachable!(),
                };
                let na = self.value(format!("extractvalue {pair_ty} %arg0, 0"));
                let da = self.value(format!("extractvalue {pair_ty} %arg0, 1"));
                let (nlo, nhi) = self.split_fixed_words(bits, &na);
                let (dlo, dhi) = self.split_fixed_words(bits, &da);
                let lo_s = self.slot(&Type::Integer(64, false));
                let hi_s = self.slot(&Type::Integer(64, false));
                self.instruction(format!(
                    "call void @tsuzuri_rat_round_unit(ptr {lo_s}, ptr {hi_s}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi}, i32 {bits}, i32 {mode})"
                ));
                let q = self.join_fixed_words(bits, &lo_s, &hi_s);
                let p0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {q}, 0"));
                self.value(format!("insertvalue {pair_ty} {p0}, i{bits} 1, 1"))
            }
            RationalCheckedAdd | RationalCheckedSub | RationalCheckedMul | RationalCheckedDiv => {
                if instance.builtin == RationalCheckedDiv {
                    let nb = self.value(format!("extractvalue {pair_ty} %arg1, 0"));
                    let is_zero = self.value(format!("icmp eq i{bits} {nb}, 0"));
                    let result = signature.after_arguments(2);
                    self.integer_none_on(&result, &is_zero);
                }
                let op = match instance.builtin {
                    RationalCheckedAdd => 0,
                    RationalCheckedSub => 1,
                    RationalCheckedMul => 2,
                    RationalCheckedDiv => 3,
                    _ => unreachable!(),
                };
                let sym = format!("@tz.rat.op{op}.b{bits}");
                let res_pair = self.value(format!(
                    "call {{ {pair_ty}, i1 }} {sym}({pair_ty} %arg0, {pair_ty} %arg1)"
                ));
                let val = self.value(format!("extractvalue {{ {pair_ty}, i1 }} {res_pair}, 0"));
                let ovf = self.value(format!("extractvalue {{ {pair_ty}, i1 }} {res_pair}, 1"));
                let result = signature.after_arguments(2);
                self.integer_none_on(&result, &ovf);
                self.integer_some(&result, &instance.types[0], &val)
            }
            RationalApproximate => {
                let (mlo, mhi) = self.split_fixed_words(bits, "%arg0");
                let na = self.value(format!("extractvalue {pair_ty} %arg1, 0"));
                let da = self.value(format!("extractvalue {pair_ty} %arg1, 1"));
                let (nlo, nhi) = self.split_fixed_words(bits, &na);
                let (dlo, dhi) = self.split_fixed_words(bits, &da);
                let mut status = String::new();
                let val = self.call_rat_out(bits, |this, onlo, onhi, odlo, odhi| {
                    status = this.value(format!(
                        "call i32 @tsuzuri_rat_approximate(ptr {onlo}, ptr {onhi}, ptr {odlo}, ptr {odhi}, i64 {nlo}, i64 {nhi}, i64 {dlo}, i64 {dhi}, i64 {mlo}, i64 {mhi}, i32 {bits})"
                    ));
                });
                let ok = self.value(format!("icmp eq i32 {status}, 0"));
                self.guard(&ok, TrapKind::NumericRuntime);
                val
            }
            RationalScalarOp => {
                // Modes 0..=5 passed as constant i32 %arg2 from `std/Rational.tz`.
                let na = self.value(format!("extractvalue {pair_ty} %arg0, 0"));
                let da = self.value(format!("extractvalue {pair_ty} %arg0, 1"));
                // Check division by zero for mode 4 (`r / i`) and mode 5 (`i / r`).
                let is_m4 = self.value("icmp eq i32 %arg2, 4");
                let i_zero = self.value(format!("icmp eq i{bits} %arg1, 0"));
                let bad4 = self.value(format!("and i1 {is_m4}, {i_zero}"));
                let is_m5 = self.value("icmp eq i32 %arg2, 5");
                let r_zero = self.value(format!("icmp eq i{bits} {na}, 0"));
                let bad5 = self.value(format!("and i1 {is_m5}, {r_zero}"));
                let div_zero = self.value(format!("or i1 {bad4}, {bad5}"));
                let nz = self.value(format!("xor i1 {div_zero}, true"));
                self.guard(&nz, TrapKind::IntegerDivisionByZero);

                // Map mode (0=add, 1=r-i, 2=i-r, 3=mul, 4=r/i, 5=i/r) to `op` and operand order.
                let rev = self.value("icmp eq i32 %arg2, 2");
                let rev5 = self.value("icmp eq i32 %arg2, 5");
                let is_rev = self.value(format!("or i1 {rev}, {rev5}"));
                let sna = self.value(format!("select i1 {is_rev}, i{bits} %arg1, i{bits} {na}"));
                let sda = self.value(format!("select i1 {is_rev}, i{bits} 1, i{bits} {da}"));
                let snb = self.value(format!("select i1 {is_rev}, i{bits} {na}, i{bits} %arg1"));
                let sdb = self.value(format!("select i1 {is_rev}, i{bits} {da}, i{bits} 1"));
                let is_add = self.value("icmp eq i32 %arg2, 0");
                let is_mul = self.value("icmp eq i32 %arg2, 3");
                let is_div = self.value("icmp sge i32 %arg2, 4");
                let op1 = self.value(format!("select i1 {is_add}, i32 0, i32 1"));
                let op2 = self.value(format!("select i1 {is_mul}, i32 2, i32 {op1}"));
                let op_c = self.value(format!("select i1 {is_div}, i32 3, i32 {op2}"));

                let min_val = format!("-{}", 1u128 << (bits - 1));
                let is_min = self.value(format!("icmp eq i{bits} %arg1, {min_val}"));
                let fast_add = self.label();
                let fast_sub = self.label();
                let fast_mul = self.label();
                let fast_div = self.label();
                let dispatch_lbl = self.label();
                let slow_lbl = self.label();
                let merge_lbl = self.label();
                self.branch(&is_min, &slow_lbl, &dispatch_lbl);

                self.begin(&dispatch_lbl);
                let lp0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {sna}, 0"));
                let lhs_p = self.value(format!("insertvalue {pair_ty} {lp0}, i{bits} {sda}, 1"));
                let rp0 = self.value(format!("insertvalue {pair_ty} undef, i{bits} {snb}, 0"));
                let rhs_p = self.value(format!("insertvalue {pair_ty} {rp0}, i{bits} {sdb}, 1"));
                self.instruction(format!(
                    "switch i32 {op_c}, label %{fast_div} [ i32 0, label %{fast_add} i32 1, label %{fast_sub} i32 2, label %{fast_mul} ]"
                ));

                let mut fast_arms = Vec::with_capacity(4);
                for (op_idx, lbl) in [
                    (0u8, &fast_add),
                    (1u8, &fast_sub),
                    (2u8, &fast_mul),
                    (3u8, &fast_div),
                ] {
                    self.begin(lbl);
                    let (fv, fovf) = self.rational_op_with_overflow(bits, op_idx, &lhs_p, &rhs_p);
                    let end_lbl = self.block.clone();
                    self.jump(&merge_lbl);
                    fast_arms.push((fv, fovf, end_lbl));
                }

                self.begin(&slow_lbl);
                let (s_val, st) = if bits == 64 {
                    let sn_s = self.slot(&Type::I64);
                    let sd_s = self.slot(&Type::I64);
                    let st = self.value(format!(
                        "call i32 @tsuzuri_rat64_op(ptr {sn_s}, ptr {sd_s}, i64 {sna}, i64 {sda}, i64 {snb}, i64 {sdb}, i32 {op_c})"
                    ));
                    let rn = self.value(format!("load i64, ptr {sn_s}"));
                    let rd = self.value(format!("load i64, ptr {sd_s}"));
                    let p0 = self.value(format!("insertvalue {pair_ty} undef, i64 {rn}, 0"));
                    let p1 = self.value(format!("insertvalue {pair_ty} {p0}, i64 {rd}, 1"));
                    (p1, st)
                } else {
                    let (alo, ahi) = self.split_fixed_words(128, &sna);
                    let (dalo, dahi) = self.split_fixed_words(128, &sda);
                    let (blo, bhi) = self.split_fixed_words(128, &snb);
                    let (dblo, dbhi) = self.split_fixed_words(128, &sdb);
                    let mut st_v = String::new();
                    let v = self.call_rat_out(128, |this, nlo, nhi, dlo, dhi| {
                        st_v = this.value(format!(
                            "call i32 @tsuzuri_rat128_op(ptr {nlo}, ptr {nhi}, ptr {dlo}, ptr {dhi}, i64 {alo}, i64 {ahi}, i64 {dalo}, i64 {dahi}, i64 {blo}, i64 {bhi}, i64 {dblo}, i64 {dbhi}, i32 {op_c})"
                        ));
                    });
                    (v, st_v)
                };
                let s_ovf = self.value(format!("icmp ne i32 {st}, 0"));
                let slow_end = self.block.clone();
                self.jump(&merge_lbl);

                self.begin(&merge_lbl);
                let mut val_phi = format!("phi {pair_ty} ");
                let mut ovf_phi = String::from("phi i1 ");
                for (fv, fovf, lbl) in &fast_arms {
                    let _ = write!(val_phi, "[ {fv}, %{lbl} ], ");
                    let _ = write!(ovf_phi, "[ {fovf}, %{lbl} ], ");
                }
                let _ = write!(val_phi, "[ {s_val}, %{slow_end} ]");
                let _ = write!(ovf_phi, "[ {s_ovf}, %{slow_end} ]");
                let val = self.value(val_phi);
                let ovf = self.value(ovf_phi);
                let ok = self.value(format!("xor i1 {ovf}, true"));
                self.guard(&ok, TrapKind::RationalOverflow);
                val
            }
            _ => unreachable!("Rational builtin handled"),
        }
    }

    pub(in crate::llvm) fn split_fixed_words(
        &mut self,
        bits: u16,
        value: &str,
    ) -> (String, String) {
        if bits == 64 {
            (value.to_owned(), "0".to_owned())
        } else {
            let lo = self.value(format!("trunc i128 {value} to i64"));
            let shifted = self.value(format!("lshr i128 {value}, 64"));
            let hi = self.value(format!("trunc i128 {shifted} to i64"));
            (lo, hi)
        }
    }

    pub(in crate::llvm) fn join_fixed_words(
        &mut self,
        bits: u16,
        lo_slot: &str,
        hi_slot: &str,
    ) -> String {
        let lo64 = self.value(format!("load i64, ptr {lo_slot}"));
        if bits == 64 {
            lo64
        } else {
            let hi64 = self.value(format!("load i64, ptr {hi_slot}"));
            let lo = self.value(format!("zext i64 {lo64} to i128"));
            let hi_ext = self.value(format!("zext i64 {hi64} to i128"));
            let hi = self.value(format!("shl i128 {hi_ext}, 64"));
            self.value(format!("or i128 {hi}, {lo}"))
        }
    }

    pub(in crate::llvm) fn fixed_mul_with_overflow(
        &mut self,
        bits: u16,
        scale: u8,
        lhs: &str,
        rhs: &str,
    ) -> (String, String) {
        if scale == 0 {
            return self.checked_integer_arithmetic(bits, true, "mul", lhs, rhs);
        }
        if bits == 64 {
            let pair = self.value(format!(
                "call {{ i64, i1 }} @tz.fix64.mul.s{scale}(i64 {lhs}, i64 {rhs})"
            ));
            let res = self.value(format!("extractvalue {{ i64, i1 }} {pair}, 0"));
            let ovf = self.value(format!("extractvalue {{ i64, i1 }} {pair}, 1"));
            return (res, ovf);
        }
        let (alo, ahi) = self.split_fixed_words(128, lhs);
        let (blo, bhi) = self.split_fixed_words(128, rhs);
        let lo_slot = self.slot(&Type::Integer(64, false));
        let hi_slot = self.slot(&Type::Integer(64, false));
        let status = self.value(format!(
            "call i32 @tsuzuri_fix128_mul_mode(ptr {lo_slot}, ptr {hi_slot}, i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi}, i32 {scale}, i32 0)"
        ));
        let res = self.join_fixed_words(128, &lo_slot, &hi_slot);
        let ovf = self.value(format!("icmp ne i32 {status}, 0"));
        (res, ovf)
    }

    pub(in crate::llvm) fn fixed_div_with_overflow(
        &mut self,
        bits: u16,
        scale: u8,
        lhs: &str,
        rhs: &str,
    ) -> (String, String) {
        self.fixed_div_with_overflow_guarded(bits, scale, lhs, rhs, false)
    }

    pub(in crate::llvm) fn fixed_div_with_overflow_guarded(
        &mut self,
        bits: u16,
        scale: u8,
        lhs: &str,
        rhs: &str,
        skip_zero_guard: bool,
    ) -> (String, String) {
        if !skip_zero_guard {
            let non_zero = self.value(format!("icmp ne i{bits} {rhs}, 0"));
            self.guard(&non_zero, TrapKind::IntegerDivisionByZero);
        }
        if bits == 64 {
            let st_slot = self.slot(&Type::Integer(32, true));
            let res = self.value(format!(
                "call i64 @tsuzuri_fix64_div_mode(i64 {lhs}, i64 {rhs}, i32 {scale}, i32 0, ptr {st_slot})"
            ));
            let status = self.value(format!("load i32, ptr {st_slot}"));
            let ovf = self.value(format!("icmp ne i32 {status}, 0"));
            return (res, ovf);
        }
        let (alo, ahi) = self.split_fixed_words(128, lhs);
        let (blo, bhi) = self.split_fixed_words(128, rhs);
        let lo_slot = self.slot(&Type::Integer(64, false));
        let hi_slot = self.slot(&Type::Integer(64, false));
        let status = self.value(format!(
            "call i32 @tsuzuri_fix128_div_mode(ptr {lo_slot}, ptr {hi_slot}, i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi}, i32 {scale}, i32 0)"
        ));
        let res = self.join_fixed_words(128, &lo_slot, &hi_slot);
        let ovf = self.value(format!("icmp ne i32 {status}, 0"));
        (res, ovf)
    }

    #[inline(never)]
    pub(in crate::llvm) fn binary(
        &mut self,
        operator: BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
    ) -> String {
        use BinaryOp::*;
        if left.ty.is_string() {
            if operator == Add {
                if let (Some(mut a), Some(b)) = (
                    frame::literal_concat(left, self.module),
                    frame::literal_concat(right, self.module),
                ) {
                    frame::append_literal(&mut a, b);
                    return self.expression(&TypedExpr {
                        kind: TypedExprKind::String(a),
                        ty: left.ty.clone(),
                        span: self.current_span,
                    });
                }
            }
            if matches!(
                operator,
                Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual
            ) && left.ty == Type::String
                && let Some(cmp) = self.try_emit_concat_comparison(operator, left, right)
            {
                return cmp;
            }
            let left_borrowed = matches!(left.kind, TypedExprKind::ReferenceOperand(_));
            let right_borrowed = matches!(right.kind, TypedExprKind::ReferenceOperand(_));
            let take_left = operator == Add && !left_borrowed;
            let take_right = operator == Add && !right_borrowed;
            // Concatenation reads both operands and then destroys owned ones; borrowed reference
            // operands (`ReferenceOperand`) are read in place and never appended into or freed (A40).
            let (lhs, left_frames) = if take_left {
                self.take_operand(left)
            } else {
                self.read_operand(left)
            };
            let (rhs, right_frames) = if take_right {
                self.take_operand(right)
            } else {
                self.read_operand(right)
            };
            let ty = self.ty(&left.ty);
            let runtime = &ty[1..];
            let result = match operator {
                Add => {
                    let operation = if take_left && left_frames.is_empty() {
                        "append"
                    } else {
                        "concat"
                    };
                    self.value(format!(
                        "call {ty} @{runtime}.{operation}({ty} {lhs}, {ty} {rhs})"
                    ))
                }
                Equal | NotEqual => {
                    self.value(format!("call i1 @{runtime}.equal({ty} {lhs}, {ty} {rhs})"))
                }
                Less | LessEqual | Greater | GreaterEqual => {
                    let order = self.value(format!(
                        "call i32 @{runtime}.compare({ty} {lhs}, {ty} {rhs})"
                    ));
                    let predicate = match operator {
                        Less => "slt",
                        LessEqual => "sle",
                        Greater => "sgt",
                        GreaterEqual => "sge",
                        _ => unreachable!(),
                    };
                    self.value(format!("icmp {predicate} i32 {order}, 0"))
                }
                _ => unreachable!("string operator checked"),
            };
            if take_left {
                if left_frames.is_empty() {
                    self.forget_temporary(&lhs);
                } else {
                    self.drop_framed(&left.ty, &lhs, &left_frames);
                }
            } else {
                self.release_operand(left, &lhs, &left_frames);
            }
            if take_right {
                self.drop_framed(&right.ty, &rhs, &right_frames);
            } else {
                self.release_operand(right, &rhs, &right_frames);
            }
            return if operator == NotEqual {
                self.value(format!("xor i1 {result}, 1"))
            } else {
                result
            };
        }
        let lhs = self.expression(left);
        let mut rhs = self.expression(right);
        if let Type::Simd(vector) = left.ty {
            return self.simd_binary(operator, vector, &lhs, &rhs, &right.ty);
        }
        if operator == Power {
            let span = self.current_span;
            let anchor = self.overflow_anchor(span, left.span.end, right.span.start, "**");
            return self.power(&left.ty, &lhs, &rhs, false, anchor);
        }
        let ty = self.ty(&left.ty);
        if matches!(left.ty, Type::Binary(16)) && self.globals.f16.arithmetic() {
            return self.half_binary(operator, &lhs, &rhs);
        }
        if let Type::Rational(bits) = left.ty {
            match operator {
                Add | Subtract | Multiply | Divide | Remainder => {
                    let op = match operator {
                        Add => 0,
                        Subtract => 1,
                        Multiply => 2,
                        Divide => 3,
                        Remainder => 4,
                        _ => unreachable!(),
                    };
                    let skip_zero = matches!(op, 3 | 4)
                        && self.globals.range_flags == RangeFlags::Proven
                        && !self.module.refinement_entries.is_empty()
                        && self
                            .ranges
                            .division_safe(self.module, left, right, &left.ty)
                            .0;
                    let (val, ovf) =
                        self.rational_op_with_overflow_guarded(bits, op, &lhs, &rhs, skip_zero);
                    let ok = self.value(format!("xor i1 {ovf}, true"));
                    self.guard(&ok, TrapKind::RationalOverflow);
                    return val;
                }
                Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual => {
                    let pred = match operator {
                        Equal => "eq",
                        NotEqual => "ne",
                        Less => "slt",
                        LessEqual => "sle",
                        Greater => "sgt",
                        _ => "sge",
                    };
                    let pair_ty = format!("{{ i{bits}, i{bits} }}");
                    let na = self.value(format!("extractvalue {pair_ty} {lhs}, 0"));
                    let da = self.value(format!("extractvalue {pair_ty} {lhs}, 1"));
                    let nb = self.value(format!("extractvalue {pair_ty} {rhs}, 0"));
                    let db = self.value(format!("extractvalue {pair_ty} {rhs}, 1"));
                    if bits == 64 {
                        let na128 = self.value(format!("sext i64 {na} to i128"));
                        let da128 = self.value(format!("sext i64 {da} to i128"));
                        let nb128 = self.value(format!("sext i64 {nb} to i128"));
                        let db128 = self.value(format!("sext i64 {db} to i128"));
                        let p1 = self.value(format!("mul nsw i128 {na128}, {db128}"));
                        let p2 = self.value(format!("mul nsw i128 {nb128}, {da128}"));
                        return self.value(format!("icmp {pred} i128 {p1}, {p2}"));
                    }
                    let (alo, ahi) = self.split_fixed_words(128, &na);
                    let (dalo, dahi) = self.split_fixed_words(128, &da);
                    let (blo, bhi) = self.split_fixed_words(128, &nb);
                    let (dblo, dbhi) = self.split_fixed_words(128, &db);
                    let cmp = self.value(format!(
                        "call i32 @tsuzuri_rat128_cmp(i64 {alo}, i64 {ahi}, i64 {dalo}, i64 {dahi}, i64 {blo}, i64 {bhi}, i64 {dblo}, i64 {dbhi})"
                    ));
                    return self.value(format!("icmp {pred} i32 {cmp}, 0"));
                }
                _ => unreachable!("rational operator checked"),
            }
        }
        if let Type::FixedPoint(bits, ref scale_ty) = left.ty {
            let Type::Length(scale) = **scale_ty else {
                unreachable!("specialization substitutes fixed-point scale");
            };
            let scale = scale as u8;
            let span = self.current_span;
            match operator {
                Add | Subtract => {
                    let (op, sym, insn) = if operator == Add {
                        (overflow::Operation::Add, "+", "add")
                    } else {
                        (overflow::Operation::Subtract, "-", "sub")
                    };
                    let anchor = self.overflow_anchor(span, left.span.end, right.span.start, sym);
                    self.overflow_check(op, &left.ty, span, anchor, &lhs, &rhs);
                    return self.value(format!("{insn} i{bits} {lhs}, {rhs}"));
                }
                Multiply => {
                    let anchor = self.overflow_anchor(span, left.span.end, right.span.start, "*");
                    let (res, ovf) = self.fixed_mul_with_overflow(bits, scale, &lhs, &rhs);
                    self.overflow_flag(overflow::Operation::Multiply, &left.ty, span, anchor, &ovf);
                    return res;
                }
                Divide => {
                    let anchor = self.overflow_anchor(span, left.span.end, right.span.start, "/");
                    let skip_zero = self.globals.range_flags == RangeFlags::Proven
                        && !self.module.refinement_entries.is_empty()
                        && self
                            .ranges
                            .division_safe(self.module, left, right, &left.ty)
                            .0;
                    let (res, ovf) =
                        self.fixed_div_with_overflow_guarded(bits, scale, &lhs, &rhs, skip_zero);
                    self.overflow_flag(overflow::Operation::Divide, &left.ty, span, anchor, &ovf);
                    return res;
                }
                Remainder => {
                    let proven_nz = self.globals.range_flags == RangeFlags::Proven
                        && !self.module.refinement_entries.is_empty()
                        && self
                            .ranges
                            .division_safe(self.module, left, right, &left.ty)
                            .0;
                    if !proven_nz {
                        let nz = self.value(format!("icmp ne i{bits} {rhs}, 0"));
                        self.guard(&nz, TrapKind::IntegerDivisionByZero);
                    }
                    let is_neg_one = self.value(format!("icmp eq i{bits} {rhs}, -1"));
                    let safe_rhs =
                        self.value(format!("select i1 {is_neg_one}, i{bits} 1, i{bits} {rhs}"));
                    return self.value(format!("srem i{bits} {lhs}, {safe_rhs}"));
                }
                Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual => {
                    let pred = match operator {
                        Equal => "eq",
                        NotEqual => "ne",
                        Less => "slt",
                        LessEqual => "sle",
                        Greater => "sgt",
                        _ => "sge",
                    };
                    return self.value(format!("icmp {pred} i{bits} {lhs}, {rhs}"));
                }
                _ => unreachable!("fixed-point operator checked"),
            }
        }
        if let Type::Decimal(bits @ (32 | 64)) = left.ty {
            if matches!(operator, Add | Subtract | Multiply | Divide) {
                if bits == 64 && matches!(operator, Add | Subtract) {
                    let helper = if operator == Add {
                        "@tz.bid64.add"
                    } else {
                        "@tz.bid64.sub"
                    };
                    return self.value(format!("call i64 {helper}(i64 {lhs}, i64 {rhs})"));
                }
                let name = match operator {
                    Add => "add",
                    Subtract => "sub",
                    Multiply => "mul",
                    _ => "div",
                };
                return self.value(format!(
                    "call i{bits} @tsuzuri_bid{bits}_{name}(i{bits} {lhs}, i{bits} {rhs})"
                ));
            }
            let order = if bits == 64 {
                self.value(format!("call i32 @tz.bid64.cmp(i64 {lhs}, i64 {rhs})"))
            } else {
                self.value(format!("call i32 @tsuzuri_bid32_cmp(i32 {lhs}, i32 {rhs})"))
            };
            let (predicate, value) = match operator {
                Equal => ("eq", 0),
                NotEqual => ("ne", 0),
                Less => ("slt", 0),
                LessEqual => ("sle", 0),
                Greater => ("eq", 1),
                GreaterEqual => ("ule", 1),
                _ => unreachable!("decimal operator checked"),
            };
            return self.value(format!("icmp {predicate} i32 {order}, {value}"));
        }
        if matches!(left.ty, Type::Decimal(_) | Type::Binary(16 | 128)) {
            let a = self.spill(&left.ty, &lhs);
            let b = self.spill(&right.ty, &rhs);
            let kind = numeric_kind(&left.ty);
            if matches!(operator, Add | Subtract | Multiply | Divide) {
                let op = match operator {
                    Add => 0,
                    Subtract => 1,
                    Multiply => 2,
                    _ => 3,
                };
                let output = self.slot(&left.ty);
                self.instruction(format!(
                    "call void @tsuzuri_soft_op(ptr {output}, ptr {a}, ptr {b}, i32 {kind}, i32 {op})"
                ));
                return self.value(format!("load {ty}, ptr {output}"));
            }
            let order = self.value(format!(
                "call i32 @tsuzuri_soft_cmp(ptr {a}, ptr {b}, i32 {kind})"
            ));
            let (predicate, value) = match operator {
                Equal => ("eq", 0),
                NotEqual => ("ne", 0),
                Less => ("slt", 0),
                LessEqual => ("sle", 0),
                Greater => ("eq", 1),
                GreaterEqual => ("ule", 1),
                _ => unreachable!("software float operator checked"),
            };
            return self.value(format!("icmp {predicate} i32 {order}, {value}"));
        }
        if matches!(operator, Divide | Remainder) && left.ty.is_integer() {
            // A60 Phase 4: elide provably redundant division traps in `Proven` mode only when
            // refinements/ranges prove safety; `Audit` and `Off` preserve the runtime guards.
            let (proven_nz, proven_no_ovf) = if self.globals.range_flags == RangeFlags::Proven
                && !self.module.refinement_entries.is_empty()
            {
                self.ranges
                    .division_safe(self.module, left, right, &left.ty)
            } else {
                (false, false)
            };
            let need_signed_ovf = matches!(left.ty, Type::Integer(_, true)) && !proven_no_ovf;
            if !proven_nz || need_signed_ovf {
                let trap_info = self.globals.traps.is_some();
                let mut valid = if !proven_nz {
                    let nz = self.value(format!("icmp ne {ty} {rhs}, 0"));
                    if trap_info {
                        self.guard(&nz, TrapKind::IntegerDivisionByZero);
                    }
                    Some(nz)
                } else {
                    None
                };
                if need_signed_ovf && let Type::Integer(bits, true) = left.ty {
                    let minimum =
                        self.value(format!("icmp eq {ty} {lhs}, {}", 1u128 << (bits - 1)));
                    let negative_one = self.value(format!("icmp eq {ty} {rhs}, -1"));
                    let overflow = self.value(format!("and i1 {minimum}, {negative_one}"));
                    let no_overflow = self.value(format!("xor i1 {overflow}, 1"));
                    if trap_info {
                        self.guard(&no_overflow, TrapKind::IntegerDivisionOverflow);
                    } else {
                        valid = Some(match valid {
                            Some(prev) => self.value(format!("and i1 {prev}, {no_overflow}")),
                            None => no_overflow,
                        });
                    }
                }
                if !trap_info && let Some(cond) = valid {
                    self.guard(&cond, TrapKind::IntegerDivisionByZero);
                }
            }
            // PR98 Phase 2: narrow 64-bit `/` and `%` to 32-bit unsigned division/remainder when
            // range proofs show both operands lie in `[0, u32::MAX]`.
            if matches!(left.ty, Type::Integer(64, _))
                && self.globals.range_flags != RangeFlags::Off
                && self.ranges.fits_u32_division(self.module, left, right)
            {
                if self.globals.range_flags == RangeFlags::Audit {
                    let l_ok = self.value(format!("icmp ule i64 {lhs}, {}", u32::MAX));
                    let r_ok = self.value(format!("icmp ule i64 {rhs}, {}", u32::MAX));
                    let ok = self.value(format!("and i1 {l_ok}, {r_ok}"));
                    self.guard(&ok, TrapKind::Overflow);
                } else {
                    let op32 = if operator == Divide { "udiv" } else { "urem" };
                    let lhs32 = self.value(format!("trunc i64 {lhs} to i32"));
                    let rhs32 = self.value(format!("trunc i64 {rhs} to i32"));
                    let res32 = self.value(format!("{op32} i32 {lhs32}, {rhs32}"));
                    return self.value(format!("zext i32 {res32} to i64"));
                }
            }
        }
        if matches!(operator, ShiftLeft | ShiftRight | ShiftRightUnsigned) {
            let Type::Integer(bits, _) = left.ty else {
                unreachable!()
            };
            if let Type::Integer(rhs_bits, _) = right.ty {
                if rhs_bits > bits {
                    rhs = self.value(format!("trunc i{rhs_bits} {rhs} to {ty}"));
                } else if rhs_bits < bits {
                    rhs = self.value(format!("zext i{rhs_bits} {rhs} to {ty}"));
                }
            }
            rhs = self.value(format!("and {ty} {rhs}, {}", bits - 1));
        }
        let unsigned = matches!(
            left.ty,
            Type::Integer(_, false) | Type::Char | Type::Utf8Char
        );
        let instruction = if left.ty.is_float() {
            match operator {
                Add => "fadd",
                Subtract => "fsub",
                Multiply => "fmul",
                Divide => "fdiv",
                Equal => "fcmp oeq",
                NotEqual => "fcmp une",
                Less => "fcmp olt",
                LessEqual => "fcmp ole",
                Greater => "fcmp ogt",
                GreaterEqual => "fcmp oge",
                _ => unreachable!("float operator checked"),
            }
        } else {
            match operator {
                Add => "add",
                Subtract => "sub",
                Multiply => "mul",
                Divide => {
                    if unsigned {
                        "udiv"
                    } else {
                        "sdiv"
                    }
                }
                Remainder => {
                    if unsigned {
                        "urem"
                    } else {
                        "srem"
                    }
                }
                Equal => "icmp eq",
                NotEqual => "icmp ne",
                Less => {
                    if unsigned {
                        "icmp ult"
                    } else {
                        "icmp slt"
                    }
                }
                LessEqual => {
                    if unsigned {
                        "icmp ule"
                    } else {
                        "icmp sle"
                    }
                }
                Greater => {
                    if unsigned {
                        "icmp ugt"
                    } else {
                        "icmp sgt"
                    }
                }
                GreaterEqual => {
                    if unsigned {
                        "icmp uge"
                    } else {
                        "icmp sge"
                    }
                }
                BitAnd => "and",
                BitOr => "or",
                BitXor => "xor",
                ShiftLeft => "shl",
                ShiftRight => {
                    if unsigned {
                        "lshr"
                    } else {
                        "ashr"
                    }
                }
                ShiftRightUnsigned => "lshr",
                _ => unreachable!("operator checked or handled separately"),
            }
        };
        if matches!(operator, Add | Subtract | Multiply) && left.ty.is_integer() {
            let proven = self.ranges_proven(operator, left, right);
            let (operation, symbol) = match operator {
                Add => (overflow::Operation::Add, "+"),
                Subtract => (overflow::Operation::Subtract, "-"),
                _ => (overflow::Operation::Multiply, "*"),
            };
            let span = self.current_span;
            let anchor = self.overflow_anchor(span, left.span.end, right.span.start, symbol);
            if !proven {
                self.overflow_check(operation, &left.ty, span, anchor, &lhs, &rhs);
            }
        }
        let words = if matches!(operator, Add | Subtract | Multiply) && !left.ty.is_float() {
            self.arithmetic_flags(operator, left, right, &lhs, &rhs)
        } else {
            ""
        };
        self.value(format!(
            "{instruction} {words}{} {lhs}, {rhs}",
            self.ty(&left.ty)
        ))
    }

    pub(in crate::llvm) fn peel_ref_operand(mut expr: &TypedExpr) -> &TypedExpr {
        while let TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner) = &expr.kind
        {
            expr = inner;
        }
        expr
    }

    fn is_std_string_len_of(&self, expr: &TypedExpr, target_id: usize) -> bool {
        let (callee, arg) = match &expr.kind {
            TypedExprKind::Call(c, args) if args.len() == 1 => (c.as_ref(), &args[0]),
            TypedExprKind::Binary(BinaryOp::Pipe, a, c) => (c.as_ref(), a.as_ref()),
            _ => return false,
        };
        let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
            return false;
        };
        let Some(func) = self.module.functions.get(id) else {
            return false;
        };
        if func.origin.module != ModuleOrigin::Std
            || func.module != "String"
            || !(func.name == "len" || func.name.starts_with("len.$mono."))
        {
            return false;
        }
        matches!(
            &arg.kind,
            TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner)
                if matches!(inner.kind, TypedExprKind::Local(lid) if lid == target_id)
        )
    }

    fn count_virtual_concat_uses(&self, target_id: usize, exprs: &[&TypedExpr]) -> Option<usize> {
        let mut count = 0usize;
        let mut cmp_count = 0usize;
        let mut stack: Vec<&TypedExpr> = exprs.iter().copied().rev().collect();
        while let Some(expr) = stack.pop() {
            if let TypedExprKind::Local(id) = expr.kind {
                if id == target_id {
                    return None;
                }
                continue;
            }
            if self.is_std_string_len_of(expr, target_id) {
                count += 1;
                continue;
            }
            match &expr.kind {
                TypedExprKind::StringLength(inner)
                    if matches!(
                        Self::peel_ref_operand(inner).kind,
                        TypedExprKind::Local(id) if id == target_id
                    ) =>
                {
                    count += 1;
                }
                TypedExprKind::Binary(
                    BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual,
                    left,
                    right,
                ) if left.ty == Type::String => {
                    if matches!(
                        Self::peel_ref_operand(left).kind,
                        TypedExprKind::Local(id) if id == target_id
                    ) {
                        count += 1;
                        cmp_count += 1;
                    } else {
                        stack.push(left);
                    }
                    if matches!(
                        Self::peel_ref_operand(right).kind,
                        TypedExprKind::Local(id) if id == target_id
                    ) {
                        count += 1;
                        cmp_count += 1;
                    } else {
                        stack.push(right);
                    }
                }
                _ => {
                    for child in expr.children().into_iter().rev() {
                        stack.push(child);
                    }
                }
            }
        }
        (cmp_count > 0).then_some(count)
    }

    fn extract_string_add<'e>(
        &self,
        mut expr: &'e TypedExpr,
    ) -> Option<(&'e TypedExpr, &'e TypedExpr)> {
        if expr.ty != Type::String {
            return None;
        }
        while let Some(inner) = frame::owned_string_identity(expr, self.module) {
            expr = inner;
        }
        let TypedExprKind::Binary(BinaryOp::Add, lhs, rhs) = &expr.kind else {
            return None;
        };
        if frame::literal_concat(lhs, self.module).is_some()
            && frame::literal_concat(rhs, self.module).is_some()
        {
            return None;
        }
        Some((lhs, rhs))
    }

    fn peel_clone_string_local<'e>(
        &self,
        mut expr: &'e TypedExpr,
    ) -> Option<(usize, &'e TypedExpr)> {
        while let Some(inner) = frame::owned_string_identity(expr, self.module) {
            expr = inner;
        }
        let TypedExprKind::Call(callee, args) = &expr.kind else {
            return None;
        };
        let [arg] = args.as_slice() else {
            return None;
        };
        let unwrapped = if let TypedExprKind::Function(FunctionRef::User(id)) = &callee.kind
            && self.module.functions[*id].module == "$builtin"
            && let TypedExprKind::Call(inner, _) = &self.module.functions[*id].body.kind
        {
            inner.as_ref()
        } else {
            callee.as_ref()
        };
        let TypedExprKind::Function(FunctionRef::Builtin(inst)) = &unwrapped.kind else {
            return None;
        };
        if inst.builtin != Builtin::CloneString {
            return None;
        }
        let inner = match &arg.kind {
            TypedExprKind::Borrow(t, false) | TypedExprKind::BorrowOperand(t) => t.as_ref(),
            _ => return None,
        };
        let TypedExprKind::Local(x_id) = inner.kind else {
            return None;
        };
        (!self.mutated_locals.contains(&x_id)).then_some((x_id, inner))
    }

    fn local_survives_across_virtual_block(
        &self,
        x_id: usize,
        other_side_of_same_add: &TypedExpr,
        later_bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
        virtual_set: &BTreeSet<usize>,
    ) -> bool {
        let types = self.module.types();
        if self.mutated_locals.contains(&x_id)
            || other_side_of_same_add.consuming_use(x_id, &types).is_some()
        {
            return false;
        }
        for (other_local, other_init) in later_bindings {
            if virtual_set.contains(&other_local.id)
                && let Some((oa, ob)) = self.extract_string_add(other_init)
            {
                let oa_moves_x = matches!(oa.kind, TypedExprKind::Local(id) if id == x_id);
                let ob_moves_x = matches!(ob.kind, TypedExprKind::Local(id) if id == x_id);
                let oa_bad = !oa_moves_x && oa.consuming_use(x_id, &types).is_some();
                let ob_bad = !ob_moves_x && ob.consuming_use(x_id, &types).is_some();
                if oa_bad || ob_bad || (oa_moves_x && ob_moves_x) {
                    return false;
                }
                continue;
            }
            if other_init.consuming_use(x_id, &types).is_some() {
                return false;
            }
        }
        if let Some(res) = block_result
            && res.consuming_use(x_id, &types).is_some()
        {
            return false;
        }
        true
    }

    fn plan_virtual_concats(
        &self,
        bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
    ) -> BTreeMap<usize, (Option<usize>, Option<usize>)> {
        let mut plan = BTreeMap::new();
        if self.debug_scope.is_some() || self.overflow_counted || bindings.is_empty() {
            return plan;
        }
        let mut virtual_set = BTreeSet::new();
        for idx in (0..bindings.len()).rev() {
            let (local, init) = &bindings[idx];
            if local.mutable
                || self.mutated_locals.contains(&local.id)
                || self.extract_string_add(init).is_none()
            {
                continue;
            }
            let mut tail_exprs: Vec<&TypedExpr> =
                bindings[idx + 1..].iter().map(|(_, e)| e).collect();
            if let Some(res) = block_result {
                tail_exprs.push(res);
            }
            if self
                .count_virtual_concat_uses(local.id, &tail_exprs)
                .is_some()
            {
                virtual_set.insert(local.id);
            }
        }
        if virtual_set.is_empty() {
            return plan;
        }
        loop {
            plan.clear();
            let mut rejected = Vec::new();
            for (idx, (local, init)) in bindings.iter().enumerate() {
                if !virtual_set.contains(&local.id) {
                    continue;
                }
                let Some((lhs, rhs)) = self.extract_string_add(init) else {
                    rejected.push(local.id);
                    continue;
                };
                let peel_l = self
                    .peel_clone_string_local(lhs)
                    .filter(|&(_, inner)| {
                        self.text_owner(inner).is_some_and(|owner| {
                            self.local_survives_across_virtual_block(
                                owner,
                                rhs,
                                &bindings[idx + 1..],
                                block_result,
                                &virtual_set,
                            )
                        })
                    })
                    .map(|(x_id, _)| x_id);
                let peel_r = self
                    .peel_clone_string_local(rhs)
                    .filter(|&(_, inner)| {
                        self.text_owner(inner).is_some_and(|owner| {
                            self.local_survives_across_virtual_block(
                                owner,
                                lhs,
                                &bindings[idx + 1..],
                                block_result,
                                &virtual_set,
                            )
                        })
                    })
                    .map(|(x_id, _)| x_id);
                if let TypedExprKind::ReferenceOperand(inner) = &lhs.kind {
                    let ok = self.text_owner(inner).is_some_and(|owner| {
                        self.local_survives_across_virtual_block(
                            owner,
                            rhs,
                            &bindings[idx + 1..],
                            block_result,
                            &virtual_set,
                        )
                    });
                    if !ok {
                        rejected.push(local.id);
                        continue;
                    }
                }
                if let TypedExprKind::ReferenceOperand(inner) = &rhs.kind {
                    let ok = self.text_owner(inner).is_some_and(|owner| {
                        self.local_survives_across_virtual_block(
                            owner,
                            lhs,
                            &bindings[idx + 1..],
                            block_result,
                            &virtual_set,
                        )
                    });
                    if !ok {
                        rejected.push(local.id);
                        continue;
                    }
                }
                plan.insert(local.id, (peel_l, peel_r));
            }
            if rejected.is_empty() {
                break;
            }
            for id in rejected {
                virtual_set.remove(&id);
            }
            if virtual_set.is_empty() {
                plan.clear();
                break;
            }
        }
        plan
    }

    fn store_scope_owned_segment(
        &mut self,
        expr: &TypedExpr,
        peeled_local: Option<usize>,
    ) -> (String, String) {
        let slot = self.slot(&Type::String);
        if let Some(x_id) = peeled_local {
            let local_expr = TypedExpr {
                kind: TypedExprKind::Local(x_id),
                ty: Type::String,
                span: expr.span,
            };
            let val = self.expression_mode(&local_expr, false);
            self.instruction(format!("store %tz.string {val}, ptr {slot}"));
            let len = self.string_length(&Type::String, &val);
            return (slot, len);
        }
        if matches!(expr.kind, TypedExprKind::ReferenceOperand(_)) {
            let (val, frames) = self.read_operand(expr);
            self.instruction(format!("store %tz.string {val}, ptr {slot}"));
            let len = self.string_length(&Type::String, &val);
            self.release_operand(expr, &val, &frames);
            return (slot, len);
        }
        let (val, frames) = self.take_operand(expr);
        self.forget_temporary(&val);
        self.instruction(format!("store %tz.string {val}, ptr {slot}"));
        let len = self.string_length(&Type::String, &val);
        let unowned = self.is_unowned_ssa(&Type::String, &val);
        if !frames.is_empty() {
            self.frame_slots.insert(slot.clone(), frames);
        }
        if unowned && self.try_targets.is_empty() {
            self.unowned_slots.insert(slot.clone());
        }
        if !unowned || self.frame_slots.contains_key(&slot) {
            self.scopes
                .last_mut()
                .unwrap()
                .push(Owned::temporary(&slot, &Type::String));
        }
        (slot, len)
    }

    fn emit_concat2_length_and_guards(&mut self, len0: &str, len1: &str) -> String {
        let total = self.value(format!("add i64 {len0}, {len1}"));
        let ovf = self.value(format!("icmp ult i64 {total}, {len0}"));
        let valid = self.value(format!("xor i1 {ovf}, 1"));
        self.guard(&valid, TrapKind::StringConcatOverflow);
        let fits = self.value(format!("icmp ule i64 {total}, 9007199254740991"));
        self.guard(&fits, TrapKind::AllocationSize);
        if self.globals.wasm_limited_heap {
            self.instruction(format!("call void @tz.string.latin1_fits(i64 {total})"));
        }
        total
    }

    fn emit_virtual_concat_binding(
        &mut self,
        expression: &TypedExpr,
        peel_lhs: Option<usize>,
        peel_rhs: Option<usize>,
    ) -> VirtualConcat2 {
        let previous = std::mem::replace(&mut self.current_span, expression.span);
        let (lhs, rhs) = self.extract_string_add(expression).unwrap();
        let (s0_slot, len0) = self.store_scope_owned_segment(lhs, peel_lhs);
        let (s1_slot, len1) = self.store_scope_owned_segment(rhs, peel_rhs);
        let total_len = self.emit_concat2_length_and_guards(&len0, &len1);
        self.current_span = previous;
        VirtualConcat2 {
            s0_slot,
            s1_slot,
            total_len,
        }
    }

    fn inline_add_safe_before(
        &self,
        lhs: &TypedExpr,
        rhs: &TypedExpr,
        after: Option<(&TypedExpr, bool)>,
    ) -> bool {
        let types = self.module.types();
        for seg in [lhs, rhs] {
            if let TypedExprKind::ReferenceOperand(inner) = &seg.kind {
                let TypedExprKind::Local(x_id) = Self::peel_ref_operand(inner).kind else {
                    return false;
                };
                if self.mutated_locals.contains(&x_id) {
                    return false;
                }
                let other_seg = if std::ptr::eq(seg, lhs) { rhs } else { lhs };
                if other_seg.consuming_use(x_id, &types).is_some() {
                    return false;
                }
                if let Some((after_expr, after_is_inline_add)) = after {
                    if after_is_inline_add
                        && let Some((ra, rb)) = self.extract_string_add(after_expr)
                    {
                        let ra_moves = matches!(ra.kind, TypedExprKind::Local(id) if id == x_id);
                        let rb_moves = matches!(rb.kind, TypedExprKind::Local(id) if id == x_id);
                        if (!ra_moves && ra.consuming_use(x_id, &types).is_some())
                            || (!rb_moves && rb.consuming_use(x_id, &types).is_some())
                            || (ra_moves && rb_moves)
                        {
                            return false;
                        }
                    } else if !matches!(Self::peel_ref_operand(after_expr).kind, TypedExprKind::Local(id) if id == x_id)
                        && after_expr.consuming_use(x_id, &types).is_some()
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn try_emit_concat_comparison(
        &mut self,
        operator: BinaryOp,
        left: &TypedExpr,
        right: &TypedExpr,
    ) -> Option<String> {
        if self.debug_scope.is_some() || self.overflow_counted {
            return None;
        }
        let left_vc = match Self::peel_ref_operand(left).kind {
            TypedExprKind::Local(id) => self.virtual_concats.get(&id).cloned(),
            _ => None,
        };
        let right_vc = match Self::peel_ref_operand(right).kind {
            TypedExprKind::Local(id) => self.virtual_concats.get(&id).cloned(),
            _ => None,
        };
        let right_add = if right_vc.is_none() {
            self.extract_string_add(right)
                .filter(|&(ra, rb)| self.inline_add_safe_before(ra, rb, None))
        } else {
            None
        };
        let left_add = if left_vc.is_none() {
            self.extract_string_add(left).filter(|&(la, lb)| {
                self.inline_add_safe_before(la, lb, Some((right, right_add.is_some())))
            })
        } else {
            None
        };
        if left_vc.is_none() && right_vc.is_none() && left_add.is_none() && right_add.is_none() {
            return None;
        }

        let mut borrowed_1seg: Vec<(&TypedExpr, String, Vec<Frame>)> = Vec::new();
        let mut empty_slot: Option<String> = None;
        let get_empty_slot = |this: &mut Self, slot_opt: &mut Option<String>| -> String {
            if let Some(s) = slot_opt {
                return s.clone();
            }
            let s = this.slot(&Type::String);
            this.instruction(format!("store %tz.string zeroinitializer, ptr {s}"));
            *slot_opt = Some(s.clone());
            s
        };

        let eval_inline_seg = |this: &mut Self,
                               seg: &TypedExpr,
                               owned_out: &mut Vec<(String, Vec<Frame>)>,
                               borrowed_out: &mut Vec<(TypedExpr, String, Vec<Frame>)>|
         -> (String, String) {
            let slot = this.slot(&Type::String);
            if matches!(seg.kind, TypedExprKind::ReferenceOperand(_)) {
                let (val, frames) = this.read_operand(seg);
                this.instruction(format!("store %tz.string {val}, ptr {slot}"));
                let len = this.string_length(&Type::String, &val);
                borrowed_out.push((seg.clone(), val, frames));
                (slot, len)
            } else {
                let (val, frames) = this.take_operand(seg);
                this.instruction(format!("store %tz.string {val}, ptr {slot}"));
                let len = this.string_length(&Type::String, &val);
                owned_out.push((val, frames));
                (slot, len)
            }
        };

        let mut owned_cleanups: Vec<(String, Vec<Frame>)> = Vec::new();
        let mut borrowed_cleanups: Vec<(TypedExpr, String, Vec<Frame>)> = Vec::new();

        let (l0, l1) = if let Some(vc) = left_vc {
            (vc.s0_slot, vc.s1_slot)
        } else if let Some((la, lb)) = left_add {
            let prev = std::mem::replace(&mut self.current_span, left.span);
            let (s0, n0) = eval_inline_seg(self, la, &mut owned_cleanups, &mut borrowed_cleanups);
            let (s1, n1) = eval_inline_seg(self, lb, &mut owned_cleanups, &mut borrowed_cleanups);
            self.emit_concat2_length_and_guards(&n0, &n1);
            self.current_span = prev;
            (s0, s1)
        } else {
            let (val, frames) = self.read_operand(left);
            let s0 = self.slot(&Type::String);
            self.instruction(format!("store %tz.string {val}, ptr {s0}"));
            borrowed_1seg.push((left, val, frames));
            let s1 = get_empty_slot(self, &mut empty_slot);
            (s0, s1)
        };

        let (r0, r1) = if let Some(vc) = right_vc {
            (vc.s0_slot, vc.s1_slot)
        } else if let Some((ra, rb)) = right_add {
            let prev = std::mem::replace(&mut self.current_span, right.span);
            let (s0, n0) = eval_inline_seg(self, ra, &mut owned_cleanups, &mut borrowed_cleanups);
            let (s1, n1) = eval_inline_seg(self, rb, &mut owned_cleanups, &mut borrowed_cleanups);
            self.emit_concat2_length_and_guards(&n0, &n1);
            self.current_span = prev;
            (s0, s1)
        } else {
            let (val, frames) = self.read_operand(right);
            let s0 = self.slot(&Type::String);
            self.instruction(format!("store %tz.string {val}, ptr {s0}"));
            borrowed_1seg.push((right, val, frames));
            let s1 = get_empty_slot(self, &mut empty_slot);
            (s0, s1)
        };

        let raw_result = match operator {
            BinaryOp::Equal | BinaryOp::NotEqual => self.value(format!(
                "call i1 @tz.string.equal_concat2(ptr {l0}, ptr {l1}, ptr {r0}, ptr {r1})"
            )),
            BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual => {
                let order = self.value(format!(
                    "call i32 @tz.string.compare_concat2(ptr {l0}, ptr {l1}, ptr {r0}, ptr {r1})"
                ));
                let pred = match operator {
                    BinaryOp::Less => "slt",
                    BinaryOp::LessEqual => "sle",
                    BinaryOp::Greater => "sgt",
                    BinaryOp::GreaterEqual => "sge",
                    _ => unreachable!(),
                };
                self.value(format!("icmp {pred} i32 {order}, 0"))
            }
            _ => unreachable!(),
        };

        for (expr, val, frames) in borrowed_1seg.into_iter().rev() {
            self.release_operand(expr, &val, &frames);
        }
        for (expr, val, frames) in borrowed_cleanups.into_iter().rev() {
            self.release_operand(&expr, &val, &frames);
        }
        for (val, frames) in owned_cleanups.into_iter().rev() {
            self.drop_framed(&Type::String, &val, &frames);
        }

        Some(if operator == BinaryOp::NotEqual {
            self.value(format!("xor i1 {raw_result}, 1"))
        } else {
            raw_result
        })
    }

    fn extract_std_string_split<'e>(
        &self,
        expr: &'e TypedExpr,
    ) -> Option<(usize, bool, &'e TypedExpr, &'e TypedExpr)> {
        if expr.ty != Type::Array(Box::new(Type::String)) {
            return None;
        }
        match &expr.kind {
            TypedExprKind::Call(callee, args) => {
                let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
                    return None;
                };
                let func = self.module.functions.get(id)?;
                if func.origin.module != ModuleOrigin::Std
                    || func.module != "String"
                    || func.name != "split"
                    || func.parameters.len() != 2
                {
                    return None;
                }
                let [sep, text] = args.as_slice() else {
                    return None;
                };
                Some((id, false, sep, text))
            }
            TypedExprKind::Binary(BinaryOp::Pipe, text, callee) => {
                let TypedExprKind::Call(inner, partial) = &callee.kind else {
                    return None;
                };
                let TypedExprKind::Function(FunctionRef::User(id)) = inner.kind else {
                    return None;
                };
                let func = self.module.functions.get(id)?;
                if func.origin.module != ModuleOrigin::Std
                    || func.module != "String"
                    || func.name != "split"
                    || func.parameters.len() != 2
                {
                    return None;
                }
                let [sep] = partial.as_slice() else {
                    return None;
                };
                Some((id, true, sep, text))
            }
            _ => None,
        }
    }

    /// PS11 (FP-K04): emits a tight 8-byte Mycroft SWAR loop (with scalar tail) searching for
    /// `sep_byte` in `text_data[start .. text_len]`. Pure `i64` GPR arithmetic avoids AArch64
    /// NEON-to-GPR movemask latency and keeps the inline `String.__find_from` fast path compact.
    #[allow(clippy::too_many_arguments)]
    fn emit_scan_byte_swar8(
        &mut self,
        text_data: &str,
        start: &str,
        text_len: &str,
        sep_byte: &str,
        found: &str,
        hits: &mut Vec<(String, String)>,
        missing: &str,
    ) {
        self.intrinsics
            .insert("declare i64 @llvm.cttz.i64(i64, i1 immarg)".into());
        let sep64 = self.value(format!("zext i8 {sep_byte} to i64"));
        let splat64 = self.value(format!("mul i64 {sep64}, 72340172838076673"));
        let entry_blk = self.block.clone();

        let w_head = self.label();
        let w_body = self.label();
        let w_hit = self.label();
        let w_step = self.label();
        let sc_head = self.label();
        let sc_body = self.label();
        let sc_step = self.label();
        let w_cur = self.fresh();
        let w_next = self.fresh();
        self.jump(&w_head);

        self.begin(&w_head);
        self.instruction(format!(
            "{w_cur} = phi i64 [ {start}, %{entry_blk} ], [ {w_next}, %{w_step} ]"
        ));
        self.instruction(format!("{w_next} = add i64 {w_cur}, 8"));
        let has8 = self.value(format!("icmp ule i64 {w_next}, {text_len}"));
        self.branch(&has8, &w_body, &sc_head);

        self.begin(&w_body);
        let p0 = self.value(format!(
            "getelementptr inbounds i8, ptr {text_data}, i64 {w_cur}"
        ));
        let word = self.value(format!("load i64, ptr {p0}, align 1"));
        let diff = self.value(format!("xor i64 {word}, {splat64}"));
        let sub = self.value(format!("sub i64 {diff}, 72340172838076673"));
        let not = self.value(format!("xor i64 {diff}, -1"));
        let and = self.value(format!("and i64 {sub}, {not}"));
        let mask = self.value(format!("and i64 {and}, -9187201950435737472"));
        let any = self.value(format!("icmp ne i64 {mask}, 0"));
        self.branch(&any, &w_hit, &w_step);

        self.begin(&w_hit);
        let tz = self.value(format!("call i64 @llvm.cttz.i64(i64 {mask}, i1 true)"));
        let byte_off = self.value(format!("lshr i64 {tz}, 3"));
        let found_pos = self.value(format!("add i64 {w_cur}, {byte_off}"));
        hits.push((found_pos, self.block.clone()));
        self.jump(found);

        self.begin(&w_step);
        self.jump(&w_head);

        let sc_cur = self.fresh();
        let sc_next = self.fresh();
        self.begin(&sc_head);
        self.instruction(format!(
            "{sc_cur} = phi i64 [ {w_cur}, %{w_head} ], [ {sc_next}, %{sc_step} ]"
        ));
        let smore = self.value(format!("icmp ult i64 {sc_cur}, {text_len}"));
        self.branch(&smore, &sc_body, missing);

        self.begin(&sc_body);
        let sp = self.value(format!(
            "getelementptr inbounds i8, ptr {text_data}, i64 {sc_cur}"
        ));
        let sb = self.value(format!("load i8, ptr {sp}"));
        let seq = self.value(format!("icmp eq i8 {sb}, {sep_byte}"));
        hits.push((sc_cur.clone(), self.block.clone()));
        self.branch(&seq, found, &sc_step);

        self.begin(&sc_step);
        self.instruction(format!("{sc_next} = add i64 {sc_cur}, 1"));
        self.jump(&sc_head);
    }

    /// PS11 (FP-K04): inline 1-byte Latin-1 8-byte SWAR fast path for `String.__find_from` so
    /// tight scan loops (`Iter.split_ranges`, `Iter.lines_ranges`, `String.find`, `String.contains`)
    /// do not pay per-token call overhead or 64-byte quad startup for short tokens; multi-char,
    /// empty, out-of-range, or UTF-16 cases fall through to the existing full builtin.
    fn try_emit_fast_string_find_from(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<String> {
        if arguments.len() != 3
            || self.debug_scope.is_some()
            || self.overflow_counted
            || self.counted
            || self.globals.strings != strings::StringForm::Compact
            || crate::kg::sites::called_builtin(self.module, callee)
                != Some(Builtin::StringFindFrom)
        {
            return None;
        }
        let slow_call = match &callee.kind {
            TypedExprKind::Function(FunctionRef::User(id)) => {
                if *id == self.function_id {
                    return None;
                }
                let name = self.globals.function_name(*id).to_owned();
                (true, format!("@tz.fn.{name}"), Some(*id))
            }
            TypedExprKind::Function(FunctionRef::Builtin(instance)) => {
                if self.function.name.starts_with("$builtin.") {
                    return None;
                }
                self.builtins
                    .entry(BuiltinInstance {
                        builtin: instance.builtin,
                        types: instance.types.iter().map(codegen_identity).collect(),
                    })
                    .or_insert_with(|| codegen_identity(&callee.ty));
                (false, builtin_symbol(instance, self.module), None)
            }
            _ => return None,
        };

        let result_ty = callee.ty.after_arguments(3);
        let result_llvm = self.ty(&result_ty);

        let needs_scope = arguments[1..]
            .iter()
            .any(|arg| matches!(arg.kind, TypedExprKind::BorrowOperand(_)));
        if needs_scope {
            self.scopes.push(Vec::new());
        }
        let start = self.expression(&arguments[0]);
        let needle_ptr = if matches!(arguments[1].kind, TypedExprKind::BorrowOperand(_)) {
            self.materialize_split_ref_to_scope_slot(&arguments[1])
        } else {
            self.expression(&arguments[1])
        };
        let text_ptr = if matches!(arguments[2].kind, TypedExprKind::BorrowOperand(_)) {
            self.materialize_split_ref_to_scope_slot(&arguments[2])
        } else {
            self.expression(&arguments[2])
        };

        let needle_val = self.value(format!("load %tz.string, ptr {needle_ptr}"));
        let needle_word = self.value(format!("extractvalue %tz.string {needle_val}, 1"));
        let needle_len = self.string_count(&Type::String, &needle_word);
        let needle_lat = self.string_is_latin1(&needle_word);

        let text_val = self.value(format!("load %tz.string, ptr {text_ptr}"));
        let text_word = self.value(format!("extractvalue %tz.string {text_val}, 1"));
        let text_len = self.string_count(&Type::String, &text_word);
        let text_lat = self.string_is_latin1(&text_word);

        let needle_one = self.value(format!("icmp eq i64 {needle_len}, 1"));
        let both_lat = self.value(format!("and i1 {needle_lat}, {text_lat}"));
        let start_ok = self.value(format!("icmp ule i64 {start}, {text_len}"));
        let c1 = self.value(format!("and i1 {needle_one}, {both_lat}"));
        let fast_ok = self.value(format!("and i1 {c1}, {start_ok}"));

        let fast_entry = self.label();
        let slow_entry = self.label();
        let found = self.label();
        let missing = self.label();
        let done = self.label();
        self.branch(&fast_ok, &fast_entry, &slow_entry);

        self.begin(&fast_entry);
        let needle_data = self.string_data_from_ptr(&needle_ptr, &needle_val, &needle_word);
        let sep_byte = self.value(format!("load i8, ptr {needle_data}"));
        let text_data = self.string_data_from_ptr(&text_ptr, &text_val, &text_word);
        let mut hits = Vec::new();
        self.emit_scan_byte_swar8(
            &text_data, &start, &text_len, &sep_byte, &found, &mut hits, &missing,
        );

        self.begin(&found);
        let phi_incoming = hits
            .iter()
            .map(|(v, b)| format!("[ {v}, %{b} ]"))
            .collect::<Vec<_>>()
            .join(", ");
        let hit_pos = self.value(format!("phi i64 {phi_incoming}"));
        let some_val = self.integer_some(&result_ty, &Type::I64, &hit_pos);
        let found_blk = self.block.clone();
        self.jump(&done);

        self.begin(&missing);
        let none_val = self.construct_value(
            &result_ty,
            super::bytes_search::maybe_case(self.module, &result_ty, "None"),
            None,
        );
        let missing_blk = self.block.clone();
        self.jump(&done);

        self.begin(&slow_entry);
        let (is_fastcc, symbol, maybe_fn_id) = slow_call;
        if let Some(fid) = maybe_fn_id {
            self.cover_call(fid);
        }
        let cc = if is_fastcc { "fastcc " } else { "" };
        let slow_val = self.value(format!(
            "call {cc}{result_llvm} {symbol}(i64 {start}, ptr {needle_ptr}, ptr {text_ptr})"
        ));
        let slow_blk = self.block.clone();
        self.jump(&done);

        self.begin(&done);
        let result = self.value(format!(
            "phi {result_llvm} [ {some_val}, %{found_blk} ], [ {none_val}, %{missing_blk} ], [ {slow_val}, %{slow_blk} ]"
        ));
        if needs_scope {
            let scope = self.scopes.pop().unwrap();
            self.drop_scope(&scope);
        }
        Some(result)
    }

    /// PS11 (FP-K01): when `expr` is a stable borrowed or immutable compact `string` memory place,
    /// returns `(slot_ptr, loaded_value)` so callers can obtain the data pointer via
    /// `string_data_from_ptr` without emitting a per-iteration SSO `alloca`/`store` spill.
    pub(in crate::llvm) fn stable_string_place_load(
        &mut self,
        expr: &TypedExpr,
    ) -> Option<(String, String)> {
        let eligible = expr.ty == Type::String
            && self.marks_length(&expr.ty)
            && self.uses_sso()
            && self.is_place(expr)
            && self.ssa_place_value(expr).is_none()
            && match &expr.kind {
                TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner) => {
                    matches!(&inner.ty, Type::Reference(_, false))
                }
                TypedExprKind::Local(id) => {
                    !self.mutated_locals.contains(id) && !self.ssa_locals.contains_key(id)
                }
                _ => false,
            };
        if !eligible {
            return None;
        }
        let slot = self.place(expr);
        let loaded = if let Some(align) = self.place_packed_align(expr) {
            self.value(format!("load %tz.string, ptr {slot}, align {align}"))
        } else {
            self.value(format!("load %tz.string, ptr {slot}"))
        };
        Some((slot, loaded))
    }

    pub(in crate::llvm) fn expr_node_budget_ok(root: &TypedExpr, limit: usize) -> bool {
        let mut count = 0usize;
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            count += 1;
            if count > limit {
                return false;
            }
            stack.extend(e.children());
        }
        true
    }

    pub(in crate::llvm) fn count_local_mentions(target_id: usize, exprs: &[&TypedExpr]) -> usize {
        let mut count = 0usize;
        let mut stack: Vec<&TypedExpr> = exprs.to_vec();
        while let Some(e) = stack.pop() {
            if matches!(e.kind, TypedExprKind::Local(id) if id == target_id) {
                count += 1;
            }
            stack.extend(e.children());
        }
        count
    }

    fn is_borrowed_split_item(mut expr: &TypedExpr, item_id: usize) -> bool {
        let mut saw_borrow = false;
        while let TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner) = &expr.kind
        {
            saw_borrow = true;
            expr = inner;
        }
        saw_borrow && matches!(expr.kind, TypedExprKind::Local(id) if id == item_id)
    }

    fn split_item_stays_borrowed(&self, item_id: usize, body: &TypedExpr) -> bool {
        if self.mutated_locals.contains(&item_id) {
            return false;
        }
        let types = self.module.types();
        let mut_arg_carries_loans = |arg: &TypedExpr| matches!(&arg.ty, Type::Reference(inner, true) if inner.carries_loans(&types));
        let mut stack = vec![body];
        while let Some(expr) = stack.pop() {
            if let TypedExprKind::Local(id) = expr.kind {
                if id == item_id {
                    return false;
                }
                continue;
            }
            match &expr.kind {
                TypedExprKind::StringLength(inner)
                    if matches!(inner.kind, TypedExprKind::Local(id) if id == item_id)
                        || Self::is_borrowed_split_item(inner, item_id) => {}
                TypedExprKind::Binary(
                    BinaryOp::Equal
                    | BinaryOp::NotEqual
                    | BinaryOp::Less
                    | BinaryOp::LessEqual
                    | BinaryOp::Greater
                    | BinaryOp::GreaterEqual,
                    l,
                    r,
                ) if l.ty == Type::String => {
                    if !matches!(
                        Self::peel_ref_operand(l).kind,
                        TypedExprKind::Local(id) if id == item_id
                    ) {
                        stack.push(l);
                    }
                    if !matches!(
                        Self::peel_ref_operand(r).kind,
                        TypedExprKind::Local(id) if id == item_id
                    ) {
                        stack.push(r);
                    }
                }
                TypedExprKind::Index(base, idx)
                    if matches!(base.kind, TypedExprKind::Local(id) if id == item_id)
                        || Self::is_borrowed_split_item(base, item_id) =>
                {
                    stack.push(idx);
                }
                TypedExprKind::Call(callee, args)
                    if matches!(callee.kind, TypedExprKind::Function(_))
                        && !expr.ty.carries_loans(&types)
                        && !args.iter().any(&mut_arg_carries_loans) =>
                {
                    stack.push(callee);
                    for arg in args {
                        if !Self::is_borrowed_split_item(arg, item_id) {
                            stack.push(arg);
                        }
                    }
                }
                TypedExprKind::Binary(BinaryOp::Pipe, left, right)
                    if !expr.ty.carries_loans(&types) && !mut_arg_carries_loans(left) =>
                {
                    match &right.kind {
                        TypedExprKind::Function(_) => {
                            stack.push(right);
                            if !Self::is_borrowed_split_item(left, item_id) {
                                stack.push(left);
                            }
                        }
                        TypedExprKind::Call(callee, partial)
                            if matches!(callee.kind, TypedExprKind::Function(_))
                                && !partial.iter().any(&mut_arg_carries_loans) =>
                        {
                            stack.push(callee);
                            for arg in partial {
                                if !Self::is_borrowed_split_item(arg, item_id) {
                                    stack.push(arg);
                                }
                            }
                            if !Self::is_borrowed_split_item(left, item_id) {
                                stack.push(left);
                            }
                        }
                        _ => {
                            stack.push(right);
                            stack.push(left);
                        }
                    }
                }
                _ => stack.extend(expr.children()),
            }
        }
        true
    }

    fn split_source_root_local(&self, arg: &TypedExpr) -> Option<usize> {
        let mut cur = arg;
        let mut seen = BTreeSet::new();
        loop {
            match &cur.kind {
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::Dereference(inner) => cur = inner,
                TypedExprKind::Local(id) => {
                    if let Some(init) = self.immutable_inits.get(id)
                        && matches!(init.ty, Type::Reference(_, false))
                        && seen.insert(*id)
                    {
                        cur = init;
                        continue;
                    }
                    return Some(*id);
                }
                _ => return None,
            }
        }
    }

    /// Returns the local that owns the backing storage of `operand`, or `None` when the owner is
    /// unknown (for example, a pattern-bound view into a matched value or a `ref`/`ref mut` binding
    /// without an immutable init) so deferred string optimizations do not read freed memory (GD67).
    fn text_owner(&self, operand: &TypedExpr) -> Option<usize> {
        let mut cur = operand;
        let mut seen = BTreeSet::new();
        loop {
            match &cur.kind {
                TypedExprKind::Borrow(inner, _)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::Dereference(inner) => cur = inner,
                TypedExprKind::Local(id) => {
                    if self.function.parameters.iter().any(|param| param.id == *id)
                        || self.loop_items.contains(id)
                    {
                        return Some(*id);
                    }
                    if matches!(cur.ty, Type::Reference(..)) {
                        let init = self.immutable_inits.get(id)?;
                        if seen.insert(*id) {
                            cur = init;
                            continue;
                        }
                        return None;
                    }
                    if self.borrowed_locals.contains(id) {
                        return None;
                    }
                    return Some(*id);
                }
                _ => return None,
            }
        }
    }

    fn split_inputs_stable_across(
        &self,
        sep: &TypedExpr,
        text: &TypedExpr,
        exprs: &[&TypedExpr],
        check_text_owner: bool,
    ) -> bool {
        let types = self.module.types();
        for (is_text, arg) in [(false, sep), (true, text)] {
            if matches!(Self::peel_ref_operand(arg).kind, TypedExprKind::String(_)) {
                continue;
            }
            let Some(root_id) = (if is_text && check_text_owner {
                self.text_owner(arg)
            } else {
                self.split_source_root_local(arg)
            }) else {
                return false;
            };
            if self.mutated_locals.contains(&root_id) {
                return false;
            }
            for e in exprs {
                if e.consuming_use(root_id, &types).is_some() {
                    return false;
                }
            }
        }
        true
    }

    pub(in crate::llvm) fn materialize_split_ref_to_scope_slot(
        &mut self,
        arg: &TypedExpr,
    ) -> String {
        let slot = self.slot(&Type::String);
        if let TypedExprKind::BorrowOperand(operand) = &arg.kind {
            if self.is_place(operand) {
                let val = self.expression_mode(operand, false);
                self.instruction(format!("store %tz.string {val}, ptr {slot}"));
                return slot;
            }
            let (val, frames) = self.frame_value(operand);
            self.forget_temporary(&val);
            self.instruction(format!("store %tz.string {val}, ptr {slot}"));
            let unowned = self.is_unowned_ssa(&Type::String, &val);
            if !frames.is_empty() {
                self.frame_slots.insert(slot.clone(), frames);
            }
            if unowned && self.try_targets.is_empty() {
                self.unowned_slots.insert(slot.clone());
            }
            if !unowned || self.frame_slots.contains_key(&slot) {
                self.scopes
                    .last_mut()
                    .unwrap()
                    .push(Owned::temporary(&slot, &Type::String));
            }
            return slot;
        }
        let ptr_val = self.expression(arg);
        let desc = self.value(format!("load %tz.string, ptr {ptr_val}"));
        self.instruction(format!("store %tz.string {desc}, ptr {slot}"));
        slot
    }

    /// PM31: counts occurrences of `sep_byte` in `txt_data[start_pos .. txt_len]` using
    /// `<16 x i8>` SIMD + `@llvm.ctpop.i16` (or a scalar loop on non-SIMD WASM).
    fn emit_count_byte_simd(
        &mut self,
        txt_data: &str,
        start_pos: &str,
        txt_len: &str,
        sep_byte: &str,
        splat_vec: Option<&str>,
    ) -> String {
        let pos_slot = self.spill(&Type::I64, start_pos);
        let cnt_slot = self.spill(&Type::I64, "0");
        let sc_head = self.label();
        if let Some(sp_vec) = splat_vec {
            self.intrinsics
                .insert("declare i16 @llvm.ctpop.i16(i16)".into());
            let v_head = self.label();
            let v_body = self.label();
            self.jump(&v_head);
            self.begin(&v_head);
            let vp_idx = self.value(format!("load i64, ptr {pos_slot}"));
            let vend = self.value(format!("add i64 {vp_idx}, 16"));
            let has16 = self.value(format!("icmp ule i64 {vend}, {txt_len}"));
            self.branch(&has16, &v_body, &sc_head);
            self.begin(&v_body);
            let vp = self.value(format!(
                "getelementptr inbounds i8, ptr {txt_data}, i64 {vp_idx}"
            ));
            let chunk = self.value(format!("load <16 x i8>, ptr {vp}, align 1"));
            let cmp = self.value(format!("icmp eq <16 x i8> {chunk}, {sp_vec}"));
            let mask = self.value(format!("bitcast <16 x i1> {cmp} to i16"));
            let pop16 = self.value(format!("call i16 @llvm.ctpop.i16(i16 {mask})"));
            let pop = self.value(format!("zext i16 {pop16} to i64"));
            let cur = self.value(format!("load i64, ptr {cnt_slot}"));
            let nxt = self.value(format!("add i64 {cur}, {pop}"));
            self.instruction(format!("store i64 {nxt}, ptr {cnt_slot}"));
            self.instruction(format!("store i64 {vend}, ptr {pos_slot}"));
            self.jump(&v_head);
        } else {
            self.jump(&sc_head);
        }
        let sc_body = self.label();
        let sc_done = self.label();
        self.begin(&sc_head);
        let ci = self.value(format!("load i64, ptr {pos_slot}"));
        let c_more = self.value(format!("icmp ult i64 {ci}, {txt_len}"));
        self.branch(&c_more, &sc_body, &sc_done);
        self.begin(&sc_body);
        let cp = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {ci}"
        ));
        let cb = self.value(format!("load i8, ptr {cp}"));
        let ceq = self.value(format!("icmp eq i8 {cb}, {sep_byte}"));
        let cinc = self.value(format!("zext i1 {ceq} to i64"));
        let cur = self.value(format!("load i64, ptr {cnt_slot}"));
        let nxt = self.value(format!("add i64 {cur}, {cinc}"));
        self.instruction(format!("store i64 {nxt}, ptr {cnt_slot}"));
        let ci_next = self.value(format!("add i64 {ci}, 1"));
        self.instruction(format!("store i64 {ci_next}, ptr {pos_slot}"));
        self.jump(&sc_head);
        self.begin(&sc_done);
        self.value(format!("load i64, ptr {cnt_slot}"))
    }

    fn is_array_length_of(&self, expr: &TypedExpr, target_id: usize) -> bool {
        match &expr.kind {
            TypedExprKind::Length(inner) => {
                matches!(Self::peel_ref_operand(inner).kind, TypedExprKind::Local(id) if id == target_id)
            }
            TypedExprKind::Call(callee, args) if args.len() == 1 => {
                if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
                    let func = &self.module.functions[id];
                    func.parameters.len() == 1
                        && matches!(
                            &func.body.kind,
                            TypedExprKind::Length(inner)
                                if matches!(Self::peel_ref_operand(inner).kind, TypedExprKind::Local(pid) if pid == func.parameters[0].id)
                        )
                        && matches!(Self::peel_ref_operand(&args[0]).kind, TypedExprKind::Local(lid) if lid == target_id)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Checks whether every mention of `target_id` inside `expr` is strictly a `.length` /
    /// `Array.len` read (returning `Some(count)`), or `None` if any other use occurs.
    fn count_only_length_mentions(&self, expr: &TypedExpr, target_id: usize) -> Option<usize> {
        if self.is_array_length_of(expr, target_id) {
            return Some(1);
        }
        if matches!(expr.kind, TypedExprKind::Local(id) if id == target_id) {
            return None;
        }
        let mut total = 0usize;
        for child in expr.children() {
            total += self.count_only_length_mentions(child, target_id)?;
        }
        Some(total)
    }

    fn expr_breaks_current_loop(expr: &TypedExpr) -> bool {
        match &expr.kind {
            TypedExprKind::Break => true,
            TypedExprKind::While { .. }
            | TypedExprKind::ForRange(_)
            | TypedExprKind::ForEach(_)
            | TypedExprKind::Closure(..) => false,
            _ => expr
                .children()
                .into_iter()
                .any(Self::expr_breaks_current_loop),
        }
    }

    fn is_borrowed_index_of(expr: &TypedExpr, target_id: usize) -> Option<&TypedExpr> {
        let inner = match &expr.kind {
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner) => inner.as_ref(),
            _ => return None,
        };
        if let TypedExprKind::Index(base, idx) = &inner.kind
            && matches!(Self::peel_ref_operand(base).kind, TypedExprKind::Local(id) if id == target_id)
        {
            Some(idx.as_ref())
        } else {
            None
        }
    }

    fn is_direct_index_of(expr: &TypedExpr, target_id: usize) -> Option<&TypedExpr> {
        if let TypedExprKind::Index(base, idx) = &expr.kind
            && matches!(Self::peel_ref_operand(base).kind, TypedExprKind::Local(id) if id == target_id)
        {
            Some(idx.as_ref())
        } else {
            None
        }
    }

    /// PM31: verifies that every mention of `target_id` in `expr` is a non-escaping borrowed view
    /// read (`.length`, `Array.len`, borrowed `ref fields[i]` passed to a call or pipe,
    /// `fields[i].length`, string comparison on `fields[i]`, or borrowed `ForEach`).
    fn all_uses_are_stack_split_views(&self, expr: &TypedExpr, target_id: usize) -> bool {
        if self.is_array_length_of(expr, target_id) {
            return true;
        }
        match &expr.kind {
            TypedExprKind::Local(id) if *id == target_id => false,
            TypedExprKind::StringLength(inner) => {
                if let Some(idx) =
                    Self::is_direct_index_of(Self::peel_ref_operand(inner), target_id)
                {
                    self.all_uses_are_stack_split_views(idx, target_id)
                } else {
                    self.all_uses_are_stack_split_views(inner, target_id)
                }
            }
            TypedExprKind::Call(callee, args) => {
                if !self.all_uses_are_stack_split_views(callee, target_id) {
                    return false;
                }
                for arg in args {
                    if let Some(idx) = Self::is_borrowed_index_of(arg, target_id) {
                        if !self.all_uses_are_stack_split_views(idx, target_id) {
                            return false;
                        }
                    } else if !self.all_uses_are_stack_split_views(arg, target_id) {
                        return false;
                    }
                }
                true
            }
            TypedExprKind::Binary(BinaryOp::Pipe, arg, callee) => {
                let arg_ok = if let Some(idx) = Self::is_borrowed_index_of(arg, target_id) {
                    self.all_uses_are_stack_split_views(idx, target_id)
                } else {
                    self.all_uses_are_stack_split_views(arg, target_id)
                };
                arg_ok && self.all_uses_are_stack_split_views(callee, target_id)
            }
            TypedExprKind::Binary(
                BinaryOp::Equal
                | BinaryOp::NotEqual
                | BinaryOp::Less
                | BinaryOp::LessEqual
                | BinaryOp::Greater
                | BinaryOp::GreaterEqual,
                left,
                right,
            ) => {
                let check_side = |side: &TypedExpr| {
                    if let Some(idx) =
                        Self::is_direct_index_of(Self::peel_ref_operand(side), target_id)
                    {
                        self.all_uses_are_stack_split_views(idx, target_id)
                    } else {
                        self.all_uses_are_stack_split_views(side, target_id)
                    }
                };
                check_side(left) && check_side(right)
            }
            TypedExprKind::ForEach(fe)
                if matches!(
                    Self::peel_ref_operand(&fe.source).kind,
                    TypedExprKind::Local(id) if id == target_id
                ) =>
            {
                !fe.local.mutable
                    && self.split_item_stays_borrowed(fe.local.id, &fe.body)
                    && self.all_uses_are_stack_split_views(&fe.body, target_id)
            }
            TypedExprKind::Closure(_, _) => Self::count_local_mentions(target_id, &[expr]) == 0,
            _ => expr
                .children()
                .into_iter()
                .all(|child| self.all_uses_are_stack_split_views(child, target_id)),
        }
    }

    fn try_defer_split_loop(
        &mut self,
        local: &Local,
        init: &TypedExpr,
        rest_bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
    ) -> Option<DeferredSplitLoop> {
        if self.debug_scope.is_some()
            || self.overflow_counted
            || local.mutable
            || self.mutated_locals.contains(&local.id)
        {
            return None;
        }
        // PR92: reject non-split bindings before scanning subsequent statements.
        let (split_fn_id, pipe_order, sep, text) = self.extract_std_string_split(init)?;

        let mut cur_bindings = rest_bindings;
        let mut cur_result = block_result;
        let mut before_exprs: Vec<&TypedExpr> = Vec::new();
        let mut after_exprs: Vec<&TypedExpr> = Vec::new();
        let mut need_len_before = false;
        let mut need_len_after = false;
        let mut all_between_pure = true;

        let fe = loop {
            let mut hit = None;
            for (idx, (_, expr)) in cur_bindings.iter().enumerate() {
                if let TypedExprKind::ForEach(fe) = &expr.kind
                    && matches!(
                        Self::peel_ref_operand(&fe.source).kind,
                        TypedExprKind::Local(id) if id == local.id
                    )
                {
                    hit = Some(fe.as_ref());
                    for (_, tail_expr) in &cur_bindings[idx + 1..] {
                        after_exprs.push(tail_expr);
                    }
                    if let Some(res) = cur_result {
                        after_exprs.push(res);
                    }
                    break;
                }
                let len_uses = self.count_only_length_mentions(expr, local.id)?;
                if len_uses > 0 {
                    need_len_before = true;
                }
                if !self.is_pure_read_expr(expr) {
                    all_between_pure = false;
                }
                before_exprs.push(expr);
            }
            if let Some(fe) = hit {
                break fe;
            }
            match cur_result.map(|e| &e.kind) {
                Some(TypedExprKind::ForEach(fe))
                    if matches!(
                        Self::peel_ref_operand(&fe.source).kind,
                        TypedExprKind::Local(id) if id == local.id
                    ) =>
                {
                    break fe.as_ref();
                }
                Some(TypedExprKind::Block { bindings, result }) => {
                    cur_bindings = bindings;
                    cur_result = Some(result);
                }
                _ => return None,
            }
        };

        // Any mention of `local.id` inside `fe.body` or after the loop must be `.length` only.
        let body_len_uses = self.count_only_length_mentions(&fe.body, local.id)?;
        if body_len_uses > 0 {
            need_len_before = true;
        }
        for expr in &after_exprs {
            if self.count_only_length_mentions(expr, local.id)? > 0 {
                need_len_after = true;
            }
        }

        // Check `fe.body` eligibility and GD67 stability across all intermediate statements and the loop.
        let mut stability_exprs: Vec<&TypedExpr> = before_exprs;
        stability_exprs.push(&fe.body);
        if fe.local.mutable
            || !Self::expr_node_budget_ok(&fe.body, 256)
            || !self.split_item_stays_borrowed(fe.local.id, &fe.body)
            || !self.split_inputs_stable_across(sep, text, &stability_exprs, true)
        {
            return None;
        }

        let previous = std::mem::replace(&mut self.current_span, init.span);
        let (sep_slot, txt_slot) = if pipe_order {
            let t = self.materialize_split_ref_to_scope_slot(text);
            let s = self.materialize_split_ref_to_scope_slot(sep);
            (s, t)
        } else {
            let s = self.materialize_split_ref_to_scope_slot(sep);
            let t = self.materialize_split_ref_to_scope_slot(text);
            (s, t)
        };

        let body_has_break = Self::expr_breaks_current_loop(&fe.body);
        let need_eager = need_len_before
            || (need_len_after && body_has_break)
            || (self.globals.wasm_limited_heap && !all_between_pure);

        let (len_slot, eager_slow) = if need_eager {
            let l_slot = self.spill(&Type::I64, "0");
            let is_slow_slot = self.spill(&Type::Bool, "0");
            let arr_ty = Type::Array(Box::new(Type::String));
            let arr_slot = self.slot(&arr_ty);
            self.instruction(format!("store %tz.array zeroinitializer, ptr {arr_slot}"));
            self.scopes
                .last_mut()
                .unwrap()
                .push(Owned::temporary(&arr_slot, &arr_ty));

            let sep_val = self.value(format!("load %tz.string, ptr {sep_slot}"));
            let sep_word = self.value(format!("extractvalue %tz.string {sep_val}, 1"));
            let sep_len = self.string_count(&Type::String, &sep_word);
            let sep_one = self.value(format!("icmp eq i64 {sep_len}, 1"));
            let sep_lat = self.string_is_latin1(&sep_word);
            let sep_fast = self.value(format!("and i1 {sep_one}, {sep_lat}"));

            let txt_val = self.value(format!("load %tz.string, ptr {txt_slot}"));
            let txt_word = self.value(format!("extractvalue %tz.string {txt_val}, 1"));
            let txt_len = self.string_count(&Type::String, &txt_word);
            let txt_data = self.string_data_from_ptr(&txt_slot, &txt_val, &txt_word);
            let txt_empty = self.value(format!("icmp eq i64 {txt_len}, 0"));
            let txt_lat = self.string_is_latin1(&txt_word);
            let txt_fast = self.value(format!("or i1 {txt_empty}, {txt_lat}"));
            let can_fast = self.value(format!("and i1 {sep_fast}, {txt_fast}"));

            let fast_cnt = self.label();
            let slow_cnt = self.label();
            let cnt_done = self.label();
            self.branch(&can_fast, &fast_cnt, &slow_cnt);

            self.begin(&fast_cnt);
            let sep_data = self.string_data_from_ptr(&sep_slot, &sep_val, &sep_word);
            let sep_byte = self.value(format!("load i8, ptr {sep_data}"));
            let vector = !(self.globals.wasm && !self.globals.wasm_simd128);
            let sp_vec = vector.then(|| {
                let ins = self.value(format!(
                    "insertelement <16 x i8> poison, i8 {sep_byte}, i64 0"
                ));
                self.value(format!(
                    "shufflevector <16 x i8> {ins}, <16 x i8> poison, <16 x i32> zeroinitializer"
                ))
            });
            let matches =
                self.emit_count_byte_simd(&txt_data, "0", &txt_len, &sep_byte, sp_vec.as_deref());
            let parts = self.value(format!("add i64 {matches}, 1"));
            if self.globals.wasm_limited_heap {
                let arr_bytes = self.value(format!("shl i64 {parts}, 4"));
                self.instruction(format!("call void @tz.wasm.heap_fits(i64 {arr_bytes})"));
            }
            self.instruction(format!("store i64 {parts}, ptr {l_slot}"));
            self.jump(&cnt_done);

            self.begin(&slow_cnt);
            self.instruction(format!("store i1 true, ptr {is_slow_slot}"));
            let fn_name = self.globals.function_name(split_fn_id);
            let fb = self.value(format!(
                "call fastcc %tz.array @tz.fn.{fn_name}(ptr {sep_slot}, ptr {txt_slot})"
            ));
            self.instruction(format!("store %tz.array {fb}, ptr {arr_slot}"));
            let fb_len = self.value(format!("extractvalue %tz.array {fb}, 1"));
            self.instruction(format!("store i64 {fb_len}, ptr {l_slot}"));
            self.jump(&cnt_done);

            self.begin(&cnt_done);
            (Some(l_slot), Some((is_slow_slot, arr_slot)))
        } else if need_len_after {
            (Some(self.spill(&Type::I64, "0")), None)
        } else {
            (None, None)
        };

        self.current_span = previous;
        Some(DeferredSplitLoop {
            split_fn_id,
            sep_slot,
            txt_slot,
            len_slot,
            eager_slow,
        })
    }

    /// PM31: lowers a non-escaping `let fields = String.split sep text` whose uses are solely
    /// `.length`, borrowed indexing (`ref fields[i]`), comparisons, or borrowed `ForEach` into a
    /// stack `[16 x %tz.string]` buffer of non-owned Latin-1 views (spilling to a single exact
    /// heap view array only if > 16 parts, or calling `String.split` on slow-path UTF-16/multi-char
    /// separators).
    fn try_emit_stack_split_views(
        &mut self,
        local: &Local,
        init: &TypedExpr,
        rest_bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
    ) -> bool {
        if self.debug_scope.is_some()
            || self.overflow_counted
            || self.counted
            || self.globals.strings != strings::StringForm::Compact
            || local.mutable
            || self.mutated_locals.contains(&local.id)
        {
            return false;
        }
        let Some((split_fn_id, pipe_order, sep, text)) = self.extract_std_string_split(init) else {
            return false;
        };
        let mut scope_exprs: Vec<&TypedExpr> = rest_bindings.iter().map(|(_, e)| e).collect();
        if let Some(res) = block_result {
            scope_exprs.push(res);
        }
        if Self::count_local_mentions(local.id, &scope_exprs) == 0 {
            return false;
        }
        if !scope_exprs
            .iter()
            .all(|e| self.all_uses_are_stack_split_views(e, local.id))
        {
            return false;
        }
        if !self.split_inputs_stable_across(sep, text, &scope_exprs, true) {
            return false;
        }

        let previous = std::mem::replace(&mut self.current_span, init.span);
        self.cover_call(split_fn_id);
        let (sep_slot, txt_slot) = if pipe_order {
            let t = self.materialize_split_ref_to_scope_slot(text);
            let s = self.materialize_split_ref_to_scope_slot(sep);
            (s, t)
        } else {
            let s = self.materialize_split_ref_to_scope_slot(sep);
            let t = self.materialize_split_ref_to_scope_slot(text);
            (s, t)
        };

        let stack_buf = self.fresh();
        self.allocas
            .push(format!("{stack_buf} = alloca [16 x %tz.string], align 16"));
        let arr_ty = Type::Array(Box::new(Type::String));
        let arr_slot = self.slot(&arr_ty);
        self.instruction(format!("store %tz.array zeroinitializer, ptr {arr_slot}"));

        // Cleanup slots registered AFTER `sep_slot` / `txt_slot` so they drop before the source text.
        let byte_arr_ty = Type::Array(Box::new(Type::Integer(8, false)));
        let heap_views_slot = self.slot(&byte_arr_ty);
        self.instruction(format!(
            "store %tz.array zeroinitializer, ptr {heap_views_slot}"
        ));
        self.scopes
            .last_mut()
            .unwrap()
            .push(Owned::temporary(&heap_views_slot, &byte_arr_ty));

        let fallback_slot = self.slot(&arr_ty);
        self.instruction(format!(
            "store %tz.array zeroinitializer, ptr {fallback_slot}"
        ));
        self.scopes
            .last_mut()
            .unwrap()
            .push(Owned::temporary(&fallback_slot, &arr_ty));

        let sep_val = self.value(format!("load %tz.string, ptr {sep_slot}"));
        let sep_word = self.value(format!("extractvalue %tz.string {sep_val}, 1"));
        let sep_len = self.string_count(&Type::String, &sep_word);
        let sep_one = self.value(format!("icmp eq i64 {sep_len}, 1"));
        let sep_lat = self.string_is_latin1(&sep_word);
        let sep_fast = self.value(format!("and i1 {sep_one}, {sep_lat}"));

        let txt_val = self.value(format!("load %tz.string, ptr {txt_slot}"));
        let txt_word = self.value(format!("extractvalue %tz.string {txt_val}, 1"));
        let txt_len = self.string_count(&Type::String, &txt_word);
        let txt_data = self.string_data_from_ptr(&txt_slot, &txt_val, &txt_word);
        let txt_empty = self.value(format!("icmp eq i64 {txt_len}, 0"));
        let txt_lat = self.string_is_latin1(&txt_word);
        let txt_fast = self.value(format!("or i1 {txt_empty}, {txt_lat}"));
        let can_fast = self.value(format!("and i1 {sep_fast}, {txt_fast}"));

        let fast_entry = self.label();
        let slow_entry = self.label();
        let done = self.label();
        self.branch(&can_fast, &fast_entry, &slow_entry);

        // Fast path: 1-byte Latin-1 separator over empty or Latin-1 text into `[16 x %tz.string]`.
        self.begin(&fast_entry);
        let sep_data = self.string_data_from_ptr(&sep_slot, &sep_val, &sep_word);
        let sep_byte = self.value(format!("load i8, ptr {sep_data}"));
        let vector = !(self.globals.wasm && !self.globals.wasm_simd128);
        let sp_vec = vector.then(|| {
            self.intrinsics
                .insert("declare i16 @llvm.cttz.i16(i16, i1 immarg)".into());
            let ins = self.value(format!(
                "insertelement <16 x i8> poison, i8 {sep_byte}, i64 0"
            ));
            self.value(format!(
                "shufflevector <16 x i8> {ins}, <16 x i8> poison, <16 x i32> zeroinitializer"
            ))
        });
        if self.globals.wasm_limited_heap {
            let m =
                self.emit_count_byte_simd(&txt_data, "0", &txt_len, &sep_byte, sp_vec.as_deref());
            let parts = self.value(format!("add i64 {m}, 1"));
            let arr_bytes = self.value(format!("shl i64 {parts}, 4"));
            self.instruction(format!("call void @tz.wasm.heap_fits(i64 {arr_bytes})"));
        }

        let pos_slot = self.spill(&Type::I64, "0");
        let cnt_slot = self.spill(&Type::I64, "0");
        let cur_slot = self.slot(&Type::I64);
        let end_slot = self.slot(&Type::I64);

        let scan_head = self.label();
        let found_sep = self.label();
        let found_eof = self.label();
        let spill_heap = self.label();

        self.jump(&scan_head);
        self.begin(&scan_head);
        let pos = self.value(format!("load i64, ptr {pos_slot}"));
        self.instruction(format!("store i64 {pos}, ptr {cur_slot}"));
        if let Some(sv) = &sp_vec {
            let v_head = self.label();
            let v_body = self.label();
            let v_hit = self.label();
            let v_step = self.label();
            let sc_head = self.label();
            self.jump(&v_head);

            self.begin(&v_head);
            let vc = self.value(format!("load i64, ptr {cur_slot}"));
            let vend = self.value(format!("add i64 {vc}, 16"));
            let has16 = self.value(format!("icmp ule i64 {vend}, {txt_len}"));
            self.branch(&has16, &v_body, &sc_head);

            self.begin(&v_body);
            let vp = self.value(format!(
                "getelementptr inbounds i8, ptr {txt_data}, i64 {vc}"
            ));
            let chunk = self.value(format!("load <16 x i8>, ptr {vp}, align 1"));
            let cmp = self.value(format!("icmp eq <16 x i8> {chunk}, {sv}"));
            let mask = self.value(format!("bitcast <16 x i1> {cmp} to i16"));
            let any = self.value(format!("icmp ne i16 {mask}, 0"));
            self.branch(&any, &v_hit, &v_step);

            self.begin(&v_hit);
            let tz = self.value(format!("call i16 @llvm.cttz.i16(i16 {mask}, i1 true)"));
            let tzw = self.value(format!("zext i16 {tz} to i64"));
            let hit = self.value(format!("add i64 {vc}, {tzw}"));
            self.instruction(format!("store i64 {hit}, ptr {end_slot}"));
            self.jump(&found_sep);

            self.begin(&v_step);
            self.instruction(format!("store i64 {vend}, ptr {cur_slot}"));
            self.jump(&v_head);

            self.begin(&sc_head);
        } else {
            let sc_head = self.label();
            self.jump(&sc_head);
            self.begin(&sc_head);
        }
        let sc_lbl = self.block.clone();
        let sc_body = self.label();
        let sc_hit = self.label();
        let sc_step = self.label();
        let sc = self.value(format!("load i64, ptr {cur_slot}"));
        let smore = self.value(format!("icmp ult i64 {sc}, {txt_len}"));
        self.branch(&smore, &sc_body, &found_eof);

        self.begin(&sc_body);
        let sp = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {sc}"
        ));
        let sb = self.value(format!("load i8, ptr {sp}"));
        let seq = self.value(format!("icmp eq i8 {sb}, {sep_byte}"));
        self.branch(&seq, &sc_hit, &sc_step);

        self.begin(&sc_hit);
        self.instruction(format!("store i64 {sc}, ptr {end_slot}"));
        self.jump(&found_sep);

        self.begin(&sc_step);
        let sc_next = self.value(format!("add i64 {sc}, 1"));
        self.instruction(format!("store i64 {sc_next}, ptr {cur_slot}"));
        self.jump(&sc_lbl);

        // Separator matched at `end_slot`: store view into `stack_buf[cnt]`, spill if `cnt+1 == 16`.
        self.begin(&found_sep);
        let hit_end = self.value(format!("load i64, ptr {end_slot}"));
        let tok_len = self.value(format!("sub i64 {hit_end}, {pos}"));
        let tok_empty = self.value(format!("icmp eq i64 {tok_len}, 0"));
        let tok_ptr = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {pos}"
        ));
        let tok_word = self.value(format!("or i64 {tok_len}, {}", strings::LATIN1));
        let d0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {tok_ptr}, 0"
        ));
        let d1 = self.value(format!("insertvalue %tz.string {d0}, i64 {tok_word}, 1"));
        let view = self.value(format!(
            "select i1 {tok_empty}, %tz.string zeroinitializer, %tz.string {d1}"
        ));
        let cnt = self.value(format!("load i64, ptr {cnt_slot}"));
        let dst = self.value(format!(
            "getelementptr inbounds %tz.string, ptr {stack_buf}, i64 {cnt}"
        ));
        self.instruction(format!("store %tz.string {view}, ptr {dst}"));
        let next_cnt = self.value(format!("add i64 {cnt}, 1"));
        let next_pos = self.value(format!("add i64 {hit_end}, 1"));
        self.instruction(format!("store i64 {next_cnt}, ptr {cnt_slot}"));
        self.instruction(format!("store i64 {next_pos}, ptr {pos_slot}"));
        let reached_cap = self.value(format!("icmp eq i64 {next_cnt}, 16"));
        self.branch(&reached_cap, &spill_heap, &scan_head);

        // EOF within 16 elements: write trailing view into `stack_buf[cnt]`, zero heap allocations.
        self.begin(&found_eof);
        let eof_len = self.value(format!("sub i64 {txt_len}, {pos}"));
        let eof_empty = self.value(format!("icmp eq i64 {eof_len}, 0"));
        let eof_ptr = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {pos}"
        ));
        let eof_word = self.value(format!("or i64 {eof_len}, {}", strings::LATIN1));
        let e0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {eof_ptr}, 0"
        ));
        let e1 = self.value(format!("insertvalue %tz.string {e0}, i64 {eof_word}, 1"));
        let eof_view = self.value(format!(
            "select i1 {eof_empty}, %tz.string zeroinitializer, %tz.string {e1}"
        ));
        let eof_cnt = self.value(format!("load i64, ptr {cnt_slot}"));
        let eof_dst = self.value(format!(
            "getelementptr inbounds %tz.string, ptr {stack_buf}, i64 {eof_cnt}"
        ));
        self.instruction(format!("store %tz.string {eof_view}, ptr {eof_dst}"));
        let final_cnt = self.value(format!("add i64 {eof_cnt}, 1"));
        let st0 = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {stack_buf}, 0"
        ));
        let st1 = self.value(format!("insertvalue %tz.array {st0}, i64 {final_cnt}, 1"));
        self.instruction(format!("store %tz.array {st1}, ptr {arr_slot}"));
        self.jump(&done);

        // Overflow (> 16 elements): count remaining matches, allocate exact heap view array once,
        // copy 16 stack views, and fill remaining non-owned Latin-1 views.
        self.begin(&spill_heap);
        let resume = self.value(format!("load i64, ptr {pos_slot}"));
        let rem_matches =
            self.emit_count_byte_simd(&txt_data, &resume, &txt_len, &sep_byte, sp_vec.as_deref());
        let total_parts = self.value(format!("add i64 {rem_matches}, 17"));
        let (heap_arr, heap_buf) = self.allocate_array(&Type::String, &total_parts);
        self.instruction(format!("store %tz.array {heap_arr}, ptr {heap_views_slot}"));
        self.instruction(format!("store %tz.array {heap_arr}, ptr {arr_slot}"));
        self.instruction(format!(
            "call void @tz.string.copy_bytes(ptr {heap_buf}, ptr {stack_buf}, i64 256)"
        ));

        let h_head = self.label();
        let h_found = self.label();
        let h_eof = self.label();
        self.jump(&h_head);

        self.begin(&h_head);
        let hpos = self.value(format!("load i64, ptr {pos_slot}"));
        self.instruction(format!("store i64 {hpos}, ptr {cur_slot}"));
        if let Some(sv) = &sp_vec {
            let hv_head = self.label();
            let hv_body = self.label();
            let hv_hit = self.label();
            let hv_step = self.label();
            let hsc_head = self.label();
            self.jump(&hv_head);

            self.begin(&hv_head);
            let vc = self.value(format!("load i64, ptr {cur_slot}"));
            let vend = self.value(format!("add i64 {vc}, 16"));
            let has16 = self.value(format!("icmp ule i64 {vend}, {txt_len}"));
            self.branch(&has16, &hv_body, &hsc_head);

            self.begin(&hv_body);
            let vp = self.value(format!(
                "getelementptr inbounds i8, ptr {txt_data}, i64 {vc}"
            ));
            let chunk = self.value(format!("load <16 x i8>, ptr {vp}, align 1"));
            let cmp = self.value(format!("icmp eq <16 x i8> {chunk}, {sv}"));
            let mask = self.value(format!("bitcast <16 x i1> {cmp} to i16"));
            let any = self.value(format!("icmp ne i16 {mask}, 0"));
            self.branch(&any, &hv_hit, &hv_step);

            self.begin(&hv_hit);
            let tz = self.value(format!("call i16 @llvm.cttz.i16(i16 {mask}, i1 true)"));
            let tzw = self.value(format!("zext i16 {tz} to i64"));
            let hit = self.value(format!("add i64 {vc}, {tzw}"));
            self.instruction(format!("store i64 {hit}, ptr {end_slot}"));
            self.jump(&h_found);

            self.begin(&hv_step);
            self.instruction(format!("store i64 {vend}, ptr {cur_slot}"));
            self.jump(&hv_head);

            self.begin(&hsc_head);
        } else {
            let hsc_head = self.label();
            self.jump(&hsc_head);
            self.begin(&hsc_head);
        }
        let hsc_lbl = self.block.clone();
        let hsc_body = self.label();
        let hsc_hit = self.label();
        let hsc_step = self.label();
        let hsc = self.value(format!("load i64, ptr {cur_slot}"));
        let hsmore = self.value(format!("icmp ult i64 {hsc}, {txt_len}"));
        self.branch(&hsmore, &hsc_body, &h_eof);

        self.begin(&hsc_body);
        let hsp = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {hsc}"
        ));
        let hsb = self.value(format!("load i8, ptr {hsp}"));
        let hseq = self.value(format!("icmp eq i8 {hsb}, {sep_byte}"));
        self.branch(&hseq, &hsc_hit, &hsc_step);

        self.begin(&hsc_hit);
        self.instruction(format!("store i64 {hsc}, ptr {end_slot}"));
        self.jump(&h_found);

        self.begin(&hsc_step);
        let hsc_next = self.value(format!("add i64 {hsc}, 1"));
        self.instruction(format!("store i64 {hsc_next}, ptr {cur_slot}"));
        self.jump(&hsc_lbl);

        self.begin(&h_found);
        let hend = self.value(format!("load i64, ptr {end_slot}"));
        let hlen = self.value(format!("sub i64 {hend}, {hpos}"));
        let hempty = self.value(format!("icmp eq i64 {hlen}, 0"));
        let hptr = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {hpos}"
        ));
        let hword = self.value(format!("or i64 {hlen}, {}", strings::LATIN1));
        let hd0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {hptr}, 0"
        ));
        let hd1 = self.value(format!("insertvalue %tz.string {hd0}, i64 {hword}, 1"));
        let hview = self.value(format!(
            "select i1 {hempty}, %tz.string zeroinitializer, %tz.string {hd1}"
        ));
        let hcnt = self.value(format!("load i64, ptr {cnt_slot}"));
        let hdst = self.value(format!(
            "getelementptr inbounds %tz.string, ptr {heap_buf}, i64 {hcnt}"
        ));
        self.instruction(format!("store %tz.string {hview}, ptr {hdst}"));
        let hnext_cnt = self.value(format!("add i64 {hcnt}, 1"));
        let hnext_pos = self.value(format!("add i64 {hend}, 1"));
        self.instruction(format!("store i64 {hnext_cnt}, ptr {cnt_slot}"));
        self.instruction(format!("store i64 {hnext_pos}, ptr {pos_slot}"));
        self.jump(&h_head);

        self.begin(&h_eof);
        let heof_len = self.value(format!("sub i64 {txt_len}, {hpos}"));
        let heof_empty = self.value(format!("icmp eq i64 {heof_len}, 0"));
        let heof_ptr = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {hpos}"
        ));
        let heof_word = self.value(format!("or i64 {heof_len}, {}", strings::LATIN1));
        let he0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {heof_ptr}, 0"
        ));
        let he1 = self.value(format!("insertvalue %tz.string {he0}, i64 {heof_word}, 1"));
        let heof_view = self.value(format!(
            "select i1 {heof_empty}, %tz.string zeroinitializer, %tz.string {he1}"
        ));
        let heof_cnt = self.value(format!("load i64, ptr {cnt_slot}"));
        let heof_dst = self.value(format!(
            "getelementptr inbounds %tz.string, ptr {heap_buf}, i64 {heof_cnt}"
        ));
        self.instruction(format!("store %tz.string {heof_view}, ptr {heof_dst}"));
        self.jump(&done);

        // Slow path: empty/multi-char separator or UTF-16 strings call `String.split`.
        self.begin(&slow_entry);
        let fn_name = self.globals.function_name(split_fn_id);
        let fb = self.value(format!(
            "call fastcc %tz.array @tz.fn.{fn_name}(ptr {sep_slot}, ptr {txt_slot})"
        ));
        self.instruction(format!("store %tz.array {fb}, ptr {fallback_slot}"));
        self.instruction(format!("store %tz.array {fb}, ptr {arr_slot}"));
        self.jump(&done);

        self.begin(&done);
        self.unowned_slots.insert(arr_slot.clone());
        self.bind_storage(local.id, arr_slot);
        self.current_span = previous;
        true
    }

    fn try_emit_split_for_each(
        &mut self,
        local: &Local,
        source: &TypedExpr,
        body: &TypedExpr,
    ) -> bool {
        if let TypedExprKind::Local(src_id) = Self::peel_ref_operand(source).kind
            && let Some(deferred) = self.deferred_splits.remove(&src_id)
        {
            self.emit_split_scan_loop(
                local,
                deferred.split_fn_id,
                &deferred.sep_slot,
                &deferred.txt_slot,
                body,
                deferred.len_slot.as_deref(),
                deferred
                    .eager_slow
                    .as_ref()
                    .map(|(s, a)| (s.as_str(), a.as_str())),
            );
            return true;
        }
        if self.debug_scope.is_some()
            || self.overflow_counted
            || local.mutable
            || !Self::expr_node_budget_ok(body, 256)
            || !self.split_item_stays_borrowed(local.id, body)
        {
            return false;
        }
        let Some((split_fn_id, pipe_order, sep, text)) = self.extract_std_string_split(source)
        else {
            return false;
        };
        if !self.split_inputs_stable_across(sep, text, &[body], false) {
            return false;
        }
        self.scopes.push(Vec::new());
        let (sep_slot, txt_slot) = if pipe_order {
            let t = self.materialize_split_ref_to_scope_slot(text);
            let s = self.materialize_split_ref_to_scope_slot(sep);
            (s, t)
        } else {
            let s = self.materialize_split_ref_to_scope_slot(sep);
            let t = self.materialize_split_ref_to_scope_slot(text);
            (s, t)
        };
        self.emit_split_scan_loop(local, split_fn_id, &sep_slot, &txt_slot, body, None, None);
        let scope = self.scopes.pop().unwrap();
        self.drop_scope(&scope);
        true
    }

    fn run_loop_iteration(&mut self, body: &TypedExpr, exit: &str, advance: &str) {
        self.loop_targets.push(LoopTargets {
            exit: exit.to_owned(),
            advance: advance.to_owned(),
            scope_base: self.scopes.len(),
            temporary_base: self.temporaries.len(),
        });
        self.cover(crate::coverage::RegionKind::Loop, body.span);
        self.with_temp_scope(|this| {
            this.expression(body);
        });
        self.loop_targets.pop();
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_split_scan_loop(
        &mut self,
        local: &Local,
        split_fn_id: usize,
        sep_slot: &str,
        txt_slot: &str,
        body: &TypedExpr,
        len_slot: Option<&str>,
        eager_slow: Option<(&str, &str)>,
    ) {
        self.cover_call(split_fn_id);
        let arr_ty = Type::Array(Box::new(Type::String));
        let arr_slot = self.slot(&arr_ty);
        self.instruction(format!("store %tz.array zeroinitializer, ptr {arr_slot}"));
        self.scopes.push(vec![Owned::temporary(&arr_slot, &arr_ty)]);

        let sep_val = self.value(format!("load %tz.string, ptr {sep_slot}"));
        let sep_word = self.value(format!("extractvalue %tz.string {sep_val}, 1"));
        let txt_val = self.value(format!("load %tz.string, ptr {txt_slot}"));
        let txt_word = self.value(format!("extractvalue %tz.string {txt_val}, 1"));
        let txt_len = self.string_count(&Type::String, &txt_word);
        let txt_data = self.string_data_from_ptr(txt_slot, &txt_val, &txt_word);

        let can_fast = if let Some((eager_is_slow, _)) = eager_slow {
            let s = self.value(format!("load i1, ptr {eager_is_slow}"));
            self.value(format!("xor i1 {s}, 1"))
        } else {
            let sep_len = self.string_count(&Type::String, &sep_word);
            let sep_one = self.value(format!("icmp eq i64 {sep_len}, 1"));
            let sep_lat = self.string_is_latin1(&sep_word);
            let sep_fast = self.value(format!("and i1 {sep_one}, {sep_lat}"));
            let txt_empty = self.value(format!("icmp eq i64 {txt_len}, 0"));
            let txt_lat = self.string_is_latin1(&txt_word);
            let txt_fast = self.value(format!("or i1 {txt_empty}, {txt_lat}"));
            self.value(format!("and i1 {sep_fast}, {txt_fast}"))
        };

        let vector = !(self.globals.wasm && !self.globals.wasm_simd128);
        let sep_byte_slot = self.spill(&Type::Integer(8, false), "0");
        let splat_slot = vector.then(|| {
            self.intrinsics
                .insert("declare i16 @llvm.cttz.i16(i16, i1 immarg)".into());
            let s = self.fresh();
            self.allocas
                .push(format!("{s} = alloca <16 x i8>, align 16"));
            s
        });
        let is_slow_slot = self.spill(&Type::Bool, "0");
        let pos_slot = self.spill(&Type::I64, "0");
        let chunk_base_slot = self.spill(&Type::I64, "0");
        let chunk_next_slot = self.spill(&Type::I64, "0");
        let mask_slot = self.spill(&Type::I64, "0");
        let done_slot = self.spill(&Type::Bool, "0");
        let slow_idx_slot = self.spill(&Type::I64, "0");
        let slow_len_slot = self.spill(&Type::I64, "0");
        let slow_data_slot = self.slot(&Type::Reference(Box::new(Type::I64), false));
        let field_slot = self.slot(&Type::String);

        let fast_entry = self.label();
        let slow_entry = self.label();
        let fast_head = self.label();
        let slow_head = self.label();
        let iter_body = self.label();
        let iter_advance = self.label();
        let all_done = self.label();
        self.branch(&can_fast, &fast_entry, &slow_entry);

        // Fast path: 1-byte Latin-1 separator over empty or Latin-1 text with zero heap allocations.
        self.begin(&fast_entry);
        let sep_data = self.string_data_from_ptr(sep_slot, &sep_val, &sep_word);
        let entry_sep_byte = self.value(format!("load i8, ptr {sep_data}"));
        self.instruction(format!("store i8 {entry_sep_byte}, ptr {sep_byte_slot}"));
        let sp_vec_init = splat_slot.as_ref().map(|sp_slot| {
            let ins = self.value(format!(
                "insertelement <16 x i8> poison, i8 {entry_sep_byte}, i64 0"
            ));
            let sp_vec = self.value(format!(
                "shufflevector <16 x i8> {ins}, <16 x i8> poison, <16 x i32> zeroinitializer"
            ));
            self.instruction(format!("store <16 x i8> {sp_vec}, ptr {sp_slot}, align 16"));
            sp_vec
        });
        if self.globals.wasm_limited_heap && eager_slow.is_none() {
            let matches = self.emit_count_byte_simd(
                &txt_data,
                "0",
                &txt_len,
                &entry_sep_byte,
                sp_vec_init.as_deref(),
            );
            let parts = self.value(format!("add i64 {matches}, 1"));
            let arr_bytes = self.value(format!("shl i64 {parts}, 4"));
            self.instruction(format!("call void @tz.wasm.heap_fits(i64 {arr_bytes})"));
        }
        let fast_scan = self.label();
        self.jump(&fast_head);

        self.begin(&fast_head);
        let is_done = self.value(format!("load i1, ptr {done_slot}"));
        self.branch(&is_done, &all_done, &fast_scan);

        // PS11 (FP-K03): 64-byte SIMD chunked bitmask scan (or 8-byte SWAR fallback on non-SIMD
        // WASM). Draining each 64-bit separator mask via `cttz.i64` + `mask & (mask - 1)` reduces
        // the per-token loop-carried dependency from a full load+scan chain to 1-2 cycles.
        self.begin(&fast_scan);
        let pos = self.value(format!("load i64, ptr {pos_slot}"));
        let found_tok = self.label();
        let sc_eof = self.label();
        let emit_tok = self.label();
        let end_slot = self.slot(&Type::I64);
        let mut scan_hits: Vec<(String, String)> = Vec::new();
        if let Some(sp_slot) = &splat_slot {
            self.intrinsics
                .insert("declare i64 @llvm.cttz.i64(i64, i1 immarg)".into());
            let pop_bit = self.label();
            let refill_head = self.label();
            let refill_body = self.label();
            let refill_hit = self.label();
            let refill_step = self.label();
            let tail_head = self.label();
            let tail_body = self.label();
            let tail_step = self.label();

            let cur_mask = self.value(format!("load i64, ptr {mask_slot}"));
            let has_bit = self.value(format!("icmp ne i64 {cur_mask}, 0"));
            self.branch(&has_bit, &pop_bit, &refill_head);

            self.begin(&pop_bit);
            let tz = self.value(format!("call i64 @llvm.cttz.i64(i64 {cur_mask}, i1 true)"));
            let m_minus1 = self.value(format!("sub i64 {cur_mask}, 1"));
            let next_mask = self.value(format!("and i64 {cur_mask}, {m_minus1}"));
            self.instruction(format!("store i64 {next_mask}, ptr {mask_slot}"));
            let cbase = self.value(format!("load i64, ptr {chunk_base_slot}"));
            let bit_hit = self.value(format!("add i64 {cbase}, {tz}"));
            scan_hits.push((bit_hit, self.block.clone()));
            self.jump(&found_tok);

            self.begin(&refill_head);
            let splat_vec = self.value(format!("load <16 x i8>, ptr {sp_slot}, align 16"));
            let r_init = self.value(format!("load i64, ptr {chunk_next_slot}"));
            let r_from = self.block.clone();
            let r_loop = self.label();
            let r_cur = self.fresh();
            let r_next = self.fresh();
            self.jump(&r_loop);

            self.begin(&r_loop);
            self.instruction(format!(
                "{r_cur} = phi i64 [ {r_init}, %{r_from} ], [ {r_next}, %{refill_step} ]"
            ));
            self.instruction(format!("{r_next} = add i64 {r_cur}, 64"));
            let has64 = self.value(format!("icmp ule i64 {r_next}, {txt_len}"));
            self.branch(&has64, &refill_body, &tail_head);

            self.begin(&refill_body);
            let mut m64 = String::new();
            for chunk_idx in 0..4i64 {
                let coff = if chunk_idx == 0 {
                    r_cur.clone()
                } else {
                    self.value(format!("add i64 {r_cur}, {}", chunk_idx * 16))
                };
                let vp = self.value(format!(
                    "getelementptr inbounds i8, ptr {txt_data}, i64 {coff}"
                ));
                let chunk = self.value(format!("load <16 x i8>, ptr {vp}, align 1"));
                let cmp = self.value(format!("icmp eq <16 x i8> {chunk}, {splat_vec}"));
                let bits16 = self.value(format!("bitcast <16 x i1> {cmp} to i16"));
                let bits64 = self.value(format!("zext i16 {bits16} to i64"));
                let shifted = if chunk_idx == 0 {
                    bits64
                } else {
                    self.value(format!("shl i64 {bits64}, {}", chunk_idx * 16))
                };
                m64 = if chunk_idx == 0 {
                    shifted
                } else {
                    self.value(format!("or i64 {m64}, {shifted}"))
                };
            }
            let any64 = self.value(format!("icmp ne i64 {m64}, 0"));
            self.branch(&any64, &refill_hit, &refill_step);

            self.begin(&refill_hit);
            self.instruction(format!("store i64 {r_cur}, ptr {chunk_base_slot}"));
            self.instruction(format!("store i64 {r_next}, ptr {chunk_next_slot}"));
            let tz0 = self.value(format!("call i64 @llvm.cttz.i64(i64 {m64}, i1 true)"));
            let m0_sub = self.value(format!("sub i64 {m64}, 1"));
            let rem0 = self.value(format!("and i64 {m64}, {m0_sub}"));
            self.instruction(format!("store i64 {rem0}, ptr {mask_slot}"));
            let hit0 = self.value(format!("add i64 {r_cur}, {tz0}"));
            scan_hits.push((hit0, self.block.clone()));
            self.jump(&found_tok);

            self.begin(&refill_step);
            self.jump(&r_loop);

            self.begin(&tail_head);
            self.instruction(format!("store i64 {r_cur}, ptr {chunk_next_slot}"));
            let sep_byte = self.value(format!("load i8, ptr {sep_byte_slot}"));
            let tail_from = self.block.clone();
            let t_loop = self.label();
            let t_cur = self.fresh();
            let t_next = self.fresh();
            self.jump(&t_loop);

            self.begin(&t_loop);
            self.instruction(format!(
                "{t_cur} = phi i64 [ {r_cur}, %{tail_from} ], [ {t_next}, %{tail_step} ]"
            ));
            let t_more = self.value(format!("icmp ult i64 {t_cur}, {txt_len}"));
            self.branch(&t_more, &tail_body, &sc_eof);

            self.begin(&tail_body);
            let tp = self.value(format!(
                "getelementptr inbounds i8, ptr {txt_data}, i64 {t_cur}"
            ));
            let tb = self.value(format!("load i8, ptr {tp}"));
            let teq = self.value(format!("icmp eq i8 {tb}, {sep_byte}"));
            let tail_hit_blk = self.label();
            self.branch(&teq, &tail_hit_blk, &tail_step);

            self.begin(&tail_hit_blk);
            let after_t = self.value(format!("add i64 {t_cur}, 1"));
            self.instruction(format!("store i64 {after_t}, ptr {chunk_next_slot}"));
            scan_hits.push((t_cur.clone(), self.block.clone()));
            self.jump(&found_tok);

            self.begin(&tail_step);
            self.instruction(format!("{t_next} = add i64 {t_cur}, 1"));
            self.jump(&t_loop);
        } else {
            let sep_byte = self.value(format!("load i8, ptr {sep_byte_slot}"));
            self.emit_scan_byte_swar8(
                &txt_data,
                &pos,
                &txt_len,
                &sep_byte,
                &found_tok,
                &mut scan_hits,
                &sc_eof,
            );
        }

        self.begin(&sc_eof);
        self.instruction(format!("store i64 {txt_len}, ptr {end_slot}"));
        self.instruction(format!("store i1 true, ptr {done_slot}"));
        self.jump(&emit_tok);

        self.begin(&found_tok);
        let phi_incoming = scan_hits
            .iter()
            .map(|(v, b)| format!("[ {v}, %{b} ]"))
            .collect::<Vec<_>>()
            .join(", ");
        let matched_end = self.value(format!("phi i64 {phi_incoming}"));
        self.instruction(format!("store i64 {matched_end}, ptr {end_slot}"));
        let next_pos = self.value(format!("add i64 {matched_end}, 1"));
        self.instruction(format!("store i64 {next_pos}, ptr {pos_slot}"));
        self.jump(&emit_tok);

        self.begin(&emit_tok);
        if eager_slow.is_none()
            && let Some(l_slot) = len_slot
        {
            let cur_l = self.value(format!("load i64, ptr {l_slot}"));
            let next_l = self.value(format!("add i64 {cur_l}, 1"));
            self.instruction(format!("store i64 {next_l}, ptr {l_slot}"));
        }
        let tok_end = self.value(format!("load i64, ptr {end_slot}"));
        let tok_len = self.value(format!("sub i64 {tok_end}, {pos}"));
        let tok_empty = self.value(format!("icmp eq i64 {tok_len}, 0"));
        let tok_ptr = self.value(format!(
            "getelementptr inbounds i8, ptr {txt_data}, i64 {pos}"
        ));
        let tok_word = self.value(format!("or i64 {tok_len}, {}", strings::LATIN1));
        let d0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {tok_ptr}, 0"
        ));
        let d1 = self.value(format!("insertvalue %tz.string {d0}, i64 {tok_word}, 1"));
        let slice = self.value(format!(
            "select i1 {tok_empty}, %tz.string zeroinitializer, %tz.string {d1}"
        ));
        self.instruction(format!("store %tz.string {slice}, ptr {field_slot}"));
        self.jump(&iter_body);

        // Fallback path: reuse pre-materialized `eager_arr` or call `String.split`.
        self.begin(&slow_entry);
        self.instruction(format!("store i1 true, ptr {is_slow_slot}"));
        let fallback_arr = if let Some((_, eager_arr)) = eager_slow {
            self.value(format!("load %tz.array, ptr {eager_arr}"))
        } else {
            let fn_name = self.globals.function_name(split_fn_id);
            let fb = self.value(format!(
                "call fastcc %tz.array @tz.fn.{fn_name}(ptr {sep_slot}, ptr {txt_slot})"
            ));
            self.instruction(format!("store %tz.array {fb}, ptr {arr_slot}"));
            fb
        };
        let fb_data = self.value(format!("extractvalue %tz.array {fallback_arr}, 0"));
        let fb_len = self.value(format!("extractvalue %tz.array {fallback_arr}, 1"));
        if eager_slow.is_none()
            && let Some(l_slot) = len_slot
        {
            self.instruction(format!("store i64 {fb_len}, ptr {l_slot}"));
        }
        self.instruction(format!("store ptr {fb_data}, ptr {slow_data_slot}"));
        self.instruction(format!("store i64 {fb_len}, ptr {slow_len_slot}"));
        self.jump(&slow_head);

        self.begin(&slow_head);
        let s_idx = self.value(format!("load i64, ptr {slow_idx_slot}"));
        let s_len = self.value(format!("load i64, ptr {slow_len_slot}"));
        let s_more = self.value(format!("icmp ult i64 {s_idx}, {s_len}"));
        let slow_load = self.label();
        self.branch(&s_more, &slow_load, &all_done);

        self.begin(&slow_load);
        let s_data = self.value(format!("load ptr, ptr {slow_data_slot}"));
        let elem_ptr = self.element_pointer(&Type::String, &s_data, &s_idx);
        let elem_val = self.value(format!("load %tz.string, ptr {elem_ptr}"));
        self.instruction(format!("store %tz.string {elem_val}, ptr {field_slot}"));
        let s_next = self.value(format!("add i64 {s_idx}, 1"));
        self.instruction(format!("store i64 {s_next}, ptr {slow_idx_slot}"));
        self.jump(&iter_body);

        // Single shared loop body emission for both fast and fallback paths.
        self.begin(&iter_body);
        self.borrowed_locals.insert(local.id);
        self.loop_items.insert(local.id);
        self.bind_storage(local.id, field_slot);
        self.run_loop_iteration(body, &all_done, &iter_advance);
        self.loop_items.remove(&local.id);
        self.borrowed_locals.remove(&local.id);
        self.jump(&iter_advance);

        self.begin(&iter_advance);
        let is_slow = self.value(format!("load i1, ptr {is_slow_slot}"));
        self.branch(&is_slow, &slow_head, &fast_head);

        self.begin(&all_done);
        let loop_scope = self.scopes.pop().unwrap();
        self.drop_scope(&loop_scope);
    }
}
