//! PS01: loop accumulator promotion on the typed AST.
//!
//! A loop that appends to a `string` or `['a]` local (`out = out + piece`, `out = $"{out}{piece}"`,
//! `acc = Array.append (ref acc) (ref [x])`, and the loop that `Array.fold` / `Array.foldr` become
//! once the folder is inlined) resizes the value to its exact size on every iteration. That is
//! quadratic whenever the allocator moves the block: always for `Array.append`, which builds a new
//! array, and for a string of 1 MiB or more on Mach-O (GA28).
//!
//! The pass keeps the type and the representation of the accumulator and puts an `i64` local
//! beside it that holds the capacity of its buffer (elements of an array, bytes of a string, 0 for
//! a buffer that is exactly as large as the value):
//!
//! ```text
//! { let mut $accum_cap = 0
//!   <the loop: each append is `$accum.__string_append piece (ref mut $accum_cap) (ref mut out)`>
//!   $accum.__string_fit (ref mut $accum_cap) (ref mut out) }
//! ```
//!
//! The accumulator stays a valid value at every point of the loop, so a read of it (`out.length`,
//! `acc[i]`, `ref out`), `break`, `continue`, `return` and a trap need no code of their own: the
//! drop of the local frees the buffer whatever its capacity is. The buffer only keeps its spare
//! capacity while the loop runs: `$accum.__*_fit` gives it back where the loop ends, and
//! [`judge`] refuses a loop that moves the accumulator out before that. An append may move the
//! buffer and runs before the operands after it are evaluated, where the update replaced the
//! accumulator after all of them: [`judge`] also refuses an operand that reads the accumulator
//! through a borrow that a local holds, and an operand that leaves the iteration behind an append.
//!
//! [`candidates`] and [`judge`] are the whole decision, apart from what the build decides:
//! `lower_std_builders` runs the pass only where it runs `simplify`, and [`run`] leaves a
//! WebAssembly heap with a limit alone, where a doubled buffer could fail where the exact one
//! fits. The diagnostic that reports the appends that stay quadratic (GE20) reads the lowered
//! module through [`kept_appends`], which asks the same [`Judge`].

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    Builtin, BuiltinInstance, CheckedFunction, CheckedModule, FunctionRef, Local, PatternStep,
    Type, TypedExpr, TypedExprKind, TypedInterpolation, TypedMatch,
};
use crate::diagnostic::Span;
use crate::kg::sites::called_builtin;
use crate::syntax::{BinaryOp, Provenance};
use crate::trap::TrapKind;

use super::{
    FunctionEmitter, call_specialization, ce_inline, fusion_law, io_direct, layout, simplify,
};

/// Why a loop keeps the exact-size updates of an accumulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No update of the loop appends to the accumulator.
    NoAppend,
    /// An appended operand reads the accumulator, directly (`Array.append (ref acc) (ref acc)`,
    /// `$"{acc},{acc.length}"`) or through a local that holds a borrow of it (`let r = ref acc`,
    /// `let first = ref acc[0]`, a pattern that binds a reference into it): an append before the
    /// operand may move the buffer that the borrow points into.
    SelfReference,
    /// The loop moves the accumulator, captures it, borrows it exclusively, writes into it or
    /// stores a borrow of it in another place, or an update names it beside the local that holds
    /// its value (`acc = { let old = acc; acc = other; old + piece }`).
    Escapes,
    /// An operand after the first of an update leaves the iteration with `break` or `continue`.
    /// The accumulator keeps its value then, and the promoted update would have appended the
    /// operands before it.
    Interrupted,
    /// The loop is inside `try ... with`, or handles an exception around a use of the accumulator:
    /// the handler would see the accumulator before the loop gives the spare capacity back.
    InsideTry,
    /// The elements have no size: only then can `Array.append` fail its length assertion, which
    /// the promoted append does not make.
    ZeroSizedElement,
}

/// The `string` and `['a]` locals that the loop `expr` assigns and does not declare, with their
/// types, by id: the locals that [`judge`] is asked about.
pub(crate) fn candidates(expr: &TypedExpr) -> Vec<(usize, Type)> {
    fn assigned(expr: &TypedExpr, found: &mut BTreeMap<usize, Type>) {
        if let TypedExprKind::Assign(place, _) = &expr.kind
            && let TypedExprKind::Local(id) = place.kind
            && matches!(place.ty, Type::String | Type::Array(_))
        {
            found.entry(id).or_insert_with(|| place.ty.clone());
        }
        for child in expr.children() {
            assigned(child, found);
        }
    }
    let mut found = BTreeMap::new();
    assigned(expr, &mut found);
    if found.is_empty() {
        return Vec::new();
    }
    let mut declared = BTreeSet::new();
    fusion_law::collect_inner_decls(expr, &mut declared);
    found
        .into_iter()
        .filter(|(id, _)| !declared.contains(id))
        .collect()
}

/// Whether the loop `expr` appends to `local` in a form that the promotion handles. `inside_try`
/// says that the loop is in the body, a handler or the `finally` of a `try`.
///
/// Every update `local = value` is a tree of blocks, `if` and `match` whose leaves keep the
/// accumulator, append to it (`local + piece`, `$"{local}..."`, `Array.append (ref local) items`,
/// also through `let acc = local` of an inlined folder) or give it another value. No appended
/// operand mentions the accumulator or a local that holds a borrow of it, no operand after the
/// first leaves the iteration, and everything else in the loop only reads the accumulator.
pub(crate) fn judge(
    expr: &TypedExpr,
    local: usize,
    module: &CheckedModule,
    inside_try: bool,
) -> Result<(), Refusal> {
    let mut reader = Judge::of(module, local);
    reader.scan(expr)?;
    if reader.appended.is_none() {
        return Err(Refusal::NoAppend);
    }
    if inside_try {
        return Err(Refusal::InsideTry);
    }
    Ok(())
}

/// The first append to `local` that the loop `expr` runs at the exact size of the accumulator on
/// every iteration, for a diagnostic (GE20): [`judge`] refuses the loop, and no update gives the
/// accumulator a value that does not read it, so that it grows for as long as the loop runs.
/// `None` for a loop that the promotion handles or has already rewritten, that does not append,
/// or that only appends elements without a size.
fn kept_append(
    expr: &TypedExpr,
    local: usize,
    module: &CheckedModule,
    inside_try: bool,
) -> Option<Span> {
    let mut reader = Judge {
        surveys: true,
        ..Judge::of(module, local)
    };
    reader.scan(expr).ok()?;
    let grows = (reader.refused || inside_try) && !reader.replaced;
    reader.appended.filter(|_| grows)
}

/// The appends that the loops of `module` keep at the exact size of their accumulator
/// ([`kept_append`]), with the type of the accumulator, in the order of the functions and of their
/// bodies. `module` is lowered as [`run`] sees it or leaves it.
pub(super) fn kept_appends(module: &CheckedModule) -> Vec<(Span, Type)> {
    fn visit(
        expr: &TypedExpr,
        module: &CheckedModule,
        inside_try: bool,
        found: &mut Vec<(Span, Type)>,
    ) {
        if is_loop(expr) {
            for (local, ty) in candidates(expr) {
                if let Some(span) = kept_append(expr, local, module, inside_try) {
                    found.push((span, ty));
                }
            }
        }
        let inside_try = inside_try || matches!(expr.kind, TypedExprKind::Try(_));
        for child in expr.children() {
            visit(child, module, inside_try, found);
        }
    }
    let mut found = Vec::new();
    for function in &module.functions {
        if has_candidate(&function.body, module) {
            visit(&function.body, module, false, &mut found);
        }
    }
    found
}

/// One operand that an update appends to the accumulator.
enum Piece<'a> {
    /// The right operand of `+`.
    Text(&'a TypedExpr),
    /// `$"{acc}..."`: the texts and the holes after the hole of the accumulator.
    Interpolation(&'a TypedInterpolation),
    /// The `ref ['a]` operand of `Array.append`.
    Items(&'a TypedExpr),
}

impl<'a> Piece<'a> {
    /// The expressions that the piece evaluates.
    fn operands(&self) -> Vec<&'a TypedExpr> {
        match self {
            Self::Text(operand) | Self::Items(operand) => vec![operand],
            Self::Interpolation(interpolation) => interpolation.holes[1..]
                .iter()
                .flat_map(|hole| std::iter::once(&hole.operand).chain(hole.method.iter()))
                .collect(),
        }
    }
}

fn is_local(expr: &TypedExpr, names: &[usize]) -> bool {
    matches!(expr.kind, TypedExprKind::Local(id) if names.contains(&id))
}

/// Whether `value` appends to the accumulator, which `names` name: its operands follow in `pieces`,
/// first to last. `pieces` is only meaningful when the answer is yes.
fn pieces<'a>(
    value: &'a TypedExpr,
    names: &[usize],
    module: &CheckedModule,
    pieces_out: &mut Vec<Piece<'a>>,
) -> bool {
    use TypedExprKind::*;
    match &value.kind {
        Binary(BinaryOp::Add, left, right) if value.ty == Type::String => {
            if !is_local(left, names) && !pieces(left, names, module, pieces_out) {
                return false;
            }
            pieces_out.push(Piece::Text(right));
            true
        }
        Interpolated(interpolation) if value.ty == Type::String => {
            let Some(first) = interpolation.holes.first() else {
                return false;
            };
            let leads = interpolation.texts[0].is_empty()
                && first.method.is_none()
                && first.spec.is_none()
                && !first.custom
                && matches!(&first.operand.kind, Borrow(inner, false) if is_local(inner, names));
            if leads {
                pieces_out.push(Piece::Interpolation(interpolation));
            }
            leads
        }
        Call(callee, arguments) if matches!(value.ty, Type::Array(_)) => {
            let [left, right] = arguments.as_slice() else {
                return false;
            };
            if !appends_arrays(callee, module)
                || !matches!(&right.ty, Type::Reference(items, false) if **items == value.ty)
            {
                return false;
            }
            let rooted = match &left.kind {
                Borrow(inner, false) => is_local(inner, names),
                BorrowOperand(inner) => pieces(inner, names, module, pieces_out),
                _ => false,
            };
            if rooted {
                pieces_out.push(Piece::Items(right));
            }
            rooted
        }
        _ => false,
    }
}

/// Whether `value` is `local` with something appended to it, in a form that an update of an
/// accumulator takes. The diagnostic of the quadratic appends asks for the arguments of a self
/// call (GE20).
pub(super) fn appends_to(value: &TypedExpr, local: usize, module: &CheckedModule) -> bool {
    pieces(value, &[local], module, &mut Vec::new())
}

/// Whether a call of `callee` is `Array.__append left right`, directly or as `Array.append`.
fn appends_arrays(callee: &TypedExpr, module: &CheckedModule) -> bool {
    called_builtin(module, callee) == Some(Builtin::ArrayAppend)
        || matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id))
            if append_wrapper(&module.functions[id], module))
}

/// Whether `function` is `assert (left.length <= i64::MAX - right.length)` and then
/// `Array.__append left right`, which is `Array.append`. The assertion holds for every two arrays
/// whose elements have a size, so the promoted append leaves it out ([`Refusal::ZeroSizedElement`]).
fn append_wrapper(function: &CheckedFunction, module: &CheckedModule) -> bool {
    let [left, right] = function.parameters.as_slice() else {
        return false;
    };
    let TypedExprKind::Block { bindings, result } = &function.body.kind else {
        return false;
    };
    let [(_, check)] = bindings.as_slice() else {
        return false;
    };
    let (TypedExprKind::Call(assert, conditions), TypedExprKind::Call(append, operands)) =
        (&check.kind, &result.kind)
    else {
        return false;
    };
    let ([condition], [first, second]) = (conditions.as_slice(), operands.as_slice()) else {
        return false;
    };
    let TypedExprKind::Binary(BinaryOp::LessEqual, length, room) = &condition.kind else {
        return false;
    };
    let TypedExprKind::Binary(BinaryOp::Subtract, limit, other) = &room.kind else {
        return false;
    };
    called_builtin(module, assert) == Some(Builtin::Assert)
        && called_builtin(module, append) == Some(Builtin::ArrayAppend)
        && reads_parameter(first, left.id)
        && reads_parameter(second, right.id)
        && matches!(limit.kind, TypedExprKind::Int(value) if value == i64::MAX as u128)
        && matches!(&length.kind, TypedExprKind::Length(of) if reads_parameter(of, left.id))
        && matches!(&other.kind, TypedExprKind::Length(of) if reads_parameter(of, right.id))
}

/// Whether `expr` is the reference parameter `id`, passed on or read through.
fn reads_parameter(mut expr: &TypedExpr, id: usize) -> bool {
    loop {
        match &expr.kind {
            TypedExprKind::Local(found) => return *found == id,
            TypedExprKind::Borrow(inner, false) | TypedExprKind::Dereference(inner) => expr = inner,
            _ => return false,
        }
    }
}

/// The element that `value` puts in front of the list that `names` name: `List.cons element list`.
fn prepended<'a>(
    value: &'a TypedExpr,
    names: &[usize],
    module: &CheckedModule,
) -> Option<&'a TypedExpr> {
    let TypedExprKind::Call(callee, arguments) = &value.kind else {
        return None;
    };
    let [element, list] = arguments.as_slice() else {
        return None;
    };
    (called_builtin(module, callee) == Some(Builtin::ListCons) && is_local(list, names))
        .then_some(element)
}

/// The operand of `List.rev operand`, called directly or through `|>`.
fn reversed_operand<'a>(expr: &'a TypedExpr, module: &CheckedModule) -> Option<&'a TypedExpr> {
    let (callee, operand) = match &expr.kind {
        TypedExprKind::Call(callee, arguments) => {
            let [operand] = arguments.as_slice() else {
                return None;
            };
            (callee, operand)
        }
        TypedExprKind::Binary(BinaryOp::Pipe, operand, callee) => (callee, &**operand),
        _ => return None,
    };
    (called_builtin(module, callee) == Some(Builtin::ListReverse)).then_some(operand)
}

/// Whether `expr` is `List.rev (ref local)`.
fn reverses(expr: &TypedExpr, local: usize, module: &CheckedModule) -> bool {
    reversed_operand(expr, module).is_some_and(|operand| {
        matches!(&operand.kind, TypedExprKind::Borrow(list, false) if is_local(list, &[local]))
    })
}

/// Whether `expr` mentions the list `local` once, as the operand of a `List.rev` that runs at most
/// once: the reversal is in no loop and no function value of `expr`.
fn reverses_once(expr: &TypedExpr, local: usize, module: &CheckedModule) -> bool {
    fn runs(expr: &TypedExpr, local: usize, module: &CheckedModule) -> bool {
        let repeats = is_loop(expr)
            || matches!(
                expr.kind,
                TypedExprKind::Lambda(_) | TypedExprKind::Closure(..)
            );
        reverses(expr, local, module)
            || (!repeats
                && expr
                    .children()
                    .into_iter()
                    .any(|child| runs(child, local, module)))
    }
    call_specialization::count_mentions(expr, local) == 1 && runs(expr, local, module)
}

/// Whether `expr` is a list without elements: the literal, or a local of `empties`.
fn is_empty_list(expr: &TypedExpr, empties: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::List(elements) => elements.is_empty(),
        TypedExprKind::Local(id) => empties.contains(id),
        _ => false,
    }
}

/// Adds the locals of `expr` that never change and hold a list without elements to `empties`.
fn empty_lists(expr: &TypedExpr, empties: &mut BTreeSet<usize>) {
    let TypedExprKind::Block { bindings, result } = &expr.kind else {
        for child in expr.children() {
            empty_lists(child, empties);
        }
        return;
    };
    for (local, init) in bindings {
        empty_lists(init, empties);
        if !local.mutable && is_empty_list(init, empties) {
            empties.insert(local.id);
        }
    }
    empty_lists(result, empties);
}

/// Whether the first binding of an update block is `let acc = local`, the parameter of an inlined
/// folder: `acc` names the accumulator in the rest of the block.
fn alias(bindings: &[(Local, TypedExpr)], names: &[usize]) -> Option<usize> {
    let (local, init) = bindings.first()?;
    (!local.mutable && is_local(init, names)).then_some(local.id)
}

/// A leaf of an update that leaves the loop or the function instead of yielding a value.
fn jumps(value: &TypedExpr) -> bool {
    matches!(
        value.kind,
        TypedExprKind::Break | TypedExprKind::Continue | TypedExprKind::Return(_)
    )
}

/// Whether `operand`, which the body of a loop evaluates, leaves the iteration with a `break` or a
/// `continue` of that loop. `fusion_law::outer_exits` counts every `return` and the `break`s that
/// no loop of `operand` catches, so the two counts differ by those `break`s. A `return` needs no
/// refusal: the function drops the accumulator.
fn leaves_iteration(operand: &TypedExpr) -> bool {
    fusion_law::outer_exits(operand, false) != fusion_law::outer_exits(operand, true)
        || fusion_law::expr_has_outer_continue(operand, false)
}

struct Judge<'a> {
    module: &'a CheckedModule,
    /// The accumulator and, inside the block of an inlined folder, the parameter that holds it.
    names: Vec<usize>,
    /// The locals that may hold a borrow of the accumulator: a binding, a pattern or a loop
    /// variable whose value reads the accumulator or one of these locals ([`Self::bind`]). The
    /// borrow checker lets an update follow such a local that is last read in the value of the
    /// update, which reads it before it replaces the accumulator; a promoted append writes first.
    /// A borrow that is taken before the loop is live for the whole loop, so that the borrow
    /// checker rejects the update (`E1014`) and the scan of the loop finds every such local.
    views: BTreeSet<usize>,
    /// The first update that appends to the accumulator.
    appended: Option<Span>,
    /// The accumulator is a list that a `Vec` replaces (`Promoter::reverse_block`): the code may
    /// only prepend to it, since a `Vec` answers nothing else as the list does.
    reversed: bool,
    /// [`kept_append`] asks: a refusal sets `refused` and the scan goes on, to the appends and
    /// the other updates behind it.
    surveys: bool,
    refused: bool,
    /// An update gives the accumulator a value that does not read it.
    replaced: bool,
}

impl<'a> Judge<'a> {
    fn of(module: &'a CheckedModule, local: usize) -> Self {
        Self {
            module,
            names: vec![local],
            views: BTreeSet::new(),
            appended: None,
            reversed: false,
            surveys: false,
            refused: false,
            replaced: false,
        }
    }

    /// Ends the scan with `refusal`, or notes it when [`kept_append`] asks.
    fn refuse(&mut self, refusal: Refusal) -> Result<(), Refusal> {
        if !self.surveys {
            return Err(refusal);
        }
        self.refused = true;
        Ok(())
    }

    fn mentions(&self, expr: &TypedExpr) -> bool {
        self.names
            .iter()
            .any(|&name| call_specialization::mentions_local(expr, name))
    }

    /// Whether `expr` mentions the accumulator or a local that may hold a borrow of it.
    fn reads(&self, expr: &TypedExpr) -> bool {
        matches!(expr.kind, TypedExprKind::Local(id)
            if self.names.contains(&id) || self.views.contains(&id))
            || expr.children().into_iter().any(|child| self.reads(child))
    }

    /// Whether the value of `expr` may hold a borrow of the accumulator.
    fn lends(&self, expr: &TypedExpr) -> bool {
        expr.ty.carries_loans(&self.module.types()) && self.reads(expr)
    }

    /// Whether what takes `expr` can store a borrow where it leads: in a place that holds borrows
    /// behind an exclusive reference (`ref mut Vec<ref i64>`, the slice `ref mut [ref i64..]`), or
    /// in a mutable cell. A function value leads where the values that it is applied to lead
    /// (`Vec.push_mut item` in a pipe): it cannot hold an exclusive borrow itself (`E1005`).
    fn keeps(&self, expr: &TypedExpr) -> bool {
        let types = self.module.types();
        match &expr.ty {
            Type::Function(..) => expr.children().into_iter().any(|child| self.keeps(child)),
            ty => types.reaches(ty, |part| {
                let writes_borrows = matches!(part, Type::Reference(_, true))
                    && part
                        .dereferenced()
                        .is_some_and(|target| target.carries_loans(&types));
                writes_borrows || part.is_mutable_cell(&types)
            }),
        }
    }

    /// Notes `local` when `source`, which gives it its value, may give it a borrow of the
    /// accumulator. `viewing` says that the local can name the storage of `source` whatever its
    /// type is, as a pattern and a loop variable do.
    fn bind(&mut self, local: &Local, source: &TypedExpr, viewing: bool) {
        if (viewing || local.ty.carries_loans(&self.module.types())) && self.reads(source) {
            self.views.insert(local.id);
        }
    }

    /// Notes the locals that the patterns of `matched` bind to a borrow of the accumulator.
    fn patterns(&mut self, matched: &TypedMatch) {
        let types = self.module.types();
        self.bind(&matched.local, &matched.value, true);
        for arm in &matched.arms {
            for alternative in &arm.alternatives {
                for step in &alternative.steps {
                    if let PatternStep::Bind(local, value) = step {
                        self.bind(local, value, true);
                    }
                }
                for (local, value) in &alternative.bindings {
                    self.bind(local, value, arm.views(local, &types));
                }
            }
        }
    }

    /// Anything in the loop but the value of an update: it only reads the accumulator.
    fn scan(&mut self, expr: &TypedExpr) -> Result<(), Refusal> {
        use TypedExprKind::*;
        match &expr.kind {
            Assign(place, value) if is_local(place, &self.names) => return self.update(value),
            Assign(place, _) | Borrow(place, true) if self.mentions(place) => {
                self.refuse(Refusal::Escapes)?;
            }
            Assign(_, value) if self.lends(value) => self.refuse(Refusal::Escapes)?,
            Local(id) if self.names.contains(id) => return self.refuse(Refusal::Escapes),
            Lambda(_) if self.mentions(expr) => self.refuse(Refusal::Escapes)?,
            Length(value) | StringLength(value) | Borrow(value, false)
                if !self.reversed && is_local(value, &self.names) =>
            {
                return Ok(());
            }
            Index(value, index) if !self.reversed && is_local(value, &self.names) => {
                return self.scan(index);
            }
            Try(_) if self.mentions(expr) => self.refuse(Refusal::InsideTry)?,
            Block { bindings, .. } => {
                for (local, init) in bindings {
                    self.bind(local, init, false);
                }
            }
            Match(matched) => self.patterns(matched),
            ForEach(each) => {
                self.bind(&each.owner, &each.source, true);
                self.bind(&each.local, &each.source, true);
            }
            _ => {}
        }
        let children = expr.children();
        if children.iter().any(|child| self.lends(child))
            && children.iter().any(|child| self.keeps(child))
        {
            self.refuse(Refusal::Escapes)?;
        }
        children.into_iter().try_for_each(|child| self.scan(child))
    }

    /// The value of an update of the accumulator.
    fn update(&mut self, value: &TypedExpr) -> Result<(), Refusal> {
        use TypedExprKind::*;
        if is_local(value, &self.names) {
            return Ok(());
        }
        let mut appended = Vec::new();
        if self.reversed {
            if let Some(element) = prepended(value, &self.names, self.module) {
                if self.mentions(element) {
                    return Err(Refusal::SelfReference);
                }
                self.appended.get_or_insert(value.span);
                return Ok(());
            }
        } else if pieces(value, &self.names, self.module, &mut appended) {
            return self.append(value, &appended);
        }
        match &value.kind {
            Block { bindings, result } => {
                let alias = alias(bindings, &self.names);
                let rest = &bindings[usize::from(alias.is_some())..];
                // The alias holds the value from here on: the block can only name the accumulator
                // again to give it another value, which the append to the alias would not read.
                if alias.is_some()
                    && (rest.iter().any(|(_, init)| self.mentions(init)) || self.mentions(result))
                {
                    self.refuse(Refusal::Escapes)?;
                }
                self.names.extend(alias);
                let outcome = rest
                    .iter()
                    .try_for_each(|(local, init)| {
                        self.bind(local, init, false);
                        self.scan(init)
                    })
                    .and_then(|()| self.update(result));
                if alias.is_some() {
                    self.names.pop();
                }
                outcome
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.scan(condition)?;
                self.update(then_branch)?;
                self.update(else_branch)
            }
            Match(matched) => {
                self.scan(&matched.value)?;
                self.patterns(matched);
                for arm in &matched.arms {
                    for alternative in &arm.alternatives {
                        for step in &alternative.steps {
                            self.scan(step.expression())?;
                        }
                        for (_, init) in &alternative.bindings {
                            self.scan(init)?;
                        }
                    }
                    if let Some(guard) = &arm.guard {
                        self.scan(guard)?;
                    }
                    self.update(&arm.body)?;
                }
                Ok(())
            }
            _ if jumps(value) => self.scan(value),
            _ if self.reversed => Err(Refusal::Escapes),
            _ => {
                if self.surveys && !self.reads(value) {
                    self.replaced = true;
                }
                self.scan(value)
            }
        }
    }

    fn append(&mut self, value: &TypedExpr, appended: &[Piece<'_>]) -> Result<(), Refusal> {
        let reads_accumulator = appended
            .iter()
            .flat_map(Piece::operands)
            .any(|operand| self.reads(operand));
        if reads_accumulator {
            self.refuse(Refusal::SelfReference)?;
        }
        // The operands of the first piece run before any append, as they do in the update.
        let interrupted = appended
            .iter()
            .skip(1)
            .flat_map(Piece::operands)
            .any(leaves_iteration);
        if interrupted {
            self.refuse(Refusal::Interrupted)?;
        }
        if let Type::Array(element) = &value.ty
            && layout::storage_layout(element, self.module).0 == 0
        {
            return self.refuse(Refusal::ZeroSizedElement);
        }
        self.appended.get_or_insert(value.span);
        Ok(())
    }
}

fn is_loop(expr: &TypedExpr) -> bool {
    matches!(
        expr.kind,
        TypedExprKind::While { .. } | TypedExprKind::ForRange(_) | TypedExprKind::ForEach(_)
    )
}

/// Whether a loop of `expr` assigns a `string` or `['a]` local that it does not declare, or `expr`
/// calls `List.rev`: only then is there something to promote.
fn has_candidate(expr: &TypedExpr, module: &CheckedModule) -> bool {
    (is_loop(expr) && !candidates(expr).is_empty())
        || reversed_operand(expr, module).is_some()
        || expr
            .children()
            .into_iter()
            .any(|child| has_candidate(child, module))
}

/// `module` with the accumulators of its loops promoted. A WebAssembly heap with a limit keeps the
/// exact-size updates: a doubled buffer could be refused where the exact one fits.
pub(super) fn run(
    module: Cow<'_, CheckedModule>,
    options: simplify::Options,
) -> Cow<'_, CheckedModule> {
    if options.wasm_limited_heap {
        return module;
    }
    let mut next_local = None;
    let mut promoted = Vec::new();
    let watches = OnceCell::new();
    for (id, function) in module.functions.iter().enumerate() {
        if options.keeps(function) || !has_candidate(&function.body, &module) {
            continue;
        }
        let mut empties = BTreeSet::new();
        empty_lists(&function.body, &mut empties);
        let mut promoter = Promoter {
            module: &module,
            next_local: next_local.get_or_insert_with(|| {
                ce_inline::max_local_id_in_module(&module).saturating_add(1)
            }),
            empties,
            watches: &watches,
            changed: false,
        };
        let mut body = function.body.clone();
        promoter.visit(&mut body, false);
        if promoter.changed {
            promoted.push((id, body));
        }
    }
    if promoted.is_empty() {
        return module;
    }
    let mut owned = module.into_owned();
    for (id, body) in promoted {
        owned.replace_body(id, body);
    }
    Cow::Owned(owned)
}

fn unit(span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Unit,
        ty: Type::Unit,
        span,
    }
}

fn read(local: usize, ty: &Type, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Local(local),
        ty: ty.clone(),
        span,
    }
}

fn borrow(place: TypedExpr, mutable: bool) -> TypedExpr {
    TypedExpr {
        ty: Type::Reference(Box::new(place.ty.clone()), mutable),
        span: place.span,
        kind: TypedExprKind::Borrow(Box::new(place), mutable),
    }
}

fn rename(expr: &mut TypedExpr, from: usize, to: usize) {
    if let TypedExprKind::Local(id) = &mut expr.kind
        && *id == from
    {
        *id = to;
    }
    expr.try_for_each_child_mut(&mut |child| {
        rename(child, from, to);
        Ok(())
    })
    .expect("infallible child scan");
}

/// Puts `with` where `expr` reverses the list `local` ([`reverses_once`]). A local in the place of
/// a reversed temporary is borrowed as the place that it is.
fn splice(
    expr: &mut TypedExpr,
    local: usize,
    module: &CheckedModule,
    with: &mut Option<TypedExpr>,
) {
    if reverses(expr, local, module) {
        *expr = with.take().expect("a list that is reversed once");
        return;
    }
    expr.try_for_each_child_mut(&mut |child| {
        splice(child, local, module, with);
        Ok(())
    })
    .expect("infallible child scan");
    if let TypedExprKind::BorrowOperand(operand) = &mut expr.kind
        && is_local(operand, &[local])
    {
        let place = std::mem::replace(operand.as_mut(), unit(expr.span));
        *expr = borrow(place, false);
    }
}

struct Promoter<'a> {
    module: &'a CheckedModule,
    next_local: &'a mut usize,
    /// The locals of the function that never change and hold a list without elements.
    empties: BTreeSet<usize>,
    /// `io_direct::watches` of the module, read by the first list whose drops it decides.
    watches: &'a OnceCell<bool>,
    changed: bool,
}

impl Promoter<'_> {
    fn fresh(&mut self, name: &str, ty: Type, mutable: bool, span: Span) -> Local {
        let id = *self.next_local;
        *self.next_local = id.saturating_add(1);
        Local {
            id,
            ty,
            name: name.to_owned(),
            mutable,
            span,
            provenance: Provenance::Generated,
        }
    }

    /// Promotes the accumulators of `expr`, an outer loop before the loops inside it.
    fn visit(&mut self, expr: &mut TypedExpr, inside_try: bool) {
        self.reverse_operand(expr);
        self.reverse_block(expr);
        let mut promoted = Vec::new();
        if is_loop(expr) {
            for (local, ty) in candidates(expr) {
                if judge(expr, local, self.module, inside_try).is_err() {
                    continue;
                }
                let capacity = self.fresh("$accum_cap", Type::I64, true, expr.span);
                let buffer = Buffer {
                    local,
                    ty,
                    capacity: capacity.id,
                };
                self.rewrite(expr, Accumulator::Buffer(&buffer));
                promoted.push((capacity, buffer));
            }
        }
        let inside_try = inside_try || matches!(expr.kind, TypedExprKind::Try(_));
        expr.try_for_each_child_mut(&mut |child| {
            self.visit(child, inside_try);
            Ok(())
        })
        .expect("infallible child scan");
        if promoted.is_empty() {
            return;
        }
        self.changed = true;
        let span = expr.span;
        let mut bindings = Vec::with_capacity(2 * promoted.len() + 1);
        for (capacity, _) in &promoted {
            let zero = TypedExpr {
                kind: TypedExprKind::Int(0),
                ty: Type::I64,
                span,
            };
            bindings.push((capacity.clone(), zero));
        }
        let ran = self.fresh("$accum_loop", Type::Unit, false, span);
        bindings.push((ran, std::mem::replace(expr, unit(span))));
        for (_, buffer) in &promoted {
            let fitted = self.fresh("$accum_fit", Type::Unit, false, span);
            bindings.push((fitted, buffer.fit(span)));
        }
        expr.kind = TypedExprKind::Block {
            bindings,
            result: Box::new(unit(span)),
        };
    }

    /// `List.rev` of the temporary that a block chain yields ([`Self::reverse_chain`]): the chain
    /// yields the reversed list itself.
    fn reverse_operand(&mut self, expr: &mut TypedExpr) {
        let Some(operand) = reversed_operand(expr, self.module) else {
            return;
        };
        let TypedExprKind::BorrowOperand(chain) = &operand.kind else {
            return;
        };
        let mut chain = TypedExpr::clone(chain);
        if self.reverse_chain(&mut chain) {
            *expr = chain;
        }
    }

    /// The lists that the block `expr` declares and reverses once, after the last statement that
    /// mentions them otherwise:
    ///
    /// - `let mut acc = [||]`, statements that only prepend to `acc`, `List.rev (ref acc)`;
    /// - `let list = <block chain>`, `List.rev (ref list)` ([`Self::reverse_chain`]).
    ///
    /// The prepends become pushes on a `Vec`, whose elements are the reversed list in order.
    fn reverse_block(&mut self, expr: &mut TypedExpr) {
        let TypedExprKind::Block { bindings, result } = &mut expr.kind else {
            return;
        };
        for index in 0..bindings.len() {
            let (declared, later) = bindings.split_at_mut(index + 1);
            let (local, init) = &mut declared[index];
            if !matches!(local.ty, Type::List(_)) {
                continue;
            }
            let list = local.id;
            let mut rest: Vec<&mut TypedExpr> = later.iter_mut().map(|(_, init)| init).collect();
            rest.push(&mut **result);
            let Some(reversal) = rest
                .iter()
                .position(|statement| reverses_once(statement, list, self.module))
            else {
                continue;
            };
            let (updates, used) = rest.split_at_mut(reversal);
            let [reversing, after @ ..] = used else {
                continue;
            };
            if after
                .iter()
                .any(|statement| call_specialization::mentions_local(statement, list))
            {
                continue;
            }
            let span = reversing.span;
            let reversed = if local.mutable {
                let Some((vector, element)) =
                    self.vector(local, init, updates.iter().map(|s| &**s))
                else {
                    continue;
                };
                let accumulator = Accumulator::Reversed {
                    list,
                    vector: &vector,
                    element: &element,
                };
                for statement in updates.iter_mut() {
                    self.rewrite(statement, accumulator);
                }
                self.finish(&vector, &element, span)
            } else {
                let unused = updates
                    .iter()
                    .all(|statement| !call_specialization::mentions_local(statement, list));
                if !unused || !self.reverse_chain(init) {
                    continue;
                }
                read(list, &local.ty, span)
            };
            splice(reversing, list, self.module, &mut Some(reversed));
            self.changed = true;
        }
    }

    /// Makes the block chain `expr`, a block or the blocks that yield one another's value, yield
    /// its list reversed, and says whether it did. The last block of the chain ends in
    /// `let mut state = [||]`, statements that only prepend to `state`, and `state`: the shape
    /// that `Array.fold` has once the folder is inlined.
    fn reverse_chain(&mut self, expr: &mut TypedExpr) -> bool {
        let span = expr.span;
        let TypedExprKind::Block { bindings, result } = &mut expr.kind else {
            return false;
        };
        if matches!(result.kind, TypedExprKind::Block { .. }) {
            return self.reverse_chain(result);
        }
        let TypedExprKind::Local(list) = result.kind else {
            return false;
        };
        let Some(index) = bindings.iter().position(|(local, _)| local.id == list) else {
            return false;
        };
        let (declared, updates) = bindings.split_at_mut(index + 1);
        let (local, init) = &mut declared[index];
        let Some((vector, element)) =
            self.vector(local, init, updates.iter().map(|(_, init)| init))
        else {
            return false;
        };
        let accumulator = Accumulator::Reversed {
            list,
            vector: &vector,
            element: &element,
        };
        for (_, statement) in updates.iter_mut() {
            self.rewrite(statement, accumulator);
        }
        **result = self.finish(&vector, &element, span);
        self.changed = true;
        true
    }

    /// Declares an empty `Vec` in the place of the list of the binding `local = init` and yields
    /// its local and the element type, when the list may change, starts without elements and
    /// `updates` only prepend to it. A list drops its elements from the last prepended one and the
    /// `Vec` from the first pushed one, so a list of function values stays where the program can see
    /// the drops of what they captured (`io_direct::watches`).
    fn vector<'e>(
        &mut self,
        local: &mut Local,
        init: &mut TypedExpr,
        updates: impl Iterator<Item = &'e TypedExpr>,
    ) -> Option<(Local, Type)> {
        let Type::List(element) = &local.ty else {
            return None;
        };
        if !local.mutable || !is_empty_list(init, &self.empties) {
            return None;
        }
        if io_direct::seen_to_drop(element, &self.module.types())
            && *self.watches.get_or_init(|| io_direct::watches(self.module))
        {
            return None;
        }
        let mut reader = Judge {
            reversed: true,
            ..Judge::of(self.module, local.id)
        };
        for statement in updates {
            reader.scan(statement).ok()?;
        }
        reader.appended?;
        let element = Type::clone(element);
        let vector = self.fresh(
            "$accum_list",
            Type::Vec(Box::new(element.clone())),
            true,
            local.span,
        );
        *init = fusion_law::make_vec_empty(element.clone(), init.span);
        *local = vector.clone();
        Some((vector, element))
    }

    /// The list of the elements of `vector`, the first pushed first: the reverse of the list that
    /// the pushes would have prepended to.
    fn finish(&mut self, vector: &Local, element: &Type, span: Span) -> TypedExpr {
        let items = self.fresh(
            "$accum_items",
            Type::Array(Box::new(element.clone())),
            false,
            span,
        );
        let list = Type::List(Box::new(element.clone()));
        let borrowed = borrow(read(items.id, &items.ty, span), false);
        let converted = fusion_law::make_builtin_call(
            Builtin::ArrayToList,
            vec![element.clone()],
            vec![borrowed.ty.clone()],
            list.clone(),
            vec![borrowed],
            span,
        );
        let moved = fusion_law::make_vec_into_array(element.clone(), vector, span);
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(items, moved)],
                result: Box::new(converted),
            },
            ty: list,
            span,
        }
    }

    /// Replaces the updates of `accumulator` in `expr`, which a [`Judge`] accepted.
    fn rewrite(&mut self, expr: &mut TypedExpr, accumulator: Accumulator<'_>) {
        if let TypedExprKind::Assign(place, value) = &mut expr.kind
            && is_local(place, &[accumulator.local()])
        {
            let value = std::mem::replace(value.as_mut(), unit(expr.span));
            *expr = self.statement(value, accumulator);
            return;
        }
        expr.try_for_each_child_mut(&mut |child| {
            self.rewrite(child, accumulator);
            Ok(())
        })
        .expect("infallible child scan");
    }

    /// The statement that does what `accumulator = value` does; `Judge::update` reads `value` the
    /// same way.
    fn statement(&mut self, mut value: TypedExpr, accumulator: Accumulator<'_>) -> TypedExpr {
        use TypedExprKind::*;
        let span = value.span;
        let names = [accumulator.local()];
        if is_local(&value, &names) {
            return unit(span);
        }
        match accumulator {
            Accumulator::Buffer(buffer) => {
                let mut appended = Vec::new();
                if pieces(&value, &names, self.module, &mut appended) {
                    return self.append(&appended, buffer, span);
                }
            }
            Accumulator::Reversed {
                vector, element, ..
            } => {
                if let Some(pushed) = prepended(&value, &names, self.module) {
                    let pushed = TypedExpr::clone(pushed);
                    return fusion_law::make_vec_push_mut(element.clone(), pushed, vector, span);
                }
            }
        }
        match &mut value.kind {
            Block { bindings, result } => {
                if let Some(alias) = alias(bindings, &names) {
                    bindings.remove(0);
                    for (_, init) in bindings.iter_mut() {
                        rename(init, alias, names[0]);
                    }
                    rename(result, alias, names[0]);
                }
                for (_, init) in bindings.iter_mut() {
                    self.rewrite(init, accumulator);
                }
                let last = std::mem::replace(result.as_mut(), unit(span));
                **result = self.statement(last, accumulator);
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite(condition, accumulator);
                for branch in [then_branch, else_branch] {
                    let taken = std::mem::replace(branch.as_mut(), unit(span));
                    **branch = self.statement(taken, accumulator);
                }
            }
            Match(matched) => {
                self.rewrite(&mut matched.value, accumulator);
                for arm in &mut matched.arms {
                    for alternative in &mut arm.alternatives {
                        for step in &mut alternative.steps {
                            let (PatternStep::Test(tested) | PatternStep::Bind(_, tested)) = step;
                            self.rewrite(tested, accumulator);
                        }
                        for (_, init) in &mut alternative.bindings {
                            self.rewrite(init, accumulator);
                        }
                    }
                    if let Some(guard) = &mut arm.guard {
                        self.rewrite(guard, accumulator);
                    }
                    let body = std::mem::replace(&mut arm.body, unit(span));
                    arm.body = self.statement(body, accumulator);
                }
            }
            _ => {
                self.rewrite(&mut value, accumulator);
                return match accumulator {
                    Accumulator::Buffer(buffer) if !jumps(&value) => self.replace(value, buffer),
                    // `Judge::update` accepts no other leaf than a jump for a reversed list.
                    _ => value,
                };
            }
        }
        value.ty = Type::Unit;
        value
    }

    /// `accumulator = value` for a value that is no append: the new buffer is exactly as large as
    /// the value.
    fn replace(&mut self, value: TypedExpr, accumulator: &Buffer) -> TypedExpr {
        let span = value.span;
        let assign = |place: TypedExpr, value: TypedExpr| TypedExpr {
            kind: TypedExprKind::Assign(Box::new(place), Box::new(value)),
            ty: Type::Unit,
            span,
        };
        let zero = TypedExpr {
            kind: TypedExprKind::Int(0),
            ty: Type::I64,
            span,
        };
        let stored = self.fresh("$accum_set", Type::Unit, false, span);
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(
                    stored,
                    assign(read(accumulator.local, &accumulator.ty, span), value),
                )],
                result: Box::new(assign(read(accumulator.capacity, &Type::I64, span), zero)),
            },
            ty: Type::Unit,
            span,
        }
    }

    /// The appends of `appended` in order. An operand that is a value is bound first: a call of a
    /// builtin takes its references from places.
    fn append(&mut self, appended: &[Piece<'_>], accumulator: &Buffer, span: Span) -> TypedExpr {
        use TypedExprKind::*;
        let mut bindings = Vec::new();
        for piece in appended {
            let call = match piece {
                Piece::Text(operand) => {
                    let text = match &operand.kind {
                        ReferenceOperand(reference) if matches!(&reference.ty, Type::Reference(of, false) if **of == Type::String) => {
                            TypedExpr::clone(reference)
                        }
                        ReferenceOperand(reference) => borrow(
                            TypedExpr {
                                kind: Dereference(reference.clone()),
                                ty: Type::String,
                                span: reference.span,
                            },
                            false,
                        ),
                        _ => self.bound(TypedExpr::clone(operand), &mut bindings),
                    };
                    accumulator.append_text(text, span)
                }
                Piece::Interpolation(interpolation) => {
                    let rest = TypedExpr {
                        kind: Interpolated(Box::new(TypedInterpolation {
                            texts: interpolation.texts[1..].to_vec(),
                            holes: interpolation.holes[1..].to_vec(),
                        })),
                        ty: Type::String,
                        span,
                    };
                    let text = self.bound(rest, &mut bindings);
                    accumulator.append_text(text, span)
                }
                Piece::Items(items) => match &items.kind {
                    BorrowOperand(inner) => match &inner.kind {
                        Array(elements) if elements.len() == 1 => {
                            accumulator.push(elements[0].clone(), span)
                        }
                        _ => {
                            let items = self.bound(TypedExpr::clone(inner), &mut bindings);
                            accumulator.extend(items, span)
                        }
                    },
                    _ => accumulator.extend(TypedExpr::clone(items), span),
                },
            };
            let done = self.fresh("$accum_step", Type::Unit, false, span);
            bindings.push((done, call));
        }
        TypedExpr {
            kind: Block {
                bindings,
                result: Box::new(unit(span)),
            },
            ty: Type::Unit,
            span,
        }
    }

    /// A shared borrow of a new local that holds `value`.
    fn bound(&mut self, value: TypedExpr, bindings: &mut Vec<(Local, TypedExpr)>) -> TypedExpr {
        let span = value.span;
        let local = self.fresh("$accum_piece", value.ty.clone(), false, span);
        let place = read(local.id, &local.ty, span);
        bindings.push((local, value));
        borrow(place, false)
    }
}

/// A promoted accumulator, by the form that its updates take.
#[derive(Clone, Copy)]
enum Accumulator<'a> {
    /// The appends write into the spare capacity of the buffer.
    Buffer(&'a Buffer),
    /// The prepends to `list` push `element` values on `vector`, which takes its place.
    Reversed {
        list: usize,
        vector: &'a Local,
        element: &'a Type,
    },
}

impl Accumulator<'_> {
    /// The local that the updates assign.
    fn local(self) -> usize {
        match self {
            Self::Buffer(buffer) => buffer.local,
            Self::Reversed { list, .. } => list,
        }
    }
}

/// A `string` or `['a]` accumulator and the local that holds the capacity of its buffer.
struct Buffer {
    local: usize,
    ty: Type,
    capacity: usize,
}

impl Buffer {
    /// `builtin` applied to `operands` and then `ref mut capacity`, `ref mut accumulator`.
    fn call(&self, builtin: Builtin, mut operands: Vec<TypedExpr>, span: Span) -> TypedExpr {
        operands.push(borrow(read(self.capacity, &Type::I64, span), true));
        operands.push(borrow(read(self.local, &self.ty, span), true));
        let types = match &self.ty {
            Type::Array(element) => vec![(**element).clone()],
            _ => Vec::new(),
        };
        let parameters = operands.iter().map(|operand| operand.ty.clone()).collect();
        fusion_law::make_builtin_call(builtin, types, parameters, Type::Unit, operands, span)
    }

    fn append_text(&self, text: TypedExpr, span: Span) -> TypedExpr {
        self.call(Builtin::AccumStringAppend, vec![text], span)
    }

    fn push(&self, element: TypedExpr, span: Span) -> TypedExpr {
        self.call(Builtin::AccumArrayPush, vec![element], span)
    }

    fn extend(&self, items: TypedExpr, span: Span) -> TypedExpr {
        self.call(Builtin::AccumArrayExtend, vec![items], span)
    }

    fn fit(&self, span: Span) -> TypedExpr {
        let builtin = match self.ty {
            Type::Array(_) => Builtin::AccumArrayFit,
            _ => Builtin::AccumStringFit,
        };
        self.call(builtin, Vec::new(), span)
    }
}

impl FunctionEmitter<'_, '_> {
    /// The body of a primitive of the accumulator promotion. The capacity slot holds the elements
    /// (bytes for a string) of the buffer, or 0 for a buffer that is exactly as large as the value.
    pub(super) fn accumulator_builtin(&mut self, instance: &BuiltinInstance) -> String {
        match instance.builtin {
            Builtin::AccumArrayPush => {
                let element = &instance.types[0];
                let array = self.accumulator_array("%arg1", "%arg2");
                // A capacity of 0 is below every length, so an exact buffer takes the growing path.
                let room = self.value(format!("icmp ult i64 {}, {}", array.length, array.stored));
                let ready = self.block.clone();
                let grow = self.label();
                let append = self.label();
                self.branch(&room, &append, &grow);
                self.begin(&grow);
                // The buffer is full or exact here, so it holds `length` elements, which is what
                // the shared `cold noinline` helper of `Vec.push` takes. The helper keeps the
                // growth out of the wrapper, so that Clang inlines the wrapper into the loop.
                self.globals.vec_grow_one = true;
                let llvm = self.ty(element);
                let grown = self.value(format!(
                    "call {{ ptr, i64 }} @tz.vec.grow_one(ptr {}, i64 {}, i64 ptrtoint (ptr getelementptr ({llvm}, ptr null, i32 1) to i64))",
                    array.data, array.length
                ));
                let moved = self.value(format!("extractvalue {{ ptr, i64 }} {grown}, 0"));
                let held = self.value(format!("extractvalue {{ ptr, i64 }} {grown}, 1"));
                self.instruction(format!("store ptr {moved}, ptr {}", array.slot));
                self.instruction(format!("store i64 {held}, ptr %arg1"));
                let grown = self.block.clone();
                self.jump(&append);
                self.begin(&append);
                let buffer = self.value(format!(
                    "phi ptr [ {}, %{ready} ], [ {moved}, %{grown} ]",
                    array.data
                ));
                let slot = self.element_pointer(element, &buffer, &array.length);
                self.instruction(format!("store {llvm} %arg0, ptr {slot}"));
                let length = self.value(format!("add i64 {}, 1", array.length));
                self.instruction(format!("store i64 {length}, ptr {}", array.length_field));
            }
            Builtin::AccumArrayExtend => {
                let element = &instance.types[0];
                let source = self.value("extractvalue %tz.array %arg0, 0");
                let count = self.value("extractvalue %tz.array %arg0, 1");
                let array = self.accumulator_array("%arg1", "%arg2");
                let room = self.value(format!("sub i64 9223372036854775807, {}", array.length));
                let bounded = self.value(format!("icmp ule i64 {count}, {room}"));
                self.guard(&bounded, TrapKind::AllocationSize);
                let length = self.value(format!("add i64 {}, {count}", array.length));
                let fits = self.value(format!("icmp ule i64 {length}, {}", array.stored));
                let ready = self.block.clone();
                let grow = self.label();
                let append = self.label();
                self.branch(&fits, &append, &grow);
                self.begin(&grow);
                let moved = self.accumulator_grow(element, &array, &length, "%arg1");
                let grown = self.block.clone();
                self.jump(&append);
                self.begin(&append);
                let buffer = self.value(format!(
                    "phi ptr [ {}, %{ready} ], [ {moved}, %{grown} ]",
                    array.data
                ));
                let slot = self.element_pointer(element, &buffer, &array.length);
                // The judge keeps the accumulator and the borrows of it out of the appended operand,
                // so the two do not overlap.
                self.clone_slots(element, &slot, &source, &count);
                self.instruction(format!("store i64 {length}, ptr {}", array.length_field));
            }
            Builtin::AccumArrayFit => {
                let element = &instance.types[0];
                let stored = self.value("load i64, ptr %arg0");
                self.instruction("store i64 0, ptr %arg0");
                let length_field =
                    self.value("getelementptr inbounds %tz.array, ptr %arg1, i32 0, i32 1");
                let length = self.value(format!("load i64, ptr {length_field}"));
                // A capacity above the length comes from an append, so the array is not empty and
                // its buffer does not shrink to the block of no bytes.
                let spare = self.value(format!("icmp ugt i64 {stored}, {length}"));
                let shrink = self.label();
                let done = self.label();
                self.branch(&spare, &shrink, &done);
                self.begin(&shrink);
                let data = self.value("load ptr, ptr %arg1");
                let llvm = self.ty(element);
                let held = self.allocation_size(&llvm, &stored);
                let used = self.allocation_size(&llvm, &length);
                let fitted = self.value(format!(
                    "call ptr @tz.realloc(ptr {data}, i64 {held}, i64 {used})"
                ));
                self.instruction(format!("store ptr {fitted}, ptr %arg1"));
                self.jump(&done);
                self.begin(&done);
            }
            Builtin::AccumStringAppend => {
                let text = self.value("load %tz.string, ptr %arg0");
                self.instruction(format!(
                    "call void @tz.string.cap.append(ptr %arg2, ptr %arg1, %tz.string {text})"
                ));
            }
            Builtin::AccumStringFit => {
                self.instruction("call void @tz.string.cap.fit(ptr %arg1, ptr %arg0)");
            }
            _ => unreachable!("a primitive of the accumulator promotion"),
        }
        "0".into()
    }

    /// The fields of the array in the slot `array` and what the slot `capacity` holds.
    fn accumulator_array(&mut self, capacity: &str, array: &str) -> AccumulatorArray {
        let data = self.value(format!("load ptr, ptr {array}"));
        let length_field = self.value(format!(
            "getelementptr inbounds %tz.array, ptr {array}, i32 0, i32 1"
        ));
        let length = self.value(format!("load i64, ptr {length_field}"));
        let stored = self.value(format!("load i64, ptr {capacity}"));
        AccumulatorArray {
            slot: array.to_owned(),
            data,
            length_field,
            length,
            stored,
        }
    }

    /// Moves the elements of `array` to a buffer for `required` elements or more, by the growth
    /// rule of `Vec`, and stores the buffer and its capacity. The value is the buffer.
    fn accumulator_grow(
        &mut self,
        element: &Type,
        array: &AccumulatorArray,
        required: &str,
        capacity: &str,
    ) -> String {
        let exact = self.value(format!("icmp eq i64 {}, 0", array.stored));
        let held = self.value(format!(
            "select i1 {exact}, i64 {}, i64 {}",
            array.length, array.stored
        ));
        let vector = self.make_vector(&array.data, &array.length, &held);
        let grown = self.grow_vector(element, &vector, required);
        let moved = self.value(format!("extractvalue %tz.vec {grown}, 0"));
        let held = self.value(format!("extractvalue %tz.vec {grown}, 2"));
        self.instruction(format!("store ptr {moved}, ptr {}", array.slot));
        self.instruction(format!("store i64 {held}, ptr {capacity}"));
        moved
    }
}

/// What `FunctionEmitter::accumulator_array` reads of a promoted array.
struct AccumulatorArray {
    slot: String,
    data: String,
    length_field: String,
    length: String,
    /// The elements that the buffer holds, or 0 for a buffer of exactly `length` elements.
    stored: String,
}
