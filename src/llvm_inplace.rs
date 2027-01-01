//! Internal functions return large owned values in memory that the caller chooses (PR64).
//!
//! A function that threads a state, `own S -> ... -> S` or `own S -> ... -> (R * S)`, would copy the
//! whole of it twice for a call: into the callee, and back into the caller's next state. Instead the
//! caller passes the address of the storage that holds the state, the callee uses it as the slot of
//! its parameter, and the new state is there when the call returns. Any other large element of a
//! result tuple goes to storage of its own, which the caller makes for it, and what is left of the
//! result is returned as before.
//!
//! # Where the parts of a result are
//!
//! [`Convention::of`] decides by the type of the function alone, as PR20 and PR57 do. So a call
//! through a closure adapter, a vtable or another codegen unit agrees with the definition without
//! looking at the body. Where the body returns another value than the one it got, it drops the old
//! one and writes the new one there, which is the write that a result in memory needs anyway.
//!
//! The elements of a tuple have storage of their own because LLVM sees what happens to each `alloca`,
//! but not to each part of one: once the caller has passed on the address of one element, any callee
//! could have changed the others.
//!
//! # Who owns the storage
//!
//! - The callee owns the value of a parameter from the call to the `ret`. It writes what it returns
//!   there after its drops ([`FunctionEmitter::return_parts`]), so two parameters may come back
//!   swapped.
//! - After the call the storage holds the part of the result, which the caller owns. The local that
//!   takes it takes the slot over (`llvm_forward.rs`).
//! - The caller passes the slot of a local only if nothing uses the slot after the call takes the
//!   value (`free_slot`) and no other argument can reach into it ([`FunctionEmitter::lent_slot`]),
//!   which is what `noalias` at the parameter promises. Any other value goes to a new slot first.
//!
//! The convention belongs to the `static` mode of the drop plan, the one that keeps owned aggregates
//! in their slots, and not to an unoptimized build with debug information, where every binding has
//! a slot of its own. Every function of a program is written in one mode, and `Globals::conventions`
//! is empty in the others. With debug information a parameter that comes back in the storage of the
//! caller is declared at that storage (PB57).

use std::sync::Arc;

use super::call_specialization::{CallbackSlot, SaturatedDirectCall};
use super::drop_plan::{self, Exit};
use super::emitter_expr::OwnedCallArgs;
use super::forward::{Slot, Storage};
use super::*;

/// Where a part of the result of an internal function is when the function returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// In the storage of this parameter, which has the same type.
    Parameter(usize),
    /// In storage that the caller has made for it.
    Storage,
    /// In the value that the function returns.
    Value,
}

/// PM38 (FP-F02): a union return whose single `ok_case` payload comes back in the paired
/// parameter's storage, while `rest` carries the tag (and optional small error payload).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnionReturn {
    pub(super) ok_case: usize,
    pub(super) payload_ty: Type,
    pub(super) err_payload: Option<(usize, Type)>,
}

/// How an internal function returns a result of which a part goes to the memory of the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Convention {
    parts: Vec<Part>,
    /// Whether the parts are the elements of a tuple. Otherwise the only part is the whole result
    /// (or the `ok_case` payload of `union_return`).
    by_element: bool,
    /// PM38 (FP-F02): present when returning `Result<S, E>` / `Maybe<S>` with `S` updated in place.
    union_return: Option<UnionReturn>,
    /// The type of the returned value: the only element that is `Part::Value`, a tuple of them,
    /// or the tag / `(bool * E)` pair for `union_return`.
    rest: Option<Type>,
}

/// Whether a part of type `ty` is returned in the memory of the caller: it keeps its slot inside a
/// function too, and has more than `INOUT_THRESHOLD` bytes (the portable lower bound, as for PR20
/// and PR57).
fn returned_in_memory(ty: &Type, module: &CheckedModule) -> bool {
    facts::stays_in_slot(ty, module) && layout_bound(ty, module, true).0 > facts::INOUT_THRESHOLD
}

impl Convention {
    /// The convention of `function`, whose first `lent` parameters stay the property of its caller;
    /// `None` if it returns its whole result as a value or through an `sret`.
    fn of(function: &CheckedFunction, lent: usize, module: &CheckedModule) -> Option<Self> {
        if super::is_tzapi_boundary_fn(function) {
            return None;
        }
        let parameters = &function.signature.parameters;
        // The captures of an owned function belong to its environment (B07).
        let lent = if function.owned_captures {
            lent.max(function.capture_count)
        } else {
            lent
        };
        let types = module.types();
        let mut paired = BTreeSet::new();
        let mut place = |part: &Type| {
            let same = (lent..parameters.len())
                .find(|index| parameters[*index] == *part && !paired.contains(index));
            if !returned_in_memory(part, module) {
                return Part::Value;
            }
            // A value that lends something stays with the caller of `Specialization::callbacks`, whose
            // environment it may hold.
            match same.filter(|_| !part.carries_loans(&types)) {
                Some(index) => {
                    paired.insert(index);
                    Part::Parameter(index)
                }
                None => Part::Storage,
            }
        };
        let result = &function.signature.result;
        if let whole @ Part::Parameter(_) = place(result) {
            return Some(Self {
                parts: vec![whole],
                by_element: false,
                union_return: None,
                rest: None,
            });
        }
        if let Type::Union(union_id, type_args) = result {
            return Self::of_union(*union_id, type_args, result, parameters, lent, module);
        }
        let Type::Tuple(elements) = result else {
            return None;
        };
        let parts: Vec<_> = elements.iter().map(place).collect();
        if parts.iter().all(|part| *part == Part::Value) {
            return None;
        }
        let mut left: Vec<Type> = elements
            .iter()
            .zip(&parts)
            .filter(|(_, part)| **part == Part::Value)
            .map(|(ty, _)| ty.clone())
            .collect();
        let rest = if left.len() > 1 {
            Some(Type::Tuple(left))
        } else {
            left.pop()
        };
        Some(Self {
            parts,
            by_element: true,
            union_return: None,
            rest,
        })
    }

    /// PM38 (FP-F02): in-place convention for a union return (`Result<S, E>`, `Maybe<S>`, etc.)
    /// where exactly one variant carries a payload matching an eligible `own S` parameter, and all
    /// other variants are either nullary or a single small payload returning in registers.
    fn of_union(
        union_id: usize,
        type_args: &[Type],
        result: &Type,
        parameters: &[Type],
        lent: usize,
        module: &CheckedModule,
    ) -> Option<Self> {
        let types = module.types();
        if types.recursive(result)
            || drop_flag(result, module).is_some()
            || module.unions[union_id].opaque_layout.is_some()
        {
            return None;
        }
        let layout = union_layout(union_id, type_args, module);
        if !layout.is_aggregate()
            && !matches!(&layout, UnionLayout::Niche { niche, .. } if !niche.needs_widened_type())
        {
            return None;
        }
        let cases = types.union_payloads(union_id, type_args);
        if cases.len() < 2 {
            return None;
        }
        let mut matched_case: Option<(usize, usize, Type)> = None;
        for (case_id, payload) in cases.iter().enumerate() {
            let Some(payload_ty) = payload else {
                continue;
            };
            if !returned_in_memory(payload_ty, module) || payload_ty.carries_loans(&types) {
                continue;
            }
            if let Some(param_idx) =
                (lent..parameters.len()).find(|index| parameters[*index] == *payload_ty)
            {
                if matched_case.is_some() {
                    return None;
                }
                matched_case = Some((case_id, param_idx, payload_ty.clone()));
            }
        }
        let (ok_case, param_idx, payload_ty) = matched_case?;
        let other_payloads: Vec<(usize, Type)> = cases
            .iter()
            .enumerate()
            .filter(|&(case_id, _)| case_id != ok_case)
            .filter_map(|(case_id, payload)| Some((case_id, payload.clone()?)))
            .collect();
        let (err_payload, rest) = if other_payloads.is_empty() {
            (None, Type::Integer(32, false))
        } else if other_payloads.len() == 1 && cases.len() == 2 {
            let (err_case, err_ty) = other_payloads.into_iter().next().unwrap();
            if err_ty.carries_loans(&types) {
                return None;
            }
            let rest_ty = Type::Tuple(vec![Type::Bool, err_ty.clone()]);
            if facts::uses_sret_return(&rest_ty, module).is_some() {
                return None;
            }
            (Some((err_case, err_ty)), rest_ty)
        } else {
            return None;
        };
        Some(Self {
            parts: vec![Part::Parameter(param_idx)],
            by_element: false,
            union_return: Some(UnionReturn {
                ok_case,
                payload_ty,
                err_payload,
            }),
            rest: Some(rest),
        })
    }

    /// The part of the result that comes back in the storage of parameter `index`.
    pub(super) fn part_in(&self, index: usize) -> Option<usize> {
        let parameter = Part::Parameter(index);
        self.parts.iter().position(|part| *part == parameter)
    }

    /// PM38 (FP-F02): if this convention updates a single union payload in place, returns the
    /// union return metadata and the paired parameter index.
    pub(super) fn union_return(&self) -> Option<(&UnionReturn, usize)> {
        let ur = self.union_return.as_ref()?;
        let Part::Parameter(param_idx) = self.parts[0] else {
            unreachable!("union_return always pairs with a parameter");
        };
        Some((ur, param_idx))
    }

    /// The parameter in whose storage the element `part` of the result comes back, or all of it.
    pub(super) fn parameter_of(&self, part: Option<usize>) -> Option<usize> {
        if self.union_return.is_some() || self.by_element != part.is_some() {
            return None;
        }
        match self.parts[part.unwrap_or(0)] {
            Part::Parameter(index) => Some(index),
            Part::Storage | Part::Value => None,
        }
    }

    /// The parameters whose storage has a part of the result.
    fn parameters(&self) -> impl Iterator<Item = usize> {
        self.parts.iter().filter_map(|part| match part {
            Part::Parameter(index) => Some(*index),
            Part::Storage | Part::Value => None,
        })
    }

    /// The types of the parts of `result`.
    fn types<'t>(&self, result: &'t Type) -> &'t [Type] {
        match result {
            Type::Tuple(elements) if self.by_element => elements,
            _ => std::slice::from_ref(result),
        }
    }

    /// Whether the parts are the elements of the result, a tuple.
    pub(super) fn gives_elements(&self) -> bool {
        self.by_element
    }

    /// The type of what the function returns beside the parts in the memory of its caller.
    pub(super) fn rest(&self) -> Option<&Type> {
        self.rest.as_ref()
    }
}

/// The conventions of the functions of a program, by function.
pub(super) type Conventions = Arc<[Option<Arc<Convention>>]>;

pub(super) fn conventions(module: &CheckedModule, emitted: &[bool]) -> Conventions {
    module
        .functions
        .iter()
        .zip(emitted)
        .map(|(function, emitted)| {
            emitted
                .then(|| Convention::of(function, 0, module))
                .flatten()
                .map(Arc::new)
        })
        .collect()
}

impl Globals {
    /// The convention of function `id` if its first `lent` parameters stay its caller's.
    pub(super) fn convention(
        &self,
        module: &CheckedModule,
        id: usize,
        lent: usize,
    ) -> Option<Arc<Convention>> {
        let known = self.conventions.get(id)?.as_ref()?;
        if known.parameters().all(|index| index >= lent) {
            return Some(Arc::clone(known));
        }
        Convention::of(&module.functions[id], lent, module).map(Arc::new)
    }
}

/// Where a value is that moves from one owner to the next.
#[derive(Clone, Debug)]
pub(super) enum Held {
    Value(String),
    /// A slot, or a part of one, that no local owns. The lifetime of a `staged` one ends where its
    /// value leaves it.
    Slot {
        name: String,
        staged: bool,
    },
    /// The value is where it is wanted.
    There,
    /// The fields of a record or a tuple, by their numbers.
    Fields(Vec<(usize, Type, Held)>),
    /// The payload of a case of a union.
    Payload(usize, Type, Box<Held>),
}

impl Held {
    fn slot(name: String) -> Self {
        Self::Slot {
            name,
            staged: false,
        }
    }
}

/// A place in a slot: the slot, and the way from it through fields and payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    pub(super) slot: String,
    pub(super) path: Vec<usize>,
}

impl Spot {
    fn whole(slot: String) -> Self {
        Self {
            slot,
            path: Vec::new(),
        }
    }

    pub(super) fn inside(&self, step: usize) -> Self {
        let mut inner = self.clone();
        inner.path.push(step);
        inner
    }

    /// Whether this place and `other` share storage (same slot, one path prefixing the other).
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        self.slot == other.slot
            && (self.path.starts_with(&other.path) || other.path.starts_with(&self.path))
    }
}

/// A direct call whose arguments have been evaluated.
pub(super) struct PreparedCall {
    pub(super) symbol: String,
    pub(super) values: Vec<String>,
    pub(super) owned_args: OwnedCallArgs,
    pub(super) operand_cleanup: Vec<(Type, String, String, Vec<Frame>)>,
    pub(super) callback_cleanup: Vec<Vec<(Type, String, Vec<Frame>)>>,
    pub(super) temporary_base: usize,
}

/// PM38 (FP-F01/FP-F02): a call through a `known_closures` local whose target returns by a
/// [`Convention`], allowing `Array.fold` and `Result.bind` callbacks to update slots in place.
pub(super) struct BorrowedConventionCall<'e> {
    pub(super) callee: &'e TypedExpr,
    pub(super) target: ClosureTarget,
    pub(super) arguments: Vec<&'e TypedExpr>,
    pub(super) eval_order: Vec<usize>,
    pub(super) first_before_callee: bool,
    pub(super) convention: Arc<Convention>,
}

impl FunctionEmitter<'_, '_> {
    /// The storage in which the caller passes parameter `index`, which comes back in it.
    pub(super) fn lent_storage(index: usize) -> String {
        format!("%arg{index}")
    }

    /// The storage that the caller has made for the element `index` of the result.
    fn made_storage(index: usize) -> String {
        format!("%tz.out{index}")
    }

    /// The convention of the function whose body this emitter writes.
    pub(super) fn own_convention(&self) -> Option<Arc<Convention>> {
        if self.join_sink {
            return None;
        }
        let borrowed = |parameter: &&Local| self.borrowed_locals.contains(&parameter.id);
        let lent = self.function.parameters.iter().take_while(borrowed).count();
        self.globals.convention(self.module, self.function_id, lent)
    }

    /// Whether parameter `index` comes back in the storage of the caller.
    pub(super) fn comes_back(&self, index: usize) -> bool {
        self.convention
            .as_ref()
            .is_some_and(|convention| convention.part_in(index).is_some())
    }

    /// Binds the parameter that comes back in the storage of the caller to that storage.
    pub(super) fn bind_in_place(&mut self, parameter: &Local, index: usize) {
        let home = Self::lent_storage(index);
        if parameter.mutable {
            self.mutable_locals.insert(parameter.id);
        }
        self.bind_storage(parameter.id, home.clone());
        self.own_slot(parameter.id, home.clone(), &parameter.ty);
        self.declare_debug_pointer(parameter, index, &home);
        self.homes.insert(index, home);
    }

    /// The parameter `name`, the storage of a part of type `ty` of the result.
    pub(super) fn storage_parameter(&self, ty: &Type, name: &str) -> String {
        let (size, align) = layout_bound(ty, self.module, true);
        format!("ptr noalias noundef nonnull align {align} dereferenceable({size}) {name}")
    }

    /// The parameters for the storage that the callers of this function make for its result.
    pub(super) fn made_storage_parameters(&self) -> Vec<String> {
        let Some(convention) = &self.convention else {
            return Vec::new();
        };
        let types = convention.types(&self.function.signature.result);
        (0..types.len())
            .filter(|index| convention.parts[*index] == Part::Storage)
            .map(|index| self.storage_parameter(&types[index], &Self::made_storage(index)))
            .collect()
    }

    /// `value` as argument `index` of a call of function `id` whose first `lent` parameters stay the
    /// caller's.
    pub(super) fn pass_value(
        &mut self,
        id: usize,
        lent: usize,
        index: usize,
        value: &str,
    ) -> String {
        let ty = &self.module.functions[id].signature.parameters[index];
        let comes_back = self
            .globals
            .convention(self.module, id, lent)
            .is_some_and(|convention| convention.part_in(index).is_some());
        if comes_back || facts::promoted_param(ty, self.module).is_some() {
            format!("ptr {}", self.spill(ty, value))
        } else {
            format!("{} {value}", self.ty(ty))
        }
    }

    /// `pass_value` for `values`, the arguments from the first on.
    pub(super) fn pass_values<'v>(
        &mut self,
        id: usize,
        lent: usize,
        values: impl IntoIterator<Item = &'v String>,
    ) -> Vec<String> {
        values
            .into_iter()
            .enumerate()
            .map(|(index, value)| self.pass_value(id, lent, index, value))
            .collect()
    }

    /// The call `expression` if it calls a function directly that returns by a convention.
    pub(super) fn call_by_convention<'e>(
        &self,
        expression: &'e TypedExpr,
    ) -> Option<(SaturatedDirectCall<'e>, Arc<Convention>)> {
        let call = call_specialization::as_saturated_direct_call(expression, self.module)?;
        let convention = self.globals.convention(self.module, call.function, 0)?;
        self.calls_directly(&call).then_some((call, convention))
    }

    /// PM38 (FP-F01/FP-F02): the call `expression` if it invokes a known non-consuming closure
    /// local whose underlying target returns by a [`Convention`]. When `require_direct_symbol` is
    /// true (for `&self` queries that cannot reserve a specialization), only `bound == 0` targets
    /// are returned so specialization budgets are never exceeded.
    pub(super) fn borrowed_call_by_convention<'e>(
        &self,
        expression: &'e TypedExpr,
        require_direct_symbol: bool,
    ) -> Option<BorrowedConventionCall<'e>> {
        let (callee, arguments, eval_order, first_before_callee) = match &expression.kind {
            TypedExprKind::Call(callee, args) => {
                let arguments: Vec<&TypedExpr> = args.iter().collect();
                let eval_order: Vec<usize> = (0..arguments.len()).collect();
                (callee.as_ref(), arguments, eval_order, false)
            }
            TypedExprKind::Binary(BinaryOp::Pipe, arg, callee) => {
                (callee.as_ref(), vec![arg.as_ref()], vec![0], true)
            }
            _ => return None,
        };
        let TypedExprKind::Local(callee_id) = callee.kind else {
            return None;
        };
        let target = *self.known_closures.get(&callee_id)?;
        if (require_direct_symbol && target.bound > 0)
            || target.bound + arguments.len()
                != self.module.functions[target.function]
                    .signature
                    .parameters
                    .len()
            || self.mutated_locals.contains(&callee_id)
            || self.last_uses.consumes(callee)
            || self.frees_lent(callee, &arguments)
            || arguments
                .iter()
                .any(|arg| matches!(arg.kind, TypedExprKind::BorrowOperand(_)))
        {
            return None;
        }
        let convention = self
            .globals
            .convention(self.module, target.function, target.bound)?;
        Some(BorrowedConventionCall {
            callee,
            target,
            arguments,
            eval_order,
            first_before_callee,
            convention,
        })
    }

    /// Reserves the LLVM symbol for a borrowed closure call (`bound == 0` uses `@tz.fn.*`).
    pub(super) fn reserve_borrowed_symbol_inplace(
        &mut self,
        target: ClosureTarget,
    ) -> Option<String> {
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

    /// The argument of the call `expression` in whose storage the part `part` of its value comes back,
    /// or all of it.
    pub(super) fn updated_argument<'e>(
        &self,
        expression: &'e TypedExpr,
        part: Option<usize>,
    ) -> Option<&'e TypedExpr> {
        if let Some((call, convention)) = self.call_by_convention(expression) {
            return Some(call.arguments[convention.parameter_of(part)?]);
        }
        let call = self.borrowed_call_by_convention(expression, true)?;
        let param_idx = call.convention.parameter_of(part)?;
        let arg_idx = param_idx.checked_sub(call.target.bound)?;
        Some(call.arguments[arg_idx])
    }

    /// `updated_argument` if the call can take it in the slot of a local.
    pub(super) fn lent_argument<'e>(
        &self,
        expression: &'e TypedExpr,
        part: Option<usize>,
    ) -> Option<&'e TypedExpr> {
        self.slot_given_back(expression, part)?;
        self.updated_argument(expression, part)
    }

    /// The slot of a local in which the call `expression` can leave the part `part` of its value, or
    /// all of it.
    pub(super) fn slot_given_back(
        &self,
        expression: &TypedExpr,
        part: Option<usize>,
    ) -> Option<String> {
        if let Some((call, convention)) = self.call_by_convention(expression) {
            let index = convention.parameter_of(part)?;
            return self.lent_slot(&call.arguments, &call.eval_order, index);
        }
        let call = self.borrowed_call_by_convention(expression, true)?;
        let param_idx = call.convention.parameter_of(part)?;
        let arg_idx = param_idx.checked_sub(call.target.bound)?;
        self.lent_slot(&call.arguments, &call.eval_order, arg_idx)
    }

    /// The slot of a local that a call can take as the argument `index`, if the value there goes to the
    /// callee. No jump out of a later argument may leave the value there without an owner, and no
    /// other argument may have a pointer into the slot.
    pub(super) fn lent_slot(
        &self,
        arguments: &[&TypedExpr],
        eval_order: &[usize],
        index: usize,
    ) -> Option<String> {
        let argument = arguments[index];
        let slot = self.free_slot(argument)?;
        let read = self.taken_read(argument);
        let step = eval_order.iter().position(|other| *other == index)?;
        let types = self.module.types();
        let reaches = |other: &TypedExpr| {
            matches!(read.kind, TypedExprKind::Local(id)
                if call_specialization::mentions_local(other, id))
                && (other.ty.carries_loans(&types)
                    || facts::promoted_byval_param(&other.ty, self.module).is_some())
        };
        let mut others = eval_order.iter().filter(|other| **other != index);
        (!eval_order[step + 1..]
            .iter()
            .any(|later| Self::expr_contains_jump(arguments[*later]))
            && !others.any(|other| reaches(arguments[*other])))
        .then_some(slot)
    }

    /// Evaluates the argument `index` into the storage that the callee gives back, and returns that:
    /// `place` if the result is wanted there.
    pub(super) fn argument_in_place(
        &mut self,
        arguments: &[&TypedExpr],
        eval_order: &[usize],
        index: usize,
        place: Option<&Slot>,
        owned_args: &mut OwnedCallArgs,
    ) -> String {
        let argument = arguments[index];
        // The local that has given the slot `place` may be in use until the call has returned,
        // and a jump in a later argument may write into the result slot before dropping this one.
        let later_jump = eval_order
            .iter()
            .position(|other| *other == index)
            .is_none_or(|step| {
                eval_order[step + 1..]
                    .iter()
                    .any(|later| Self::expr_contains_jump(arguments[*later]))
            });
        let free = place.filter(|place| !place.given && !later_jump);
        if let Some(slot) = self.lent_slot(arguments, eval_order, index)
            && free.is_none_or(|place| {
                place.name == slot || self.spot(&place.name) == self.spot(&slot)
            })
            && (!self.meeting_slots.contains(&slot)
                || place.is_some_and(|place| {
                    place.name == slot || self.spot(&place.name) == self.spot(&slot)
                }))
        {
            self.leave_in_slot(argument, &slot);
            return slot;
        }
        let ty = &argument.ty;
        let slot = if let Some(place) = free {
            place.name.clone()
        } else if self.stays_in_slot(ty)
            && matches!(
                argument.kind,
                TypedExprKind::Block { .. } | TypedExprKind::If { .. } | TypedExprKind::Match(_)
            )
        {
            let (slot, _) = self.meet_in_slot(argument, false, None);
            self.own_until_call(owned_args, &slot, ty);
            return slot;
        } else {
            let slot = self.made_slot(ty);
            owned_args.made.push(slot.clone());
            slot
        };
        self.store(
            argument,
            &mut Storage::Whole(Slot::new(slot.clone())),
            false,
        );
        self.own_until_call(owned_args, &slot, ty);
        slot
    }

    /// A slot for a value of type `ty` on its way through a call.
    fn made_slot(&mut self, ty: &Type) -> String {
        let slot = self.slot_aligned(ty, storage_layout(ty, self.module).1);
        self.emit_lifetime_start_unsized(&slot);
        slot
    }

    /// Calls the internal `fastcc` function `id` (`@tz.fn.*` / `@tz.specialized.*`) by the name
    /// `symbol`, with `args` as `pass_values` writes them. Its first `lent` parameters stay the
    /// caller's. The result is written to `dest_sret` if there is one, for which this returns
    /// `String::new()`, and is an SSA value otherwise.
    pub(super) fn emit_fastcc_call(
        &mut self,
        id: usize,
        lent: usize,
        symbol: &str,
        args: &[String],
        dest_sret: Option<&str>,
    ) -> String {
        let result = &self.module.functions[id].signature.result;
        if !symbol.starts_with("@tz.specialized.") && self.globals.tail_scratch.has_function(id) {
            debug_assert!(self.globals.convention(self.module, id, lent).is_none());
            let mut adapted = Vec::with_capacity(args.len() + 2);
            for (index, arg) in args.iter().enumerate() {
                if let Some(spec) = self.globals.tail_scratch.scalar_param(id, index).cloned() {
                    let ptr = arg
                        .strip_prefix("ptr ")
                        .expect("scalarized promoted param passed by pointer to emit_fastcc_call");
                    let param_ty = self.module.functions[id].signature.parameters[index].clone();
                    for (slot_idx, scalar_ty) in spec.slot_tys.iter().enumerate() {
                        if let Some(path) = spec.paths.get(slot_idx) {
                            let loaded =
                                self.load_record_field_path(&param_ty, ptr, path, scalar_ty);
                            adapted.push(format!("{scalar_ty} {loaded}"));
                        } else {
                            adapted.push(format!(
                                "{scalar_ty} {}",
                                tail_scratch::zero_scalar_literal(scalar_ty)
                            ));
                        }
                    }
                } else {
                    adapted.push(arg.clone());
                }
            }
            let scratch = self.globals.tail_scratch.scratch_bytes(id).map(|bytes| {
                let buf = self.fresh();
                self.allocas
                    .push(format!("{buf} = alloca [{bytes} x i8], align 16"));
                self.emit_lifetime_start_unsized(&buf);
                adapted.push(format!("ptr {buf}"));
                buf
            });
            let out = self.emit_returning_call(result, symbol, &adapted, dest_sret);
            if let Some(buf) = scratch {
                self.emit_lifetime_end_unsized(&buf);
            }
            return out;
        }
        let Some(convention) = self.globals.convention(self.module, id, lent) else {
            return self.emit_returning_call(result, symbol, args, dest_sret);
        };
        if let Some((ur, param_idx)) = convention.union_return() {
            let result = result.clone();
            let (arg_slot, rest_val) = self.call_union_raw(&convention, param_idx, symbol, args);
            return self.deliver_union(ur, &result, arg_slot, false, &rest_val, dest_sret);
        }
        let places = self.places_for(&convention, result, dest_sret);
        let parts = self.call_parts(&convention, result, symbol, args, &places);
        self.deliver(&convention, result, parts, &places)
    }

    /// Calls the function of `call`, which returns by `convention`, for its whole value, as
    /// `emit_fastcc_call` gives it.
    pub(super) fn call_for_value(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        callbacks: Vec<(CallbackSlot, ClosureTarget)>,
        convention: &Convention,
        dest_sret: Option<&str>,
    ) -> String {
        let result = self.module.functions[call.function]
            .signature
            .result
            .clone();
        if let Some((ur, _)) = convention.union_return() {
            let payload_place =
                dest_sret.map(|dest| self.union_payload_slot(&result, dest, ur.ok_case));
            let (arg_slot, staged, rest_val) = self.call_direct_union_with_callbacks(
                call,
                callbacks,
                convention,
                payload_place.as_ref(),
            );
            return self.deliver_union(ur, &result, arg_slot, staged, &rest_val, dest_sret);
        }
        let places = self.places_for(convention, &result, dest_sret);
        let parts = self.call_with_callbacks(call, callbacks, convention, &places);
        self.deliver(convention, &result, parts, &places)
    }

    /// PM38 (FP-F02): returns the payload slot for `ok_case` inside union `dest`, recording its
    /// `Spot` so `argument_in_place` and `materialize_union_into` recognize aliased payload GEPs
    /// and never emit redundant or overlapping `llvm.memcpy` calls.
    fn union_payload_slot(&mut self, union_ty: &Type, dest: &str, ok_case: usize) -> Slot {
        let ptr = self.payload_pointer_for_case(union_ty, dest, ok_case);
        self.part_spots.insert(
            ptr.clone(),
            self.spot(dest).inside(drop_plan::PAYLOAD + ok_case),
        );
        Slot::new(ptr)
    }

    /// PM38 (FP-F02): calls a union-convention symbol and returns `(arg_slot, rest_val)`.
    fn call_union_raw(
        &mut self,
        convention: &Convention,
        param_idx: usize,
        symbol: &str,
        args: &[String],
    ) -> (String, String) {
        let arg_slot = args[param_idx]
            .strip_prefix("ptr ")
            .expect("union_return parameter is passed by pointer")
            .to_owned();
        let rest_ty = convention
            .rest()
            .expect("union_return always returns tag/error rest");
        let rest_val = self.emit_returning_call(rest_ty, symbol, args, None);
        (arg_slot, rest_val)
    }

    /// PM38 (FP-F02): calls a direct union-convention function, returning
    /// `(arg_slot, staged, rest_val)`.
    pub(super) fn call_direct_union_raw(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        convention: &Convention,
        payload_place: Option<&Slot>,
    ) -> (String, bool, String) {
        let callbacks = self.collect_specialized_callbacks(call);
        self.call_direct_union_with_callbacks(call, callbacks, convention, payload_place)
    }

    fn call_direct_union_with_callbacks(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        callbacks: Vec<(CallbackSlot, ClosureTarget)>,
        convention: &Convention,
        payload_place: Option<&Slot>,
    ) -> (String, bool, String) {
        let (_, param_idx) = convention
            .union_return()
            .expect("expected union_return convention");
        let places = [payload_place.cloned()];
        let prepared = self.prepare_direct_call(call, callbacks, Some(convention), &places);
        let (arg_slot, rest_val) =
            self.call_union_raw(convention, param_idx, &prepared.symbol, &prepared.values);
        let staged = prepared.owned_args.made.contains(&arg_slot);
        self.finish_direct_call(prepared);
        (arg_slot, staged, rest_val)
    }

    /// PM38 (FP-F02): writes a union-convention call's result into `dest_sret` (or returns it as
    /// an SSA value when `dest_sret` is `None`).
    fn deliver_union(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        arg_slot: String,
        staged: bool,
        rest_val: &str,
        dest_sret: Option<&str>,
    ) -> String {
        if let Some(dest) = dest_sret {
            self.materialize_union_into(ur, result_ty, &arg_slot, staged, rest_val, dest);
            return String::new();
        }
        let align = storage_layout(result_ty, self.module).1;
        let tmp = self.slot_aligned(result_ty, align);
        self.emit_lifetime_start_unsized(&tmp);
        self.materialize_union_into(ur, result_ty, &arg_slot, staged, rest_val, &tmp);
        let value = self.value(format!("load {}, ptr {tmp}", self.ty(result_ty)));
        self.emit_lifetime_end_unsized(&tmp);
        value
    }

    /// PM38 (FP-F02): branches on `rest_val` from a union-convention call and writes the resulting
    /// union into `dest` without copying `arg_slot` when it already occupies `dest`'s payload spot.
    pub(super) fn materialize_union_into(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        arg_slot: &str,
        staged: bool,
        rest_val: &str,
        dest: &str,
    ) {
        let is_ok = self.union_rest_is_ok(ur, rest_val);
        let ok_bb = self.label();
        let err_bb = self.label();
        let done_bb = self.label();
        self.branch(&is_ok, &ok_bb, &err_bb);

        self.begin(&ok_bb);
        let dest_payload = self.payload_pointer_for_case(result_ty, dest, ur.ok_case);
        let already_there = arg_slot == dest_payload
            || self.spot(arg_slot) == self.spot(dest).inside(drop_plan::PAYLOAD + ur.ok_case);
        if !already_there {
            self.copy_slot_bytes(&ur.payload_ty, &dest_payload, arg_slot);
        }
        if !matches!(self.union_layout(result_ty), UnionLayout::Niche { .. }) {
            self.store_tag(result_ty, ur.ok_case, dest);
        }
        self.jump(&done_bb);

        self.begin(&err_bb);
        self.store_union_non_ok(ur, result_ty, rest_val, dest);
        self.jump(&done_bb);

        self.begin(&done_bb);
        if staged {
            self.emit_lifetime_end_unsized(arg_slot);
        }
        self.moved_slots.remove(dest);
    }

    /// PM38 (FP-F02): writes ONLY the tag (on `ok_case`) or error payload + tag (on non-`ok_case`)
    /// into `subject_slot`, leaving the `ok_case` payload untouched in `arg_slot` for zero-copy
    /// `match` subject splitting (`res_rec`, `opt_rec`).
    pub(super) fn split_union_tag_into(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        rest_val: &str,
        subject_slot: &str,
    ) {
        let is_ok = self.union_rest_is_ok(ur, rest_val);
        let ok_bb = self.label();
        let err_bb = self.label();
        let done_bb = self.label();
        self.branch(&is_ok, &ok_bb, &err_bb);

        self.begin(&ok_bb);
        if matches!(self.union_layout(result_ty), UnionLayout::Niche { .. }) {
            self.store_niche_tag(result_ty, ur.ok_case, subject_slot);
        } else {
            self.store_tag(result_ty, ur.ok_case, subject_slot);
        }
        self.jump(&done_bb);

        self.begin(&err_bb);
        self.store_union_non_ok_tag_only(ur, result_ty, rest_val, subject_slot);
        self.jump(&done_bb);

        self.begin(&done_bb);
        self.moved_slots.remove(subject_slot);
    }

    fn union_rest_is_ok(&mut self, ur: &UnionReturn, rest_val: &str) -> String {
        if let Some((_, err_ty)) = &ur.err_payload {
            let rest_ty = self.ty(&Type::Tuple(vec![Type::Bool, err_ty.clone()]));
            self.value(format!("extractvalue {rest_ty} {rest_val}, 0"))
        } else {
            self.value(format!("icmp eq i32 {rest_val}, {}", ur.ok_case))
        }
    }

    fn store_union_non_ok(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        rest_val: &str,
        dest: &str,
    ) {
        self.store_union_non_ok_inner(ur, result_ty, rest_val, dest, false);
    }

    fn store_union_non_ok_tag_only(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        rest_val: &str,
        dest: &str,
    ) {
        self.store_union_non_ok_inner(ur, result_ty, rest_val, dest, true);
    }

    fn store_union_non_ok_inner(
        &mut self,
        ur: &UnionReturn,
        result_ty: &Type,
        rest_val: &str,
        dest: &str,
        tag_only: bool,
    ) {
        if let Some((err_case, err_ty)) = &ur.err_payload {
            let rest_ty = self.ty(&Type::Tuple(vec![Type::Bool, err_ty.clone()]));
            let err_val = self.value(format!("extractvalue {rest_ty} {rest_val}, 1"));
            let err_ptr = self.payload_pointer_for_case(result_ty, dest, *err_case);
            self.instruction(format!(
                "store {} {err_val}, ptr {err_ptr}",
                self.ty(err_ty)
            ));
            self.store_tag(result_ty, *err_case, dest);
            return;
        }
        let Type::Union(union_id, type_args) = result_ty else {
            unreachable!("union_return always has Union result");
        };
        let cases = self.module.types().union_payloads(*union_id, type_args);
        let nullary_cases: Vec<usize> = (0..cases.len()).filter(|&c| c != ur.ok_case).collect();
        if let [only_case] = nullary_cases.as_slice() {
            if matches!(self.union_layout(result_ty), UnionLayout::Niche { .. }) {
                if tag_only {
                    self.store_niche_tag(result_ty, *only_case, dest);
                } else {
                    let none_val = self.construct_value(result_ty, *only_case, None);
                    self.instruction(format!(
                        "store {} {none_val}, ptr {dest}",
                        self.ty(result_ty)
                    ));
                }
            } else {
                self.store_tag(result_ty, *only_case, dest);
            }
            return;
        }
        // Multiple nullary cases: dispatch on the returned i32 case tag.
        let done = self.label();
        let default = self.label();
        let labels: Vec<String> = nullary_cases.iter().map(|_| self.label()).collect();
        self.instruction(format!("switch i32 {rest_val}, label %{default} ["));
        for (&case_id, label) in nullary_cases.iter().zip(&labels) {
            self.instruction(format!("  i32 {case_id}, label %{label}"));
        }
        self.instruction("]");
        for (&case_id, label) in nullary_cases.iter().zip(&labels) {
            self.begin(label);
            if matches!(self.union_layout(result_ty), UnionLayout::Niche { .. }) {
                if tag_only {
                    self.store_niche_tag(result_ty, case_id, dest);
                } else {
                    let val = self.construct_value(result_ty, case_id, None);
                    self.instruction(format!("store {} {val}, ptr {dest}", self.ty(result_ty)));
                }
            } else {
                self.store_tag(result_ty, case_id, dest);
            }
            self.jump(&done);
        }
        self.begin(&default);
        self.instruction("unreachable");
        self.begin(&done);
    }

    /// PM38 (FP-F01/FP-F02): evaluates arguments and captures for a borrowed closure call returning
    /// by `Convention`, returning `(borrowed_call, passed_args, made_slots, temp_base)`.
    fn eval_borrowed_convention_call(
        &mut self,
        call: &BorrowedConventionCall<'_>,
        symbol: String,
        places: &[Option<Slot>],
    ) -> (BorrowedCall, Vec<String>, Vec<String>, Vec<String>, usize) {
        let params = self.module.functions[call.target.function]
            .signature
            .parameters
            .clone();
        let bound = call.target.bound;
        let temporary_base = self.temporaries.len();
        let mut staged_drops: Vec<(usize, String)> = Vec::new();
        let mut staged_lifetimes: Vec<String> = Vec::new();
        let mut made_slots: Vec<String> = Vec::new();
        let mut arg_values = vec![String::new(); call.arguments.len()];
        let mut step_start = 0;

        let eval_one = |this: &mut Self,
                        idx: usize,
                        staged_drops: &mut Vec<(usize, String)>,
                        staged_lifetimes: &mut Vec<String>,
                        made_slots: &mut Vec<String>|
         -> String {
            let arg = call.arguments[idx];
            let param_ty = &params[bound + idx];
            if let Some(part) = call.convention.part_in(bound + idx) {
                let mut owned_args = OwnedCallArgs::default();
                let scope_idx = this.scopes.len() - 1;
                let before = this.scopes[scope_idx].len();
                let slot = this.argument_in_place(
                    &call.arguments,
                    &call.eval_order,
                    idx,
                    places.get(part).and_then(Option::as_ref),
                    &mut owned_args,
                );
                for entry in &this.scopes[scope_idx][before..] {
                    staged_drops.push((scope_idx, entry.slot.clone()));
                }
                made_slots.extend(owned_args.made);
                format!("ptr {slot}")
            } else if let Some(promoted) = facts::promoted_param(param_ty, this.module) {
                match promoted {
                    facts::PromotedParam::ReadOnlyByVal { align, .. } => {
                        let val = this.expression(arg);
                        let slot = this.slot_aligned(param_ty, align);
                        this.emit_lifetime_start_unsized(&slot);
                        this.instruction(format!("store {} {val}, ptr {slot}", this.ty(param_ty)));
                        this.forget_temporary(&val);
                        staged_lifetimes.push(slot.clone());
                        format!("ptr {slot}")
                    }
                    facts::PromotedParam::OwnedMove { align, .. } => {
                        if let Some(slot) = this.lent_slot(&call.arguments, &call.eval_order, idx)
                            && !this.meeting_slots.contains(&slot)
                        {
                            this.leave_in_slot(arg, &slot);
                            format!("ptr {slot}")
                        } else {
                            let slot = this.slot_aligned(param_ty, align);
                            this.emit_lifetime_start_unsized(&slot);
                            this.store(arg, &mut Storage::Whole(Slot::new(slot.clone())), false);
                            if param_ty.needs_drop(&this.module.types()) {
                                let scope_idx = this.scopes.len() - 1;
                                let made_after = this.temporaries.len();
                                this.scopes[scope_idx]
                                    .push(drop_plan::Owned::staged(&slot, param_ty, made_after));
                                staged_drops.push((scope_idx, slot.clone()));
                            }
                            staged_lifetimes.push(slot.clone());
                            format!("ptr {slot}")
                        }
                    }
                }
            } else {
                let val = this.expression(arg);
                format!("{} {val}", this.ty(param_ty))
            }
        };

        if call.first_before_callee && !call.eval_order.is_empty() {
            let idx = call.eval_order[0];
            arg_values[idx] = eval_one(
                self,
                idx,
                &mut staged_drops,
                &mut staged_lifetimes,
                &mut made_slots,
            );
            step_start = 1;
        }
        let later: Vec<&TypedExpr> = call.eval_order[step_start..]
            .iter()
            .map(|&idx| call.arguments[idx])
            .collect();
        let borrowed = self.materialize_borrowed_call(call.callee, call.target, symbol, &later);
        for &idx in &call.eval_order[step_start..] {
            arg_values[idx] = eval_one(
                self,
                idx,
                &mut staged_drops,
                &mut staged_lifetimes,
                &mut made_slots,
            );
        }
        let mut passed = Vec::with_capacity(params.len());
        for (value, ty) in borrowed.captures.iter().zip(&params[..bound]) {
            if facts::promoted_param(ty, self.module).is_some() {
                let slot = self.spill(ty, value);
                passed.push(format!("ptr {slot}"));
            } else {
                passed.push(format!("{} {value}", self.ty(ty)));
            }
        }
        passed.extend(arg_values);
        for (scope_idx, slot) in staged_drops.iter().rev() {
            if let Some(pos) = self.scopes[*scope_idx]
                .iter()
                .rposition(|owned| &owned.slot == slot)
            {
                self.scopes[*scope_idx].remove(pos);
            }
        }
        (
            borrowed,
            passed,
            staged_lifetimes,
            made_slots,
            temporary_base,
        )
    }

    /// PM38 (FP-F01): invokes a borrowed closure call returning by a non-union [`Convention`],
    /// leaving parts directly in `places`.
    pub(super) fn call_borrowed_for_parts(
        &mut self,
        call: &BorrowedConventionCall<'_>,
        symbol: String,
        places: &[Option<Slot>],
    ) -> Vec<Held> {
        let (borrowed, passed, staged_lifetimes, made_slots, temporary_base) =
            self.eval_borrowed_convention_call(call, symbol, places);
        let result = self.module.functions[call.target.function]
            .signature
            .result
            .clone();
        let mut parts =
            self.call_parts(&call.convention, &result, &borrowed.symbol, &passed, places);
        for part in &mut parts {
            if let Held::Slot { name, staged } = part {
                *staged |= made_slots.contains(name);
            }
        }
        for slot in staged_lifetimes.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
        self.finish_borrowed_call(&borrowed);
        self.temporaries.truncate(temporary_base);
        self.store_parts_in(&call.convention, &result, parts, places)
    }

    /// PM38 (FP-F02): invokes a borrowed closure call returning by `union_return`, returning
    /// `(arg_slot, staged, rest_val)`.
    pub(super) fn call_borrowed_union_raw(
        &mut self,
        call: &BorrowedConventionCall<'_>,
        symbol: String,
        payload_place: Option<&Slot>,
    ) -> (String, bool, String) {
        let (_, param_idx) = call
            .convention
            .union_return()
            .expect("expected union_return convention");
        let places = [payload_place.cloned()];
        let (borrowed, passed, staged_lifetimes, made_slots, temporary_base) =
            self.eval_borrowed_convention_call(call, symbol, &places);
        let (arg_slot, rest_val) =
            self.call_union_raw(&call.convention, param_idx, &borrowed.symbol, &passed);
        let staged = made_slots.contains(&arg_slot);
        for slot in staged_lifetimes.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
        self.finish_borrowed_call(&borrowed);
        self.temporaries.truncate(temporary_base);
        (arg_slot, staged, rest_val)
    }

    /// The places of the parts of a value of type `result` in the storage `dest`; none of them if there
    /// is no such storage.
    fn places_for(
        &mut self,
        convention: &Convention,
        result: &Type,
        dest: Option<&str>,
    ) -> Vec<Option<Slot>> {
        dest.map_or_else(Vec::new, |dest| {
            self.places_in(convention, result, &Slot::new(dest.to_owned()))
        })
    }

    /// The whole value of `parts`, which are at their `places` if there are any.
    fn deliver(
        &mut self,
        convention: &Convention,
        result: &Type,
        parts: Vec<Held>,
        places: &[Option<Slot>],
    ) -> String {
        if places.is_empty() {
            return self.join_parts(convention, result, parts);
        }
        self.store_parts_in(convention, result, parts, places);
        String::new()
    }

    /// Calls `symbol`, which returns by `convention`, and gives the parts of its result. A part for
    /// which the caller makes storage goes to its place if it has one of `places`.
    fn call_parts(
        &mut self,
        convention: &Convention,
        result: &Type,
        symbol: &str,
        args: &[String],
        places: &[Option<Slot>],
    ) -> Vec<Held> {
        let types = convention.types(result);
        let mut passed = Vec::new();
        let mut parts: Vec<Option<Held>> = Vec::with_capacity(types.len());
        for (index, (part, ty)) in convention.parts.iter().zip(types).enumerate() {
            parts.push(match part {
                Part::Parameter(parameter) => Some(Held::slot(
                    args[*parameter]
                        .strip_prefix("ptr ")
                        .expect("a parameter that comes back is passed by pointer")
                        .to_owned(),
                )),
                Part::Storage => {
                    let place = places.get(index).and_then(Option::as_ref);
                    let held = match place.filter(|place| !place.given) {
                        Some(place) => Held::slot(place.name.clone()),
                        None => Held::Slot {
                            name: self.made_slot(ty),
                            staged: true,
                        },
                    };
                    if let Held::Slot { name, .. } = &held {
                        passed.push(format!("ptr {name}"));
                    }
                    Some(held)
                }
                Part::Value => None,
            });
        }
        passed.extend(args.iter().cloned());
        let mut rest = match convention.rest() {
            Some(rest) => {
                let count = parts.iter().filter(|part| part.is_none()).count();
                self.call_for_rest(rest, count, symbol, &passed)
            }
            None => {
                let passed = passed.join(", ");
                self.instruction(format!("call fastcc void {symbol}({passed})"));
                Vec::new()
            }
        }
        .into_iter();
        parts
            .into_iter()
            .map(|part| part.unwrap_or_else(|| rest.next().expect("the call returns the others")))
            .collect()
    }

    /// Calls `symbol`, which returns `rest`, the last `count` parts of its result.
    fn call_for_rest(
        &mut self,
        rest: &Type,
        count: usize,
        symbol: &str,
        args: &[String],
    ) -> Vec<Held> {
        let ty = self.ty(rest);
        if let Some((_, align)) = facts::uses_sret_return(rest, self.module) {
            let slot = self.slot_aligned(rest, align);
            self.emit_returning_call(rest, symbol, args, Some(&slot));
            if count == 1 {
                return vec![Held::slot(slot)];
            }
            return (0..count)
                .map(|index| {
                    Held::slot(self.value(format!(
                        "getelementptr inbounds {ty}, ptr {slot}, i32 0, i32 {index}"
                    )))
                })
                .collect();
        }
        let value = self.emit_returning_call(rest, symbol, args, None);
        if count == 1 {
            return vec![Held::Value(value)];
        }
        (0..count)
            .map(|index| Held::Value(self.value(format!("extractvalue {ty} {value}, {index}"))))
            .collect()
    }

    /// Calls the function of `call`, which returns by `convention`, and gives the parts of its result.
    /// Those that have one of `places` are left there.
    pub(super) fn call_for_parts(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        convention: &Convention,
        places: &[Option<Slot>],
    ) -> Vec<Held> {
        let callbacks = self.collect_specialized_callbacks(call);
        let parts = self.call_with_callbacks(call, callbacks, convention, places);
        let result = &self.module.functions[call.function].signature.result;
        self.store_parts_in(convention, result, parts, places)
    }

    fn call_with_callbacks(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        callbacks: Vec<(CallbackSlot, ClosureTarget)>,
        convention: &Convention,
        places: &[Option<Slot>],
    ) -> Vec<Held> {
        let prepared = self.prepare_direct_call(call, callbacks, Some(convention), places);
        let result = &self.module.functions[call.function].signature.result;
        let (symbol, values) = (&prepared.symbol, &prepared.values);
        let mut parts = self.call_parts(convention, result, symbol, values, places);
        for part in &mut parts {
            if let Held::Slot { name, staged } = part {
                *staged |= prepared.owned_args.made.contains(name);
            }
        }
        self.finish_direct_call(prepared);
        parts
    }

    /// Calls the function of `call`, which returns by `convention`, for its whole value in `slot`.
    pub(super) fn call_into(
        &mut self,
        call: &SaturatedDirectCall<'_>,
        convention: &Convention,
        slot: &Slot,
    ) {
        let result = self.module.functions[call.function]
            .signature
            .result
            .clone();
        if let Some((ur, _)) = convention.union_return() {
            let payload_place =
                (!slot.given).then(|| self.union_payload_slot(&result, &slot.name, ur.ok_case));
            let (arg_slot, staged, rest_val) =
                self.call_direct_union_raw(call, convention, payload_place.as_ref());
            self.materialize_union_into(ur, &result, &arg_slot, staged, &rest_val, &slot.name);
            return;
        }
        let places = self.places_in(convention, &result, slot);
        self.call_for_parts(call, convention, &places);
    }

    /// PM38 (FP-F01/FP-F02): calls a borrowed closure call returning by `convention` into `slot`.
    pub(super) fn call_borrowed_into(
        &mut self,
        call: &BorrowedConventionCall<'_>,
        symbol: String,
        slot: &Slot,
    ) {
        let result = self.module.functions[call.target.function]
            .signature
            .result
            .clone();
        if let Some((ur, _)) = call.convention.union_return() {
            let payload_place =
                (!slot.given).then(|| self.union_payload_slot(&result, &slot.name, ur.ok_case));
            let (arg_slot, staged, rest_val) =
                self.call_borrowed_union_raw(call, symbol, payload_place.as_ref());
            self.materialize_union_into(ur, &result, &arg_slot, staged, &rest_val, &slot.name);
            return;
        }
        let places = self.places_in(&call.convention, &result, slot);
        self.call_borrowed_for_parts(call, symbol, &places);
    }

    /// Writes the `parts` of a value of type `result` that have one of `places` there, and gives where
    /// all of them are then.
    fn store_parts_in(
        &mut self,
        convention: &Convention,
        result: &Type,
        parts: Vec<Held>,
        places: &[Option<Slot>],
    ) -> Vec<Held> {
        let places = places.iter().map(Option::as_ref);
        parts
            .into_iter()
            .zip(convention.types(result))
            .zip(places.chain(std::iter::repeat(None)))
            .map(|((part, ty), place)| match place {
                Some(place) => {
                    self.store_held(ty, part, &place.name);
                    Held::slot(place.name.clone())
                }
                None => part,
            })
            .collect()
    }

    /// The places of the parts of a value of type `result` in the storage `dest`.
    fn places_in(
        &mut self,
        convention: &Convention,
        result: &Type,
        dest: &Slot,
    ) -> Vec<Option<Slot>> {
        if !convention.by_element {
            return vec![Some(dest.clone())];
        }
        let tuple = self.ty(result);
        (0..convention.parts.len())
            .map(|index| {
                let name = self.value(format!(
                    "getelementptr inbounds {tuple}, ptr {}, i32 0, i32 {index}",
                    dest.name
                ));
                Some(Slot { name, ..*dest })
            })
            .collect()
    }

    /// The value of type `result` whose parts are `parts`.
    fn join_parts(&mut self, convention: &Convention, result: &Type, parts: Vec<Held>) -> String {
        if !convention.by_element {
            let [part] = <[Held; 1]>::try_from(parts).expect("one part is the whole value");
            return self.take_held(result, part);
        }
        self.join(result, parts.into_iter().zip(convention.types(result)))
    }

    /// The tuple of type `tuple` with the `elements`.
    fn join<'t>(
        &mut self,
        tuple: &Type,
        elements: impl Iterator<Item = (Held, &'t Type)>,
    ) -> String {
        let tuple = self.ty(tuple);
        let mut value = "zeroinitializer".to_owned();
        for (index, (element, ty)) in elements.enumerate() {
            let element = self.take_held(ty, element);
            value = self.value(format!(
                "insertvalue {tuple} {value}, {} {element}, {index}",
                self.ty(ty)
            ));
        }
        value
    }

    /// The value of type `ty` that `held` has, which leaves its slot.
    fn take_held(&mut self, ty: &Type, held: Held) -> String {
        match held {
            Held::Value(value) => value,
            Held::Slot { name, staged } => {
                let value = self.value(format!("load {}, ptr {name}", self.ty(ty)));
                if staged {
                    self.emit_lifetime_end_unsized(&name);
                }
                value
            }
            Held::There | Held::Fields(_) | Held::Payload(..) => {
                unreachable!("only a value with a place is held in parts")
            }
        }
    }

    /// Writes the value of type `ty` that `held` has to `place`, unless it is there.
    pub(super) fn store_held(&mut self, ty: &Type, held: Held, place: &str) {
        match held {
            Held::Value(value) => {
                self.store_preserving_padding(ty, &value, place);
                self.forget_temporary(&value);
            }
            Held::Slot { name, .. } if name == place => {}
            Held::Slot { name, staged } => {
                self.copy_slot_bytes(ty, place, &name);
                if staged {
                    self.emit_lifetime_end_unsized(&name);
                }
            }
            Held::There => {}
            Held::Fields(fields) => {
                let aggregate = self.ty(ty);
                for (index, field, held) in fields {
                    if matches!(held, Held::There) {
                        continue;
                    }
                    let indices = self.record_gep_indices(ty, index);
                    let pointer = self.value(format!(
                        "getelementptr inbounds {aggregate}, ptr {place}, {indices}"
                    ));
                    self.store_held(&field, held, &pointer);
                }
                self.store_live_flag(ty, place);
            }
            Held::Payload(case_id, payload, held) => {
                if !matches!(*held, Held::There) {
                    let area = self.payload_pointer_for_case(ty, place, case_id);
                    self.store_held(&payload, *held, &area);
                }
                self.store_tag(ty, case_id, place);
            }
        }
        self.moved_slots.remove(place);
    }

    /// Loads what `held` has in the storage of `slots`, so that nothing is lost when they are written.
    fn load_from(&mut self, slots: &[String], ty: &Type, held: Held) -> Held {
        match held {
            Held::Slot { ref name, .. } if slots.contains(&self.spot(name).slot) => {
                Held::Value(self.take_held(ty, held))
            }
            Held::Fields(fields) => Held::Fields(
                fields
                    .into_iter()
                    .map(|(index, field, held)| {
                        let held = self.load_from(slots, &field, held);
                        (index, field, held)
                    })
                    .collect(),
            ),
            Held::Payload(case_id, payload, held) => {
                let held = self.load_from(slots, &payload, *held);
                Held::Payload(case_id, payload, Box::new(held))
            }
            held => held,
        }
    }

    /// Where `pointer`, the slot of a local or a part of one, points.
    pub(super) fn spot(&self, pointer: &str) -> Spot {
        self.part_spots
            .get(pointer)
            .cloned()
            .unwrap_or_else(|| Spot::whole(pointer.to_owned()))
    }

    /// Returns the value of the tail position `expression` by `convention`.
    pub(super) fn tail_by_convention(&mut self, convention: &Convention, expression: &TypedExpr) {
        if let Some((ur, param_idx)) = convention.union_return() {
            self.return_union_expr(convention, ur, param_idx, expression, Self::drop_all);
            return;
        }
        let parts = self.returned_parts(convention, expression);
        self.return_parts(convention, parts, Self::drop_all);
    }

    /// `return expression` by `convention`.
    pub(super) fn early_return_by_convention(
        &mut self,
        convention: &Convention,
        expression: &TypedExpr,
    ) {
        if let Some((ur, param_idx)) = convention.union_return() {
            let exit = Some(Exit::Jump(last_use::key(self.current_span)));
            let base = self.temporaries.len();
            self.with_temp_scope(|this| {
                this.return_union_expr(convention, ur, param_idx, expression, |this| {
                    this.drop_on_jump(0, 0, exit);
                });
            });
            self.temporaries.truncate(base);
            let dead = self.label();
            self.begin(&dead);
            return;
        }
        let base = self.temporaries.len();
        let parts = self.with_temp_scope(|this| this.returned_parts(convention, expression));
        self.temporaries.truncate(base);
        let exit = Some(Exit::Jump(last_use::key(self.current_span)));
        self.return_parts(convention, parts, |this| this.drop_on_jump(0, 0, exit));
        let dead = self.label();
        self.begin(&dead);
    }

    /// Returns the whole value `value` by `convention`, without any drop.
    pub(super) fn return_value_by_convention(&mut self, convention: &Convention, value: &str) {
        if let Some((ur, param_idx)) = convention.union_return() {
            self.return_union_value(convention, ur, param_idx, value, |_| {});
            return;
        }
        let parts = self.split_value(convention, value);
        self.return_parts(convention, parts, |_| {});
    }

    /// PM38 (FP-F02): emits a union-convention return for `expression`, leaving `ok_case` payload
    /// in `%arg{param_idx}` and dropping `%arg{param_idx}` on non-`ok_case` paths.
    fn return_union_expr(
        &mut self,
        convention: &Convention,
        ur: &UnionReturn,
        param_idx: usize,
        expression: &TypedExpr,
        leave: impl FnOnce(&mut Self),
    ) {
        let home = Self::lent_storage(param_idx);
        let rest_ty = convention
            .rest()
            .expect("union_return always has a rest return type")
            .clone();
        let rest_llvm = self.ty(&rest_ty);

        // Fast path 1: direct union constructor (`Result.Ok x`, `Result.Error e`, `Maybe.Some x`, `Maybe.None`).
        if let TypedExprKind::Construct {
            case_id, payload, ..
        } = &expression.kind
        {
            if *case_id == ur.ok_case {
                let payload_expr = payload
                    .as_deref()
                    .expect("ok_case of union_return always has a payload");
                let held = if self.try_targets.is_empty() && self.stays_in_slot(&payload_expr.ty) {
                    self.hold(payload_expr, &Spot::whole(home.clone()))
                } else {
                    Held::Value(self.expression(payload_expr))
                };
                let held = match held {
                    Held::Slot { ref name, .. } if *name == home => Held::There,
                    other => self.load_from(std::slice::from_ref(&home), &ur.payload_ty, other),
                };
                leave(self);
                self.store_held(&ur.payload_ty, held, &home);
                let ok_ret = self.union_ok_return_value(ur, &rest_llvm);
                self.instruction(format!("ret {rest_llvm} {ok_ret}"));
                return;
            }
            if let Some((err_case, err_ty)) = &ur.err_payload {
                debug_assert_eq!(*case_id, *err_case);
                let err_expr = payload
                    .as_deref()
                    .expect("err_case of union_return always has a payload");
                let err_val = self.expression(err_expr);
                self.forget_temporary(&err_val);
                leave(self);
                let err_llvm = self.ty(err_ty);
                let v0 = self.value(format!(
                    "insertvalue {rest_llvm} zeroinitializer, i1 false, 0"
                ));
                let v1 = self.value(format!(
                    "insertvalue {rest_llvm} {v0}, {err_llvm} {err_val}, 1"
                ));
                self.instruction(format!("ret {rest_llvm} {v1}"));
                return;
            }
            leave(self);
            self.instruction(format!("ret i32 {case_id}"));
            return;
        }

        // Fast path 2: tail call to another function with the exact same `union_return`.
        if self.try_targets.is_empty() {
            if let Some((call, callee_conv)) = self.call_by_convention(expression)
                && callee_conv.union_return.as_ref() == Some(ur)
            {
                let (arg_slot, staged, rest_val) =
                    self.call_direct_union_raw(&call, &callee_conv, None);
                self.finish_union_forward_return(
                    ur, &home, &arg_slot, staged, &rest_llvm, &rest_val, leave,
                );
                return;
            }
            if let Some(call) = self.borrowed_call_by_convention(expression, false)
                && call.convention.union_return.as_ref() == Some(ur)
                && let Some(symbol) = self.reserve_borrowed_symbol_inplace(call.target)
            {
                let (arg_slot, staged, rest_val) =
                    self.call_borrowed_union_raw(&call, symbol, None);
                self.finish_union_forward_return(
                    ur, &home, &arg_slot, staged, &rest_llvm, &rest_val, leave,
                );
                return;
            }
        }

        // General fallback: evaluate the union expression, drop locals, then unpack into `home` / `rest`.
        let value = self.expression(expression);
        self.forget_temporary(&value);
        self.return_union_value(convention, ur, param_idx, &value, leave);
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_union_forward_return(
        &mut self,
        ur: &UnionReturn,
        home: &str,
        arg_slot: &str,
        staged: bool,
        rest_llvm: &str,
        rest_val: &str,
        leave: impl FnOnce(&mut Self),
    ) {
        if arg_slot == home {
            leave(self);
            self.instruction(format!("ret {rest_llvm} {rest_val}"));
            return;
        }
        leave(self);
        let is_ok = self.union_rest_is_ok(ur, rest_val);
        let ok_bb = self.label();
        let done_bb = self.label();
        self.branch(&is_ok, &ok_bb, &done_bb);
        self.begin(&ok_bb);
        self.copy_slot_bytes(&ur.payload_ty, home, arg_slot);
        self.jump(&done_bb);
        self.begin(&done_bb);
        if staged {
            self.emit_lifetime_end_unsized(arg_slot);
        }
        self.instruction(format!("ret {rest_llvm} {rest_val}"));
    }

    fn return_union_value(
        &mut self,
        convention: &Convention,
        ur: &UnionReturn,
        param_idx: usize,
        value: &str,
        leave: impl FnOnce(&mut Self),
    ) {
        let home = Self::lent_storage(param_idx);
        let result_ty = self.function.signature.result.clone();
        let rest_ty = convention
            .rest()
            .expect("union_return always has a rest return type")
            .clone();
        let rest_llvm = self.ty(&rest_ty);
        let align = storage_layout(&result_ty, self.module).1;
        let tmp = self.slot_aligned(&result_ty, align);
        self.emit_lifetime_start_unsized(&tmp);
        self.instruction(format!("store {} {value}, ptr {tmp}", self.ty(&result_ty)));
        leave(self);
        let tag = self.load_tag(&result_ty, &tmp);
        let is_ok = self.value(format!("icmp eq i32 {tag}, {}", ur.ok_case));
        let ok_bb = self.label();
        let err_bb = self.label();
        self.branch(&is_ok, &ok_bb, &err_bb);

        self.begin(&ok_bb);
        let payload_ptr = self.payload_pointer_for_case(&result_ty, &tmp, ur.ok_case);
        self.copy_slot_bytes(&ur.payload_ty, &home, &payload_ptr);
        self.emit_lifetime_end_unsized(&tmp);
        let ok_ret = self.union_ok_return_value(ur, &rest_llvm);
        self.instruction(format!("ret {rest_llvm} {ok_ret}"));

        self.begin(&err_bb);
        if let Some((err_case, err_ty)) = &ur.err_payload {
            let err_ptr = self.payload_pointer_for_case(&result_ty, &tmp, *err_case);
            let err_llvm = self.ty(err_ty);
            let err_val = self.value(format!("load {err_llvm}, ptr {err_ptr}"));
            self.emit_lifetime_end_unsized(&tmp);
            let v0 = self.value(format!(
                "insertvalue {rest_llvm} zeroinitializer, i1 false, 0"
            ));
            let v1 = self.value(format!(
                "insertvalue {rest_llvm} {v0}, {err_llvm} {err_val}, 1"
            ));
            self.instruction(format!("ret {rest_llvm} {v1}"));
        } else {
            self.emit_lifetime_end_unsized(&tmp);
            self.instruction(format!("ret i32 {tag}"));
        }
    }

    fn union_ok_return_value(&mut self, ur: &UnionReturn, rest_llvm: &str) -> String {
        if ur.err_payload.is_some() {
            self.value(format!("insertvalue {rest_llvm} poison, i1 true, 0"))
        } else {
            ur.ok_case.to_string()
        }
    }

    fn split_value(&mut self, convention: &Convention, value: &str) -> Vec<Held> {
        if !convention.by_element {
            return vec![Held::Value(value.to_owned())];
        }
        let tuple = self.ty(&self.function.signature.result);
        (0..convention.parts.len())
            .map(|index| Held::Value(self.value(format!("extractvalue {tuple} {value}, {index}"))))
            .collect()
    }

    /// Returns `parts` by `convention`, after `leave` has dropped what the function still owns.
    fn return_parts(
        &mut self,
        convention: &Convention,
        parts: Vec<Held>,
        leave: impl FnOnce(&mut Self),
    ) {
        let types = convention.types(&self.function.signature.result);
        // What is in the storage of a parameter would be lost where another part is written there first.
        let lent: Vec<String> = convention.parameters().map(Self::lent_storage).collect();
        let parts: Vec<Held> = parts
            .into_iter()
            .zip(&convention.parts)
            .zip(types)
            .map(|((held, part), ty)| match (&held, part) {
                (Held::Slot { name, .. }, Part::Parameter(index))
                    if *name == Self::lent_storage(*index) =>
                {
                    Held::There
                }
                _ => self.load_from(&lent, ty, held),
            })
            .collect();
        leave(self);
        let mut left = Vec::new();
        for (index, ((held, part), ty)) in parts
            .into_iter()
            .zip(&convention.parts)
            .zip(types)
            .enumerate()
        {
            match part {
                Part::Parameter(index) => self.store_held(ty, held, &Self::lent_storage(*index)),
                Part::Storage => self.store_held(ty, held, &Self::made_storage(index)),
                Part::Value => left.push((held, ty)),
            }
        }
        self.return_rest(convention, left);
    }

    /// Returns what does not go to the memory of the caller.
    fn return_rest(&mut self, convention: &Convention, mut left: Vec<(Held, &Type)>) {
        let Some(rest) = convention.rest() else {
            self.instruction("ret void");
            return;
        };
        let rest_ty = self.ty(rest);
        if facts::uses_sret_return(rest, self.module).is_none() {
            let value = if left.len() == 1 {
                let (held, ty) = left.remove(0);
                self.take_held(ty, held)
            } else {
                self.join(rest, left.into_iter())
            };
            self.instruction(format!("ret {rest_ty} {value}"));
            return;
        }
        let single = left.len() == 1;
        for (index, (held, ty)) in left.into_iter().enumerate() {
            let place = if single {
                "%tz.sret".to_owned()
            } else {
                self.value(format!(
                    "getelementptr inbounds {rest_ty}, ptr %tz.sret, i32 0, i32 {index}"
                ))
            };
            self.store_held(ty, held, &place);
        }
        self.instruction("ret void");
    }

    /// Evaluates `expression`, the value that this function returns by `convention`.
    fn returned_parts(&mut self, convention: &Convention, expression: &TypedExpr) -> Vec<Held> {
        if !convention.by_element {
            return vec![self.returned_part(convention, 0, expression, false)];
        }
        if let TypedExprKind::Tuple(elements) = &expression.kind {
            return elements
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    let jumps = elements[index + 1..].iter().any(Self::expr_contains_jump);
                    self.returned_part(convention, index, element, jumps)
                })
                .collect();
        }
        if let Some((call, given)) = self.call_by_convention(expression)
            && given.by_element
        {
            let places: Vec<_> = (0..convention.parts.len())
                .map(|index| {
                    (convention.parts[index] == Part::Storage)
                        .then(|| Slot::new(Self::made_storage(index)))
                })
                .collect();
            return self.call_for_parts(&call, &given, &places);
        }
        if let Some(slot) = self.free_slot(expression) {
            self.leave_in_slot(expression, &slot);
            let whole = self.spot(&slot);
            let places = self.places_in(convention, &expression.ty, &Slot::new(slot));
            let mut parts = Vec::new();
            for (index, place) in places.into_iter().flatten().enumerate() {
                self.part_spots
                    .insert(place.name.clone(), whole.inside(index));
                parts.push(Held::slot(place.name));
            }
            return parts;
        }
        let value = self.expression(expression);
        self.split_value(convention, &value)
    }

    /// Evaluates `expression`, the part `index` of the value that this function returns. A part stays
    /// in a slot, or goes to its place at once, only where nothing evaluated after it can leave it
    /// there without an owner. That is not so if what follows may leave the function in another way
    /// (`jumps`), or if a `try` of this function is active: a raise in a later part goes to its
    /// handler, which returns something else, and nothing would drop the part. A part that is an SSA
    /// value is a temporary, which a jump drops.
    fn returned_part(
        &mut self,
        convention: &Convention,
        index: usize,
        expression: &TypedExpr,
        jumps: bool,
    ) -> Held {
        if jumps || !self.try_targets.is_empty() || !self.stays_in_slot(&expression.ty) {
            return Held::Value(self.expression(expression));
        }
        match convention.parts[index] {
            Part::Parameter(parameter) => {
                self.hold(expression, &Spot::whole(Self::lent_storage(parameter)))
            }
            Part::Storage => {
                let place = Slot::new(Self::made_storage(index));
                self.store(expression, &mut Storage::Whole(place), false);
                Held::There
            }
            Part::Value => self.hold_whole(expression),
        }
    }

    /// Evaluates `expression`, whose value is wanted at `wanted`, and leaves what it can where it is.
    /// Nothing is written there yet, because what is evaluated later may read it.
    pub(super) fn hold(&mut self, expression: &TypedExpr, wanted: &Spot) -> Held {
        if self.spot_of(expression).as_ref() == Some(wanted) {
            self.leave_place(expression);
            return Held::There;
        }
        if !self.stays_in_slot(&expression.ty) {
            return Held::Value(self.expression(expression));
        }
        if self.stored_by_field(expression) {
            let fields: Vec<(usize, &TypedExpr)> = match &expression.kind {
                TypedExprKind::Record(fields) => fields
                    .iter()
                    .map(|(index, field)| (*index, field))
                    .collect(),
                TypedExprKind::Tuple(elements) => elements.iter().enumerate().collect(),
                _ => unreachable!("only a record or a tuple is stored by field"),
            };
            return Held::Fields(
                fields
                    .into_iter()
                    .map(|(index, field)| {
                        let held = self.hold(field, &wanted.inside(index));
                        (index, field.ty.clone(), held)
                    })
                    .collect(),
            );
        }
        if let Some((case_id, payload)) = self.stored_payload(expression) {
            let held = self.hold(payload, &wanted.inside(drop_plan::PAYLOAD + case_id));
            return Held::Payload(case_id, payload.ty.clone(), Box::new(held));
        }
        // PM38 (FP-F02): when `wanted` is a whole union slot (such as `Result.bind`'s `%arg1`)
        // and `expression` is a union-convention call whose argument already lives at `wanted`'s
        // `ok_case` payload offset, call in place and write only the tag/error into `wanted`.
        if wanted.path.is_empty()
            && self.try_targets.is_empty()
            && !self.meeting_slots.contains(&wanted.slot)
        {
            if let Some((call, convention)) = self.call_by_convention(expression)
                && let Some((ur, _)) = convention.union_return()
                && self.slot_holders_already_moved(&wanted.slot)
            {
                let payload_place =
                    self.union_payload_slot(&expression.ty, &wanted.slot, ur.ok_case);
                let (arg_slot, staged, rest_val) =
                    self.call_direct_union_raw(&call, &convention, Some(&payload_place));
                self.materialize_union_into(
                    ur,
                    &expression.ty,
                    &arg_slot,
                    staged,
                    &rest_val,
                    &wanted.slot,
                );
                return Held::There;
            }
            if let Some(call) = self.borrowed_call_by_convention(expression, false)
                && let Some((ur, _)) = call.convention.union_return()
                && self.slot_holders_already_moved(&wanted.slot)
                && let Some(symbol) = self.reserve_borrowed_symbol_inplace(call.target)
            {
                let payload_place =
                    self.union_payload_slot(&expression.ty, &wanted.slot, ur.ok_case);
                let (arg_slot, staged, rest_val) =
                    self.call_borrowed_union_raw(&call, symbol, Some(&payload_place));
                self.materialize_union_into(
                    ur,
                    &expression.ty,
                    &arg_slot,
                    staged,
                    &rest_val,
                    &wanted.slot,
                );
                return Held::There;
            }
            // PM38 (FP-F07): when `wanted` is already vacant at tail position (every owner moved
            // as a whole earlier), write a direct `sret` call straight into `wanted.slot`.
            if self.stores_call(expression)
                && self.call_by_convention(expression).is_none()
                && self.tail_slot_vacant(&wanted.slot, expression.span)
            {
                self.emit_expr_into_sret(expression, &wanted.slot);
                return Held::There;
            }
        }
        match self.hold_whole(expression) {
            Held::Slot { name, .. } if self.spot(&name) == *wanted => Held::There,
            held => held,
        }
    }

    /// Whether every owned local sharing `home` in active scopes has already been marked moved
    /// (as a giver whose moves are written), so overwriting `home` cannot destroy a live value.
    fn slot_holders_already_moved(&self, home: &str) -> bool {
        let mut saw_any = false;
        for owned in self.scopes.iter().flatten() {
            if self.spot(&owned.slot).slot != home {
                continue;
            }
            let Some((local, path)) = &owned.of else {
                return false;
            };
            if !path.is_empty() || !self.drop_plan.is_static(*local) {
                return false;
            }
            // Require that either `local` was already moved as a giver, or its read inside this
            // call will move it (only the immediate payload binding is still live before the call).
            if !self.givers.contains(local) {
                let is_payload_part = self
                    .part_spots
                    .get(&owned.slot)
                    .is_some_and(|spot| !spot.path.is_empty());
                if !is_payload_part {
                    return false;
                }
            }
            saw_any = true;
        }
        saw_any
    }

    /// PM38 (FP-F07): whether every local owning `home` has already had its whole value moved
    /// before evaluating the tail expression at `tail_span`.
    fn tail_slot_vacant(&self, home: &str, tail_span: Span) -> bool {
        let exit = Exit::Tail(last_use::key(tail_span));
        let mut saw_any = false;
        for owned in self.scopes.iter().flatten() {
            if self.spot(&owned.slot).slot != home {
                continue;
            }
            let Some((local, path)) = &owned.of else {
                return false;
            };
            if !path.is_empty() {
                return false;
            }
            let Some(moves) = self.drop_plan.whole_moved_at(exit, *local) else {
                return false;
            };
            if !self.has_written(*local, moves) {
                return false;
            }
            saw_any = true;
        }
        saw_any
    }

    /// `hold` for a value that is wanted nowhere in particular.
    fn hold_whole(&mut self, expression: &TypedExpr) -> Held {
        if let Some(slot) = self.free_slot(expression) {
            self.leave_in_slot(expression, &slot);
            return Held::slot(slot);
        }
        if let Some(spot) = self.spot_of(expression) {
            let pointer = self.place(expression);
            self.part_spots.insert(pointer.clone(), spot);
            self.leave_place(expression);
            return Held::slot(pointer);
        }
        if let Some((call, convention)) = self.call_by_convention(expression)
            && !convention.by_element
            && convention.union_return.is_none()
        {
            let parts = self.call_for_parts(&call, &convention, &[]);
            let [part] = <[Held; 1]>::try_from(parts).expect("one part is the whole value");
            return part;
        }
        if let Some(call) = self.borrowed_call_by_convention(expression, false)
            && !call.convention.by_element
            && call.convention.union_return.is_none()
            && let Some(symbol) = self.reserve_borrowed_symbol_inplace(call.target)
        {
            let parts = self.call_borrowed_for_parts(&call, symbol, &[]);
            let [part] = <[Held; 1]>::try_from(parts).expect("one part is the whole value");
            return part;
        }
        if self.stores_call(expression)
            || self.call_by_convention(expression).is_some()
            || self.borrowed_call_by_convention(expression, true).is_some()
            || matches!(
                expression.kind,
                TypedExprKind::Block { .. } | TypedExprKind::If { .. } | TypedExprKind::Match(_)
            )
        {
            return Held::slot(self.meet_in_slot(expression, false, None).0);
        }
        Held::Value(self.expression(expression))
    }

    /// The place of the local or of the field of a local that `expression` moves, if nothing writes
    /// there after that.
    fn spot_of(&self, expression: &TypedExpr) -> Option<Spot> {
        if !self.keeps_slots() || !self.try_targets.is_empty() {
            return None;
        }
        if matches!(expression.kind, TypedExprKind::Local(_)) {
            return Some(self.spot(&self.free_slot(expression)?));
        }
        let (root, path) = self.drop_plan.field_taken(expression)?;
        let mut spot = self.spot(self.locals.get(&root)?);
        (self.moves_bytes(expression, root)).then(|| {
            spot.path.extend(path);
            spot
        })
    }

    /// Notes that the value of the place `expression`, which has a `spot_of`, moves, and stays there.
    fn leave_place(&mut self, expression: &TypedExpr) {
        if let Some(slot) = self.free_slot(expression) {
            self.leave_in_slot(expression, &slot);
        } else {
            self.note_moved(expression, self.lines.len());
            self.give_away_part(expression);
        }
    }

    /// Makes the value of the record, tuple or union `expression` for the new local `taker` in the
    /// storage of a parameter that comes back, if every local that was there has moved. The local may
    /// be what the function returns there. Only a block at the end of the body asks for that: around
    /// any other one, an expression may still have a value that has moved in its slot.
    pub(super) fn value_in_vacant_storage(
        &mut self,
        expression: &TypedExpr,
        taker: usize,
    ) -> Option<String> {
        if !self.stored_by_field(expression) && self.stored_payload(expression).is_none() {
            return None;
        }
        let parameters = &self.function.signature.parameters;
        let (home, holders) = (0..parameters.len())
            .filter(|index| self.comes_back(*index) && parameters[*index] == expression.ty)
            .find_map(|index| {
                let home = Self::lent_storage(index);
                let holders = self.vacant(&home, taker)?;
                Some((home, holders))
            })?;
        let wanted = self.spot(&home);
        let held = self.hold(expression, &wanted);
        let held = self.load_from(std::slice::from_ref(&home), &expression.ty, held);
        self.store_held(&expression.ty, held, &home);
        for (local, moves) in holders {
            self.giver_after(local, moves);
        }
        Some(home)
    }

    /// The locals in the storage `home`, each with the moves that have emptied it, if the plan has
    /// moved all of them where `taker` gets its value.
    fn vacant(&self, home: &String, taker: usize) -> Option<Vec<(usize, u64)>> {
        if self.meeting_slots.contains(home) || !self.drop_plan.is_static(taker) {
            return None;
        }
        self.scopes
            .iter()
            .flatten()
            .filter(|owned| self.spot(&owned.slot).slot == *home)
            .map(|owned| {
                let (local, _) = owned.of.as_ref()?;
                Some((*local, self.drop_plan.moved_before(*local, taker)?))
            })
            .collect()
    }

    /// PM38 (FP-F04): builds a full record literal `expression` in place inside a completely dead
    /// local's slot (no remaining references on any control path, including all `Copy` fields).
    pub(super) fn reconstruct_in_dead_slot(
        &mut self,
        expression: &TypedExpr,
        taker: Option<usize>,
        at_end: bool,
    ) -> Option<String> {
        if !self.keeps_slots()
            || !self.try_targets.is_empty()
            || !self.stored_by_field(expression)
            || !matches!(expression.kind, TypedExprKind::Record(_))
            || taker.is_some_and(|id| !self.drop_plan.is_static(id))
        {
            return None;
        }
        let (base_id, moves, all_inside) = self.drop_plan.reconstruct_base(expression)?;
        if !all_inside && !at_end {
            return None;
        }
        let home = self.locals.get(&base_id)?.clone();
        if self.meeting_slots.contains(&home)
            || self.borrowed_locals.contains(&base_id)
            || self.readonly_byval_locals.contains(&base_id)
            || self.borrowed_field_paths.contains_key(&base_id)
            || self.unowned_slots.contains(&home)
            || self.frame_slots.contains_key(&home)
        {
            return None;
        }
        // Ensure every scope entry sharing `home` is either `base_id` or a static local that
        // already handed `home` over earlier.
        for owned in self.scopes.iter().flatten() {
            if self.spot(&owned.slot).slot != home {
                continue;
            }
            let Some((local, path)) = &owned.of else {
                return None;
            };
            if !path.is_empty() {
                return None;
            }
            if *local != base_id
                && (!self.givers.contains(local) || !self.drop_plan.is_static(*local))
            {
                return None;
            }
        }
        let skip_unchanged_copy = self.drop_plan.is_fixed(base_id);
        self.emit_record_reconstruct_into(expression, base_id, &home, skip_unchanged_copy);
        self.giver_after(base_id, moves);
        Some(home)
    }

    /// PM38 (FP-F04): builds `target = Record(fields)` in place inside `slot` when `target` is
    /// completely moved inside `expression` and overwritten immediately by `assign_span`.
    pub(super) fn reconstruct_in_assign_slot(
        &mut self,
        assign_span: Span,
        expression: &TypedExpr,
        target_id: usize,
        slot: &str,
    ) -> bool {
        let Some(moves) =
            self.drop_plan
                .reconstruct_assign_base(assign_span, expression, target_id)
        else {
            return false;
        };
        self.emit_record_reconstruct_into(expression, target_id, slot, false);
        self.giver_after(target_id, moves);
        true
    }

    /// Holds each field of a `Record` literal targeting `home`, skipping unchanged `Copy` fields
    /// of `base_id` when `skip_unchanged_copy` is proven safe, and loading any swapped fields from
    /// `home` before writing back.
    fn emit_record_reconstruct_into(
        &mut self,
        expression: &TypedExpr,
        base_id: usize,
        home: &str,
        skip_unchanged_copy: bool,
    ) {
        let TypedExprKind::Record(fields) = &expression.kind else {
            unreachable!("reconstruct requires a record literal");
        };
        let wanted = self.spot(home);
        let types = self.module.types();
        let held_fields: Vec<(usize, Type, Held)> = fields
            .iter()
            .map(|(index, field)| {
                let unchanged_copy = skip_unchanged_copy
                    && !field.ty.needs_drop(&types)
                    && matches!(
                        &field.kind,
                        TypedExprKind::Field(base, fi)
                            if *fi == *index
                                && matches!(base.kind, TypedExprKind::Local(id) if id == base_id)
                    );
                let held = if unchanged_copy {
                    Held::There
                } else {
                    self.hold(field, &wanted.inside(*index))
                };
                (*index, field.ty.clone(), held)
            })
            .collect();
        let held = self.load_from(
            &[home.to_owned()],
            &expression.ty,
            Held::Fields(held_fields),
        );
        self.store_held(&expression.ty, held, home);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 72 and 80 bytes that need a drop, 64 and 32 bytes that need one, 40 bytes that need none, and
    /// values that do not stay in a slot of the caller.
    const TYPES: &str = "\
record State { left: Vec<i64>, right: Vec<i64>, size: i64, mark: i64, more: i64 }
record Edge { left: Vec<i64>, right: Vec<i64>, size: i64, mark: i64 }
record Small { text: Vec<i64>, size: i64 }
record Flat { a: i64, b: i64, c: i64, d: i64, e: i64 }
record Maker { left: Vec<i64>, right: Vec<i64>, size: i64, more: i64, make: i64 -> i64 }
union Tree = Leaf | Node of (Vec<i64> * Vec<i64> * Tree)
union Slot = Empty | Full of State
";

    /// Where the parts of the result of a function of the type `signature` are: in the storage of a
    /// parameter (its number), in storage that the caller makes (`s`), or in the returned value (`v`);
    /// and the returned value. `None` if the function has no convention.
    fn parts(signature: &str, parameters: usize, lent: usize) -> Option<(String, String)> {
        let names: String = (0..parameters).map(|index| format!(" x{index}")).collect();
        let source = format!(
            "{TYPES}def rec f :: {signature} = \\{} -> f{names}\n0\n",
            &names[1..]
        );
        let module = crate::analyze(&source).unwrap();
        let function = module
            .functions
            .iter()
            .find(|function| function.name == "f")
            .unwrap();
        let convention = Convention::of(function, lent, &module)?;
        let parts = convention.parts.iter().map(|part| match part {
            Part::Parameter(index) => index.to_string(),
            Part::Storage => "s".into(),
            Part::Value => "v".into(),
        });
        let rest = convention.rest().map(|rest| llvm_type(rest, &module));
        Some((parts.collect(), rest.unwrap_or_else(|| "void".into())))
    }

    #[test]
    fn a_parameter_comes_back_in_the_leftmost_part_of_its_type() {
        let vec = "%tz.vec";
        for (signature, parameters, expected) in [
            ("own State -> State", 1, ("0", "void".into())),
            ("i64 -> own State -> State", 2, ("1", "void".into())),
            ("own State -> (i64 * State)", 1, ("v0", "i64".into())),
            (
                "own State -> i64 -> (i64 * State * Vec<i64>)",
                2,
                ("v0v", format!("{{ i64, {vec} }}")),
            ),
            (
                "own Slot -> own State -> (State * Slot)",
                2,
                ("10", "void".into()),
            ),
            // Two parameters of one type: the left one comes back first.
            ("own State -> own State -> State", 2, ("0", "void".into())),
            (
                "own State -> own State -> (State * State)",
                2,
                ("01", "void".into()),
            ),
            ("own State -> (State * State)", 1, ("0s", "void".into())),
            // A tuple is one value too, and what it has inside it goes with it.
            (
                "own (i64 * State) -> (i64 * State)",
                1,
                ("0", "void".into()),
            ),
            (
                "own (i64 * State) -> own State -> (i64 * State)",
                2,
                ("0", "void".into()),
            ),
            (
                "own State -> (i64 * (i64 * State))",
                1,
                ("vs", "i64".into()),
            ),
        ] {
            assert_eq!(
                parts(signature, parameters, 0),
                Some((expected.0.into(), expected.1)),
                "{signature}"
            );
        }
    }

    #[test]
    fn a_large_element_has_storage_of_its_own() {
        for (signature, expected) in [
            ("i64 -> (i64 * State)", Some(("vs", "i64"))),
            (
                "i64 -> (State * i64 * Slot * bool)",
                Some(("svsv", "{ i64, i1 }")),
            ),
            // A value that lends something does not come back where a caller may keep a part of it.
            ("own Maker -> (Maker * i64)", Some(("sv", "i64"))),
            ("own Maker -> Maker", None),
            ("i64 -> State", None),
            ("own State -> i64", None),
        ] {
            let expected = expected.map(|(parts, rest)| (parts.into(), rest.into()));
            assert_eq!(parts(signature, 1, 0), expected, "{signature}");
        }
    }

    #[test]
    fn what_fits_into_registers_or_has_nothing_to_drop_is_a_value() {
        // 64 bytes or less, 40 bytes without a drop, and a pointer to a cell of the heap.
        for ty in ["i64", "Vec<i64>", "Small", "Edge", "Flat", "Tree"] {
            assert_eq!(parts(&format!("own {ty} -> {ty}"), 1, 0), None, "{ty}");
            assert_eq!(
                parts(&format!("own {ty} -> ({ty} * bool)"), 1, 0),
                None,
                "{ty}"
            );
        }
    }

    #[test]
    fn a_lent_parameter_stays_with_the_caller() {
        let signature = "own State -> own State -> State";
        assert_eq!(parts(signature, 2, 1), Some(("1".into(), "void".into())));
        assert_eq!(parts(signature, 2, 2), None);
        let signature = "own State -> (State * i64)";
        assert_eq!(parts(signature, 1, 1), Some(("sv".into(), "i64".into())));
    }

    #[test]
    fn union_with_single_matching_payload_uses_in_place_convention() {
        assert_eq!(
            parts("own State -> Maybe<State>", 1, 0),
            Some(("0".into(), "i32".into()))
        );
        assert_eq!(
            parts("i64 -> own State -> Result<State, string>", 2, 0),
            Some(("1".into(), "{ i1, %tz.string }".into()))
        );
        assert_eq!(
            parts("own State -> Slot", 1, 0),
            Some(("0".into(), "i32".into()))
        );
        // Lent parameter cannot be overwritten in place.
        assert_eq!(parts("own State -> Maybe<State>", 1, 1), None);
        // Small or non-dropping payloads stay values.
        assert_eq!(parts("own Small -> Maybe<Small>", 1, 0), None);
        assert_eq!(parts("own Flat -> Result<Flat, string>", 1, 0), None);
        // Large error payload exceeding register return stays sret.
        assert_eq!(parts("own State -> Result<State, State>", 1, 0), None);
    }
}
