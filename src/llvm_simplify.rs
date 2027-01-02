//! PR70: Generic typed-AST simplification pass (Phase 1: Rules A-F, Phase 2: Rules G-H).
//!
//! Runs after `ce_inline::inline_std_sync_ces` and `io_direct::run_direct_io`, before reachability
//! and emission tables are built. Rewrites existing `TypedExpr` trees in place without introducing
//! any new intermediate representation:
//! - Rule A: records immutable known function values, field paths of record/tuple literals, and
//!   immutable `!needs_drop` known union constructors.
//! - Rule B: propagates known function values out of blocks (hoisting `!needs_drop` bindings when
//!   allowed).
//! - Rule C: resolves saturated, partial, chained, piped, and over-applied calls to known functions.
//! - Rule D: inlines non-recursive `$lambda` calls, calls receiving known function arguments,
//!   immediately applied calls returning function values, and small union-match scrutinees/bodies,
//!   preserving evaluation and drop order.
//! - Rule E: embeds known function captures into cloned `$lambda` functions.
//! - Rule F: drops unused pure immutable bindings, folds trivial wrapper blocks, and forwards a
//!   trailing immutable `!needs_drop` binding directly into a following `match` scrutinee.
//! - Rule G: eliminates or narrows `match` over a known union constructor or constructor local.
//! - Rule H: pushes a union-tag `match` into the tails of an `if`/`match` scrutinee when safe.
//!
//! PB57: every copy of a function body is an instance of `crate::inlined::Inlined`, which keeps
//! the positions that traps, debug locations, coverage counters and overflow sites report, and
//! keeps the last uses of two copies of one body apart.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    Builtin, BuiltinInstance, CheckedFunction, CheckedModule, FunctionParameters, FunctionRef,
    Local, ModuleOrigin, PatternStep, Signature, Type, TypeContext, TypedExpr, TypedExprKind,
    TypedMatch, TypedMatchArm,
};
use crate::diagnostic::{Diagnostic, DiagnosticKind, Span};
use crate::optimization_report::{self, Budget};
use crate::syntax::{BinaryOp, InlineHint, Provenance, UnaryOp, Visibility};

use super::{
    FunctionEmitter, call_specialization, ce_inline, cpu_kernel, escape, fusion_law, io_direct,
    traps,
};
use crate::inlined::Inlined;

fn expr_may_jump(expr: &TypedExpr, caught: bool) -> bool {
    FunctionEmitter::expr_contains_jump(expr) || (caught && ce_inline::raises(expr))
}

/// Environment variable selecting whether typed-AST simplification runs in driver builds.
pub const ENVIRONMENT_VARIABLE: &str = "TSUZURI_SIMPLIFY";

/// Driver mode for [`ENVIRONMENT_VARIABLE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimplifyMode {
    Off,
    /// Default (PB60 D1 Plan A): runs `Effort::Full` at `-O1`..`-O3`, `Effort::Size` at
    /// `-Os`/`-Oz`, and `Effort::Light` in `-O0` `tsuzuri test` (without `-g`). Regular `-O0`
    /// `build` remains un-simplified under `on` and uses `Effort::Light` only with `light`.
    #[default]
    On,
    /// `on`, and a `-O0` `build` without `-g` also runs [`Effort::Light`] (PB58 / PB60).
    Light,
}

impl SimplifyMode {
    pub const DEFAULT: Self = Self::On;

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Light => "light",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Off, Self::On, Self::Light]
            .into_iter()
            .find(|mode| mode.name() == text)
    }

    /// Reads `TSUZURI_SIMPLIFY`; unset or empty defaults to `on`. Any other value is an error.
    pub fn from_environment() -> Result<Self, Diagnostic> {
        let invalid = |value: &str| {
            Diagnostic::of(
                DiagnosticKind::EnvironmentSettingInvalid,
                format!("{ENVIRONMENT_VARIABLE} must be off, on or light, not '{value}'"),
                Span::default(),
            )
        };
        match std::env::var(ENVIRONMENT_VARIABLE) {
            Ok(value) if value.is_empty() => Ok(Self::DEFAULT),
            Ok(value) => Self::parse(&value).ok_or_else(|| invalid(&value)),
            Err(std::env::VarError::NotPresent) => Ok(Self::DEFAULT),
            Err(std::env::VarError::NotUnicode(value)) => Err(invalid(&value.to_string_lossy())),
        }
    }
}

/// How much the passes do for the optimization level of a build (PB58).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Effort {
    /// `-O1` to `-O3`: every rule.
    #[default]
    Full,
    /// `-Os` and `-Oz`: only a function in which a pipeline is fused keeps what the passes made
    /// of it. Simplification adds no more nodes than the function has, fusion copies neither the
    /// element of a producer nor the body of a consumer, and no accumulator gets a buffer (PS01).
    Size,
    /// `-O0` in `tsuzuri test` (without `-g`) by default, and `-O0` `build` (without `-g`) with
    /// `TSUZURI_SIMPLIFY=light` (PB58 / PB60): every rule but the buffers of accumulators (PS01).
    Light,
}

impl Effort {
    /// The nodes that the rewrite of a body of `base_nodes` nodes may add.
    fn added_nodes(self, base_nodes: usize) -> usize {
        match self {
            Self::Full | Self::Light => base_nodes.saturating_mul(4).max(MIN_ADDED_NODES_BUDGET),
            Self::Size => base_nodes.max(MIN_ADDED_NODES_BUDGET / 4),
        }
    }

    /// The effort of the build that this thread emits ([`EffortScope`]).
    pub(super) fn current() -> Self {
        EFFORT.get()
    }
}

thread_local! {
    static EFFORT: std::cell::Cell<Effort> = const { std::cell::Cell::new(Effort::Full) };
}

/// While it is alive, the passes of an emission on this thread run with the effort it was entered
/// with. The driver and the test runner enter it for a build whose level is not `-O1` to `-O3`.
#[must_use = "the effort applies only while the scope is alive"]
pub struct EffortScope(Effort);

impl EffortScope {
    pub fn enter(effort: Effort) -> Self {
        Self(EFFORT.replace(effort))
    }
}

impl Drop for EffortScope {
    fn drop(&mut self) {
        EFFORT.set(self.0);
    }
}

/// Target and instrumentation flags supplied to [`run`].
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Options {
    pub wasm: bool,
    pub wasm_limited_heap: bool,
    pub memory64: bool,
    /// `tsuzuri test --coverage` (PB57): the bodies that coverage counts keep the shape that
    /// their counters were planned for. No pass rewrites them, and none copies them.
    pub coverage: bool,
    /// The integer overflow report is on (PB57): fusion keeps the arithmetic that the report
    /// covers in the order that it runs without fusion.
    pub overflow: bool,
    /// `-g` debug information is on (GE35): record replaced inlined parameter bindings so
    /// debuggers can display them in inlined frames without changing non-debug IR.
    pub debug: bool,
    pub effort: Effort,
}

impl Options {
    /// Whether the passes leave `function` as it is: a coverage build counts its regions.
    pub(super) fn keeps(self, function: &CheckedFunction) -> bool {
        self.coverage && crate::coverage::counted(function)
    }
}

const INLINE_BODY_NODES: usize = 256;
const SMALL_BODY_NODES: usize = 64;
const SCRUTINEE_BODY_NODES: usize = 192;
const DUPLICATE_ARM_NODES: usize = 32;
const LOOP_DUPLICATE_ARM_NODES: usize = 96;
const MAX_DEPTH: usize = 48;
const MAX_NEW_LAMBDAS: usize = 4_096;
const MIN_ADDED_NODES_BUDGET: usize = 2_048;
const MAX_CHOICE_ARMS: usize = 4;
const MAX_SIMPLIFY_ROUNDS: usize = 4;

#[derive(Clone, Debug)]
enum Atom {
    Int(u128, Type, Span),
    Float(String, Type, Span),
    Bool(bool, Span),
    Unit(Span),
    Local(usize, Type, Span),
}

impl Atom {
    fn to_expr(&self) -> TypedExpr {
        match self {
            Atom::Int(v, ty, span) => TypedExpr {
                kind: TypedExprKind::Int(*v),
                ty: ty.clone(),
                span: *span,
            },
            Atom::Float(v, ty, span) => TypedExpr {
                kind: TypedExprKind::Float(v.clone()),
                ty: ty.clone(),
                span: *span,
            },
            Atom::Bool(v, span) => TypedExpr {
                kind: TypedExprKind::Bool(*v),
                ty: Type::Bool,
                span: *span,
            },
            Atom::Unit(span) => TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: *span,
            },
            Atom::Local(id, ty, span) => TypedExpr {
                kind: TypedExprKind::Local(*id),
                ty: ty.clone(),
                span: *span,
            },
        }
    }

    fn local_id(&self) -> Option<usize> {
        match self {
            Atom::Local(id, _, _) => Some(*id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum KnownArg {
    Atom(Atom),
    /// PS06 (FP-C08): immutable `Copy` local with `!drop_runs_code` that the closure body only
    /// reads (`table/let-capture`).
    ReadOnlyLocal(usize, Type, Span),
    /// PS06 (FP-C04/FP-C06): immutable local (including a `drop_runs_code` callback parameter)
    /// captured by a literal `$lambda` passed directly to an inlined HOF (`param_direct`,
    /// `param_wrapped`); `inline_call` stages `let $cap = Local(id)` in `pre_slots` to preserve
    /// exact drop timing.
    ScopedLocal(usize, Type, Span),
    Known(Known),
}

impl KnownArg {
    fn collect_local_leaves(&self, out: &mut Vec<(usize, Type, Span)>) {
        match self {
            KnownArg::Atom(Atom::Local(id, ty, span))
            | KnownArg::ReadOnlyLocal(id, ty, span)
            | KnownArg::ScopedLocal(id, ty, span) => out.push((*id, ty.clone(), *span)),
            KnownArg::Atom(_) => {}
            KnownArg::Known(k) => k.collect_local_leaves(out),
        }
    }

    fn replace_local_leaves(&mut self, map: &BTreeMap<usize, usize>) {
        match self {
            KnownArg::Atom(Atom::Local(id, _, _))
            | KnownArg::ReadOnlyLocal(id, _, _)
            | KnownArg::ScopedLocal(id, _, _) => {
                if let Some(&mapped) = map.get(id) {
                    *id = mapped;
                }
            }
            KnownArg::Atom(_) => {}
            KnownArg::Known(k) => k.replace_local_leaves(map),
        }
    }

    fn mentions_any(&self, locals: &BTreeSet<usize>) -> bool {
        match self {
            KnownArg::Atom(atom) => atom.local_id().is_some_and(|id| locals.contains(&id)),
            KnownArg::ReadOnlyLocal(id, _, _) | KnownArg::ScopedLocal(id, _, _) => {
                locals.contains(id)
            }
            KnownArg::Known(k) => k.mentions_any(locals),
        }
    }

    fn has_scoped_local(&self) -> bool {
        match self {
            KnownArg::ScopedLocal(..) => true,
            KnownArg::Known(k) => k.bound.iter().any(Self::has_scoped_local),
            KnownArg::Atom(_) | KnownArg::ReadOnlyLocal(..) => false,
        }
    }

    fn has_needs_drop_read_only_local(&self, types: &TypeContext<'_>) -> bool {
        match self {
            KnownArg::ReadOnlyLocal(_, ty, _) => ty.needs_drop(types),
            KnownArg::Known(k) => k
                .bound
                .iter()
                .any(|arg| arg.has_needs_drop_read_only_local(types)),
            KnownArg::Atom(_) | KnownArg::ScopedLocal(..) => false,
        }
    }
}

#[derive(Clone, Debug)]
struct KnownChoice {
    tag_local: usize,
    arms: Vec<Known>,
    ty: Type,
    span: Span,
}

impl KnownChoice {
    fn collect_local_leaves(&self, out: &mut Vec<(usize, Type, Span)>) {
        out.push((self.tag_local, Type::I64, self.span));
        for arm in &self.arms {
            arm.collect_local_leaves(out);
        }
    }

    fn replace_local_leaves(&mut self, map: &BTreeMap<usize, usize>) {
        if let Some(&mapped) = map.get(&self.tag_local) {
            self.tag_local = mapped;
        }
        for arm in &mut self.arms {
            arm.replace_local_leaves(map);
        }
    }
}

#[derive(Clone, Debug)]
struct Known {
    function: usize,
    bound: Vec<KnownArg>,
    borrowed: bool,
    ty: Type,
    span: Span,
}

impl Known {
    fn collect_local_leaves(&self, out: &mut Vec<(usize, Type, Span)>) {
        for arg in &self.bound {
            arg.collect_local_leaves(out);
        }
    }

    fn replace_local_leaves(&mut self, map: &BTreeMap<usize, usize>) {
        for arg in &mut self.bound {
            arg.replace_local_leaves(map);
        }
    }

    fn mentions_any(&self, locals: &BTreeSet<usize>) -> bool {
        self.bound.iter().any(|arg| arg.mentions_any(locals))
    }

    fn with_outer_ty(mut self, ty: Type, span: Span, borrowed: bool) -> Self {
        self.ty = ty;
        self.span = span;
        self.borrowed = borrowed;
        self
    }
}

/// Simplifies `module` when any rule applies; returns `Cow::Borrowed(module)` otherwise.
///
/// PS07 (FP-C21): runs a change-flag-driven dirty-only fixpoint so newly exposed calls, known
/// closures, or shrunken helpers simplify completely without re-scanning unchanged functions.
pub(super) fn run<'a>(
    module: &'a CheckedModule,
    options: Options,
    tail_groups: &[usize],
) -> Cow<'a, CheckedModule> {
    if module.functions.is_empty() {
        return Cow::Borrowed(module);
    }
    debug_assert_eq!(tail_groups.len(), module.functions.len());
    let mut simplifier = Simplifier::new(module, options, tail_groups);
    let mut new_bodies: Vec<Option<TypedExpr>> = Vec::with_capacity(module.functions.len());
    let mut dirty: BTreeSet<usize> = BTreeSet::new();
    let mut exhausted: BTreeSet<usize> = BTreeSet::new();
    for id in 0..module.functions.len() {
        let (rewritten, hit_budget) = simplifier.simplify_function_tracked(id);
        if hit_budget {
            exhausted.insert(id);
        }
        if rewritten.is_some() {
            dirty.insert(id);
        }
        new_bodies.push(rewritten);
    }
    if simplifier.new_lambdas.len() >= MAX_NEW_LAMBDAS {
        optimization_report::module_budget(Budget::SimplifyLambdas, MAX_NEW_LAMBDAS);
    }
    if !simplifier.changed && simplifier.new_lambdas.is_empty() {
        return Cow::Borrowed(module);
    }
    let mut cloned = module.clone();
    cloned.inlined = simplifier.inlined;
    let prev_len = cloned.functions.len();
    for (id, body) in new_bodies.into_iter().enumerate() {
        if let Some(body) = body {
            cloned.replace_body(id, body);
        }
    }
    cloned.functions.extend(simplifier.new_lambdas);
    for id in prev_len..cloned.functions.len() {
        dirty.insert(id);
    }

    let mut local_tail_groups = tail_groups.to_vec();
    local_tail_groups.extend(local_tail_groups.len()..cloned.functions.len());
    let mut callers_of: Option<Vec<Vec<usize>>> = None;

    for _round in 1..MAX_SIMPLIFY_ROUNDS {
        if dirty.is_empty() {
            break;
        }
        let mut worklist: BTreeSet<usize> = BTreeSet::new();
        for &id in &dirty {
            if !exhausted.contains(&id) {
                worklist.insert(id);
            }
        }
        // Only build the direct-caller index when a small changed helper may unlock new inlining
        // in functions that were visited before it in the previous pass.
        let small_dirty: Vec<usize> = dirty
            .iter()
            .copied()
            .filter(|&id| {
                id < cloned.functions.len()
                    && count_nodes(&cloned.functions[id].body) <= INLINE_BODY_NODES
            })
            .collect();
        if !small_dirty.is_empty() {
            let callers = callers_of.get_or_insert_with(|| build_direct_callers(&cloned));
            for callee in small_dirty {
                if let Some(list) = callers.get(callee) {
                    for &caller in list {
                        if !exhausted.contains(&caller) {
                            worklist.insert(caller);
                        }
                    }
                }
            }
        }
        if worklist.is_empty() {
            break;
        }
        let (updates, next_dirty, next_inlined, next_lambdas) = {
            let mut next_simplifier = Simplifier::new(&cloned, options, &local_tail_groups);
            let mut updates: Vec<(usize, TypedExpr)> = Vec::new();
            let mut next_dirty: BTreeSet<usize> = BTreeSet::new();
            for id in worklist {
                let (rewritten, hit_budget) = next_simplifier.simplify_function_tracked(id);
                if hit_budget {
                    exhausted.insert(id);
                }
                if let Some(body) = rewritten {
                    updates.push((id, body));
                    next_dirty.insert(id);
                }
            }
            if next_simplifier.new_lambdas.len() >= MAX_NEW_LAMBDAS {
                optimization_report::module_budget(Budget::SimplifyLambdas, MAX_NEW_LAMBDAS);
            }
            (
                updates,
                next_dirty,
                next_simplifier.inlined,
                next_simplifier.new_lambdas,
            )
        };
        if updates.is_empty() && next_lambdas.is_empty() {
            break;
        }
        cloned.inlined = next_inlined;
        let old_len = cloned.functions.len();
        for (id, body) in updates {
            cloned.replace_body(id, body);
        }
        cloned.functions.extend(next_lambdas);
        local_tail_groups.extend(local_tail_groups.len()..cloned.functions.len());
        let mut next_dirty = next_dirty;
        for id in old_len..cloned.functions.len() {
            next_dirty.insert(id);
        }
        callers_of = None;
        dirty = next_dirty;
    }

    Cow::Owned(cloned)
}

fn build_direct_callers(module: &CheckedModule) -> Vec<Vec<usize>> {
    let mut callers = vec![Vec::new(); module.functions.len()];
    let mut seen = BTreeSet::new();
    for (caller_id, func) in module.functions.iter().enumerate() {
        seen.clear();
        let mut stack = vec![&func.body];
        while let Some(expr) = stack.pop() {
            if let TypedExprKind::Function(FunctionRef::User(callee)) = expr.kind
                && callee < callers.len()
                && callee != caller_id
                && seen.insert(callee)
            {
                callers[callee].push(caller_id);
            }
            stack.extend(expr.children());
        }
    }
    callers
}

type FieldPath = (usize, Vec<usize>);
type SavedFieldEntry = (FieldPath, Option<Known>);
type EmbeddedFieldList<T> = Vec<(usize, usize, Vec<(Vec<usize>, T)>)>;

struct FnState {
    mutated: BTreeSet<usize>,
    env_known: BTreeMap<usize, Known>,
    /// PS06 (FP-C05/FP-C22): immutable function locals chosen from 2..=4 known closures via
    /// `if`/`match`, dispatched directly by `tag_local` without closure allocation or indirect call.
    env_choice: BTreeMap<usize, KnownChoice>,
    env_ctors: BTreeMap<usize, usize>,
    /// PS06 (FP-C04): immutable union locals (`Maybe<A -> B>`, `Result<A -> B, E>`, single-fn
    /// newtype unions) holding a known function payload.
    env_ctor_known: BTreeMap<usize, (usize, Known)>,
    env_ctor_tails: BTreeSet<usize>,
    env_fields: BTreeMap<(usize, Vec<usize>), Known>,
    /// PS19 (FP-K14): immutable single-field record locals whose function field was chosen via
    /// `if`/`match` (`State { run: if cond then f else g }`), dispatched directly by `tag_local`.
    env_field_choices: BTreeMap<FieldPath, KnownChoice>,
    /// PS06 (FP-C06): immutable non-mutated `Record`/`Tuple` locals whose initializer passed
    /// `is_pure_binding_init`, allowing Rule F to drop dead copies/aliases once fields are resolved.
    env_pure_agg: BTreeSet<usize>,
    /// PS10 (FP-G07): locals initialized with a known `Record` literal (including mutable state
    /// records), allowing state-machine loop terminals without callbacks to inline.
    env_records: BTreeSet<usize>,
    used_fields: BTreeSet<(usize, Vec<usize>)>,
    disable_field_tracking: bool,
    env_subst: BTreeMap<usize, TypedExpr>,
    /// Tracks Rule D kind-1 parameters and Rule E embedded captures whose binding was omitted.
    /// The flag is set to `true` if the local appears in a value position with non-empty `bound`.
    pending_mat: BTreeMap<usize, (Known, bool)>,
    in_match_scrutinee: bool,
    caught: bool,
    depth: usize,
    added_nodes: usize,
    max_added_nodes: usize,
    budget_exhausted: bool,
    changed: bool,
}

impl FnState {
    fn new(mutated: BTreeSet<usize>, max_added_nodes: usize, disable_field_tracking: bool) -> Self {
        Self {
            mutated,
            env_known: BTreeMap::new(),
            env_choice: BTreeMap::new(),
            env_ctors: BTreeMap::new(),
            env_ctor_known: BTreeMap::new(),
            env_ctor_tails: BTreeSet::new(),
            env_fields: BTreeMap::new(),
            env_field_choices: BTreeMap::new(),
            env_pure_agg: BTreeSet::new(),
            env_records: BTreeSet::new(),
            used_fields: BTreeSet::new(),
            disable_field_tracking,
            env_subst: BTreeMap::new(),
            pending_mat: BTreeMap::new(),
            in_match_scrutinee: false,
            caught: false,
            depth: 0,
            added_nodes: 0,
            max_added_nodes,
            budget_exhausted: false,
            changed: false,
        }
    }

    fn can_add_nodes(&mut self, delta: usize) -> bool {
        if self.budget_exhausted {
            return false;
        }
        if self.added_nodes.saturating_add(delta) > self.max_added_nodes {
            self.budget_exhausted = true;
            return false;
        }
        true
    }

    fn charge_nodes(&mut self, delta: usize) {
        self.added_nodes = self.added_nodes.saturating_add(delta);
    }

    fn depth_limit_reached(&self) -> bool {
        self.depth >= MAX_DEPTH || self.depth >= crate::syntax::MAX_NESTING
    }
}

pub(super) struct Simplifier<'a, 'g> {
    module: &'a CheckedModule,
    original_len: usize,
    new_lambdas: Vec<CheckedFunction>,
    recursive: Vec<bool>,
    tail_groups: &'g [usize],
    current_fn: usize,
    body_nodes: Vec<usize>,
    options: Options,
    watches: bool,
    next_local: usize,
    /// The copies of the module and the ones that this run makes.
    inlined: Inlined,
    changed: bool,
}

impl<'a, 'g> Simplifier<'a, 'g> {
    fn new(module: &'a CheckedModule, options: Options, tail_groups: &'g [usize]) -> Self {
        let original_len = module.functions.len();
        let recursive = escape::recursive_functions(module);
        let body_nodes = module
            .functions
            .iter()
            .map(|f| count_nodes(&f.body))
            .collect();
        let watches = io_direct::watches(module);
        let next_local = ce_inline::max_local_id_in_module(module).saturating_add(1);
        Self {
            module,
            original_len,
            new_lambdas: Vec::new(),
            recursive,
            tail_groups,
            current_fn: 0,
            body_nodes,
            options,
            watches,
            next_local,
            inlined: module.inlined.clone(),
            changed: false,
        }
    }

    fn types(&self) -> TypeContext<'_> {
        self.module.types()
    }

    fn fresh_local_id(&mut self) -> usize {
        let id = self.next_local;
        self.next_local = self.next_local.saturating_add(1);
        id
    }

    fn func(&self, id: usize) -> Option<&CheckedFunction> {
        if id < self.original_len {
            self.module.functions.get(id)
        } else {
            self.new_lambdas.get(id - self.original_len)
        }
    }

    fn is_recursive(&self, id: usize) -> bool {
        self.recursive.get(id).copied().unwrap_or(false)
    }

    fn tail_group(&self, id: usize) -> usize {
        self.tail_groups.get(id).copied().unwrap_or(id)
    }

    fn func_nodes(&self, id: usize) -> usize {
        if id < self.original_len {
            self.body_nodes[id]
        } else {
            self.new_lambdas
                .get(id - self.original_len)
                .map_or(usize::MAX, |f| count_nodes(&f.body))
        }
    }

    fn simplify_function_tracked(&mut self, id: usize) -> (Option<TypedExpr>, bool) {
        self.current_fn = id;
        let func = &self.module.functions[id];
        if self.options.keeps(func) || func.precompiled.is_some() {
            return (None, false);
        }
        let budget = self.options.effort.added_nodes(self.body_nodes[id]);
        let saved_lambdas = self.new_lambdas.len();
        let base_mutated = call_specialization::mutated_locals(func);
        let mut state = FnState::new(base_mutated.clone(), budget, false);
        let mut body = self.rewrite(func.body.clone(), &mut state);
        if state.budget_exhausted {
            let limit = state.max_added_nodes;
            optimization_report::budget(self.module, func, Budget::SimplifyNodes, limit, None);
        }
        if !state.used_fields.is_empty() && has_field_violation(&body, &state.used_fields) {
            // Discard this function's rewrite and retry once without field path tracking.
            self.new_lambdas.truncate(saved_lambdas);
            let mut retry_state = FnState::new(base_mutated, budget, true);
            let mut retried = self.rewrite(func.body.clone(), &mut retry_state);
            if !self.options.coverage
                && self.options.effort != Effort::Size
                && !retry_state.budget_exhausted
            {
                retried = self.run_seq_devirt_fixpoint(retried, &mut retry_state);
                retried = self.optimize_state_machine_loops(retried, &mut retry_state);
            }
            if retry_state.changed {
                self.changed = true;
                return (Some(retried), retry_state.budget_exhausted);
            }
            return (None, retry_state.budget_exhausted);
        }
        if !self.options.coverage && self.options.effort != Effort::Size && !state.budget_exhausted
        {
            body = self.run_seq_devirt_fixpoint(body, &mut state);
            body = self.optimize_state_machine_loops(body, &mut state);
        }
        if state.changed {
            self.changed = true;
            (Some(body), state.budget_exhausted)
        } else {
            (None, state.budget_exhausted)
        }
    }

    fn is_known_fn_allowed(&self, id: usize) -> bool {
        if self.tail_group(id) == self.tail_group(self.current_fn) {
            return false;
        }
        let Some(f) = self.func(id) else {
            return false;
        };
        !f.is_once && !f.owned_captures
    }

    fn can_inline_function(&self, id: usize, max_nodes: usize) -> bool {
        if self.is_recursive(id) {
            return false;
        }
        let Some(f) = self.func(id) else {
            return false;
        };
        if f.module.starts_with('$') && f.module != "$lambda" {
            return false;
        }
        if f.origin.inline == Some(InlineHint::Never) || f.origin.cold || f.origin.cpu != 0 {
            return false;
        }
        if !f.contracts.is_empty() || !f.callback_contracts.is_empty() {
            return false;
        }
        if f.is_once || f.owned_captures || self.options.keeps(f) {
            return false;
        }
        if f.origin.module == ModuleOrigin::Std && is_emitter_recognised(f) {
            return false;
        }
        if cpu_kernel(f).is_some() {
            return false;
        }
        if matches!(
            f.body.kind,
            TypedExprKind::HostCall(..) | TypedExprKind::DynDispatch { .. } | TypedExprKind::Error
        ) {
            return false;
        }
        if body_blocks_inline(&f.body) {
            return false;
        }
        self.func_nodes(id) <= max_nodes
    }

    fn is_atom(&self, expr: &TypedExpr, state: &FnState) -> Option<Atom> {
        let types = self.types();
        if expr.ty.needs_drop(&types) {
            return None;
        }
        match &expr.kind {
            TypedExprKind::Int(v) => Some(Atom::Int(*v, expr.ty.clone(), expr.span)),
            TypedExprKind::Float(v) => Some(Atom::Float(v.clone(), expr.ty.clone(), expr.span)),
            TypedExprKind::Bool(v) => Some(Atom::Bool(*v, expr.span)),
            TypedExprKind::Unit => Some(Atom::Unit(expr.span)),
            TypedExprKind::Local(id) if !state.mutated.contains(id) => {
                Some(Atom::Local(*id, expr.ty.clone(), expr.span))
            }
            _ => None,
        }
    }

    fn is_pure_binding_init(&self, expr: &TypedExpr, state: &FnState) -> bool {
        let types = self.types();
        match &expr.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit
            | TypedExprKind::Function(FunctionRef::User(_)) => true,
            TypedExprKind::Local(id) => {
                !state.mutated.contains(id)
                    && (!expr.ty.drop_runs_code(&types)
                        || state.env_known.contains_key(id)
                        || state.env_ctor_known.contains_key(id)
                        || state.env_pure_agg.contains(id))
            }
            TypedExprKind::Closure(id, caps) => {
                self.is_known_fn_allowed(*id)
                    && caps.iter().all(|c| self.is_pure_binding_init(c, state))
            }
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Cast(inner) => self.is_pure_binding_init(inner, state),
            TypedExprKind::Record(fields) => {
                !expr.ty.has_user_drop(&types)
                    && fields
                        .iter()
                        .all(|(_, e)| self.is_pure_binding_init(e, state))
            }
            TypedExprKind::Tuple(items) => {
                items.iter().all(|e| self.is_pure_binding_init(e, state))
            }
            TypedExprKind::Construct { payload, .. } => {
                !expr.ty.has_user_drop(&types)
                    && !types.recursive(&expr.ty)
                    && payload
                        .as_deref()
                        .is_none_or(|p| self.is_pure_binding_init(p, state))
            }
            TypedExprKind::Call(callee, args) => {
                if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind
                    && let Some(f) = self.func(id)
                    && args.len() < f.parameters.len()
                    && self.is_known_fn_allowed(id)
                {
                    return args.iter().all(|a| self.is_pure_binding_init(a, state));
                }
                false
            }
            TypedExprKind::Block { bindings, result } => {
                bindings
                    .iter()
                    .all(|(l, e)| !l.mutable && self.is_pure_binding_init(e, state))
                    && self.is_pure_binding_init(result, state)
            }
            _ => false,
        }
    }

    fn peel_known_wrappers<'e>(
        &self,
        mut expr: &'e TypedExpr,
    ) -> (&'e TypedExpr, bool, Type, Span) {
        let outer_ty = expr.ty.clone();
        let outer_span = expr.span;
        let borrowed = matches!(outer_ty, Type::Reference(_, false));
        loop {
            match &expr.kind {
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::ReferenceOperand(inner) => {
                    expr = inner;
                }
                TypedExprKind::Dereference(inner) => {
                    expr = inner;
                }
                TypedExprKind::Cast(value) => {
                    if let (Type::Function(from, from_res), Type::Function(to, to_res)) =
                        (&value.ty, &expr.ty)
                        && from.types == to.types
                        && from_res == to_res
                        && (0..from.len()).all(|i| from.convention(i) == to.convention(i))
                    {
                        expr = value;
                    } else {
                        break;
                    }
                }
                TypedExprKind::Call(callee, args) if args.len() == 1 => {
                    if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind
                        && id < self.original_len
                        && call_specialization::is_identity(&self.module.functions[id])
                    {
                        expr = &args[0];
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        (expr, borrowed, outer_ty, outer_span)
    }

    fn extract_known(&self, expr: &TypedExpr, state: &mut FnState) -> Option<Known> {
        let (inner, borrowed, outer_ty, outer_span) = self.peel_known_wrappers(expr);
        if !is_fn_or_ref_fn(&outer_ty) {
            return None;
        }
        match &inner.kind {
            TypedExprKind::Local(id) => {
                let known = state.env_known.get(id)?.clone();
                Some(known.with_outer_ty(outer_ty, outer_span, borrowed))
            }
            TypedExprKind::Function(FunctionRef::User(id)) => {
                if !self.is_known_fn_allowed(*id) {
                    return None;
                }
                Some(Known {
                    function: *id,
                    bound: Vec::new(),
                    borrowed,
                    ty: outer_ty,
                    span: outer_span,
                })
            }
            TypedExprKind::Closure(id, caps) => {
                if !self.is_known_fn_allowed(*id) {
                    return None;
                }
                let f = self.func(*id)?;
                if caps.len() != f.capture_count || caps.len() > f.parameters.len() {
                    return None;
                }
                let mut bound = Vec::with_capacity(caps.len());
                for (param, cap) in f.parameters[..caps.len()].iter().zip(caps) {
                    bound.push(self.extract_known_arg(param, cap, &f.body, false, state)?);
                }
                Some(Known {
                    function: *id,
                    bound,
                    borrowed,
                    ty: outer_ty,
                    span: outer_span,
                })
            }
            TypedExprKind::Call(callee, args) => {
                let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
                    return None;
                };
                if !self.is_known_fn_allowed(id) {
                    return None;
                }
                let f = self.func(id)?;
                if args.len() >= f.parameters.len() {
                    return None;
                }
                let mut bound = Vec::with_capacity(args.len());
                for (param, arg) in f.parameters[..args.len()].iter().zip(args) {
                    bound.push(self.extract_known_arg(param, arg, &f.body, false, state)?);
                }
                Some(Known {
                    function: id,
                    bound,
                    borrowed,
                    ty: outer_ty,
                    span: outer_span,
                })
            }
            _ => {
                if !state.disable_field_tracking
                    && let Some((id, path)) = field_place_path(inner)
                    && !path.is_empty()
                    && let Some(known) = state.env_fields.get(&(id, path.clone())).cloned()
                {
                    state.used_fields.insert((id, path));
                    return Some(known.with_outer_ty(outer_ty, outer_span, borrowed));
                }
                None
            }
        }
    }

    /// Extracts a `Known` for a direct call argument, additionally allowing a literal `$lambda`
    /// (including one wrapped in `let $cb = f; \$lambda(...)` generated by edition-2027 `fold` ->
    /// `foldr` lowering) that captures immutable `Local`s to be staged via `KnownArg::ScopedLocal`
    /// when the enclosing higher-order call is inlined.
    fn extract_call_arg_known(
        &self,
        expr: &TypedExpr,
        state: &mut FnState,
    ) -> Option<(Vec<(Local, TypedExpr)>, Known)> {
        if let Some(found) = self.extract_known_with_block(expr, state, true) {
            return Some(found);
        }
        let mut alias_map: BTreeMap<usize, (usize, Type, Span)> = BTreeMap::new();
        let mut target_expr = expr;
        if let TypedExprKind::Block { bindings, result } = &expr.kind
            && bindings.iter().all(|(l, init)| {
                !l.mutable
                    && matches!(init.kind, TypedExprKind::Local(src_id) if !state.mutated.contains(&src_id))
            })
        {
            for (l, init) in bindings {
                if let TypedExprKind::Local(src_id) = init.kind {
                    alias_map.insert(l.id, (src_id, init.ty.clone(), init.span));
                }
            }
            target_expr = result;
        }
        let (inner, borrowed, outer_ty, outer_span) = self.peel_known_wrappers(target_expr);
        if borrowed || !matches!(outer_ty, Type::Function(..)) {
            return None;
        }
        let TypedExprKind::Closure(id, caps) = &inner.kind else {
            return None;
        };
        if !self.is_known_fn_allowed(*id) {
            return None;
        }
        let f = self.func(*id)?;
        if f.module != "$lambda" || caps.len() != f.capture_count || caps.len() > f.parameters.len()
        {
            return None;
        }
        let mut bound = Vec::with_capacity(caps.len());
        for (param, cap) in f.parameters[..caps.len()].iter().zip(caps) {
            let resolved_cap;
            let cap_ref = if let TypedExprKind::Local(cap_id) = cap.kind
                && let Some((src_id, src_ty, src_span)) = alias_map.get(&cap_id)
            {
                resolved_cap = TypedExpr {
                    kind: TypedExprKind::Local(*src_id),
                    ty: src_ty.clone(),
                    span: *src_span,
                };
                &resolved_cap
            } else {
                cap
            };
            bound.push(self.extract_known_arg(param, cap_ref, &f.body, true, state)?);
        }
        Some((
            Vec::new(),
            Known {
                function: *id,
                bound,
                borrowed: false,
                ty: outer_ty,
                span: outer_span,
            },
        ))
    }

    fn extract_known_arg(
        &self,
        param: &Local,
        arg: &TypedExpr,
        func_body: &TypedExpr,
        allow_scoped_local: bool,
        state: &mut FnState,
    ) -> Option<KnownArg> {
        if param.mutable {
            return None;
        }
        let types = self.types();
        if is_fn_or_ref_fn(&param.ty)
            && let Some(k) = self.extract_known(arg, state)
            && !k.borrowed
        {
            return Some(KnownArg::Known(k));
        }
        if !param.ty.needs_drop(&types)
            && let Some(atom) = self.is_atom(arg, state)
        {
            return Some(KnownArg::Atom(atom));
        }
        if let TypedExprKind::Local(id) = arg.kind
            && !state.mutated.contains(&id)
            && local_only_read(func_body, param.id)
        {
            if (!allow_scoped_local || !arg.ty.needs_drop(&types))
                && arg.ty.is_copy(&types)
                && !arg.ty.drop_runs_code(&types)
            {
                return Some(KnownArg::ReadOnlyLocal(id, arg.ty.clone(), arg.span));
            }
            if allow_scoped_local && matches!(arg.ty, Type::Function(..)) {
                return Some(KnownArg::ScopedLocal(id, arg.ty.clone(), arg.span));
            }
        }
        None
    }

    /// PS06 (FP-C04): extracts `(case_id, known_payload)` from a union constructor literal or
    /// tracked immutable local holding a known function payload (`Maybe<A -> B>`, `Result<A -> B, E>`,
    /// or single-function-payload newtype union).
    fn extract_ctor_known(&self, expr: &TypedExpr, state: &mut FnState) -> Option<(usize, Known)> {
        let mut inner = unwrap_empty_block(expr);
        while let TypedExprKind::Borrow(place, false)
        | TypedExprKind::BorrowOperand(place)
        | TypedExprKind::ReferenceOperand(place)
        | TypedExprKind::Dereference(place) = &inner.kind
        {
            inner = unwrap_empty_block(place);
        }
        let types = self.types();
        if inner.ty.has_user_drop(&types) {
            return None;
        }
        match &inner.kind {
            TypedExprKind::Local(id) => state.env_ctor_known.get(id).cloned(),
            TypedExprKind::Construct {
                case_id,
                payload: Some(payload),
                ..
            } => {
                let known = self.extract_known(payload, state)?;
                (!known.borrowed && !known.bound.iter().any(KnownArg::has_scoped_local))
                    .then_some((*case_id, known))
            }
            _ => None,
        }
    }

    /// PS06 (FP-C05/FP-C22): extracts an `i64` tag selector and 2..=4 known closure arms from an
    /// `if` or `match` expression whose every branch evaluates to a pure `Known` function value
    /// using only outer locals.
    fn extract_choice_source(
        &self,
        expr: &TypedExpr,
        state: &mut FnState,
    ) -> Option<(TypedExpr, Vec<Known>)> {
        let inner = unwrap_empty_block(expr);
        if !matches!(inner.ty, Type::Function(..))
            || !matches!(
                inner.kind,
                TypedExprKind::If { .. } | TypedExprKind::Match(_)
            )
            || self.owns_statement_temporary(inner)
        {
            return None;
        }
        let mut arms = Vec::new();
        let mut inner_locals = BTreeSet::new();
        let tag_expr = self.build_choice_tag(inner, &mut inner_locals, &mut arms, state)?;
        (arms.len() >= 2).then_some((tag_expr, arms))
    }

    fn build_choice_tag(
        &self,
        expr: &TypedExpr,
        inner_locals: &mut BTreeSet<usize>,
        arms: &mut Vec<Known>,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        if arms.len() >= MAX_CHOICE_ARMS || expr_may_jump(expr, state.caught) {
            return None;
        }
        let inner = unwrap_empty_block(expr);
        match &inner.kind {
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let then_tag = self.build_choice_tag(then_branch, inner_locals, arms, state)?;
                let else_tag = self.build_choice_tag(else_branch, inner_locals, arms, state)?;
                Some(TypedExpr {
                    kind: TypedExprKind::If {
                        condition: condition.clone(),
                        then_branch: Box::new(then_tag),
                        else_branch: Box::new(else_tag),
                    },
                    ty: Type::I64,
                    span: inner.span,
                })
            }
            TypedExprKind::Match(matched) => {
                let mut new_arms = Vec::with_capacity(matched.arms.len());
                inner_locals.insert(matched.local.id);
                for arm in &matched.arms {
                    let mut arm_locals = Vec::new();
                    for alt in &arm.alternatives {
                        for step in &alt.steps {
                            if let PatternStep::Bind(l, _) = step {
                                if inner_locals.insert(l.id) {
                                    arm_locals.push(l.id);
                                }
                            }
                        }
                        for (l, _) in &alt.bindings {
                            if inner_locals.insert(l.id) {
                                arm_locals.push(l.id);
                            }
                        }
                    }
                    let body_tag = self.build_choice_tag(&arm.body, inner_locals, arms, state);
                    for id in arm_locals {
                        inner_locals.remove(&id);
                    }
                    let body_tag = match body_tag {
                        Some(tag) => tag,
                        None => {
                            inner_locals.remove(&matched.local.id);
                            return None;
                        }
                    };
                    new_arms.push(TypedMatchArm {
                        alternatives: arm.alternatives.clone(),
                        guard: arm.guard.clone(),
                        body: body_tag,
                        borrowed: arm.borrowed.clone(),
                    });
                }
                inner_locals.remove(&matched.local.id);
                Some(TypedExpr {
                    kind: TypedExprKind::Match(Box::new(TypedMatch {
                        local: matched.local.clone(),
                        value: matched.value.clone(),
                        arms: new_arms,
                        from_let: matched.from_let,
                    })),
                    ty: Type::I64,
                    span: inner.span,
                })
            }
            _ => {
                let (hoisted, known) = self.extract_known_with_block(inner, state, false)?;
                if !hoisted.is_empty()
                    || known.borrowed
                    || known.mentions_any(inner_locals)
                    || known.bound.iter().any(KnownArg::has_scoped_local)
                    || arms.len() >= MAX_CHOICE_ARMS
                {
                    return None;
                }
                let index = arms.len();
                arms.push(known);
                Some(TypedExpr {
                    kind: TypedExprKind::Int(index as u128),
                    ty: Type::I64,
                    span: inner.span,
                })
            }
        }
    }

    fn rebuild_choice_from_tag(
        &self,
        tag_local: usize,
        arms: &[Known],
        ty: &Type,
        span: Span,
    ) -> TypedExpr {
        debug_assert!(arms.len() >= 2);
        let mut current = self.materialize(&arms[arms.len() - 1].clone().with_outer_ty(
            ty.clone(),
            span,
            false,
        ));
        for (idx, arm) in arms[..arms.len() - 1].iter().enumerate().rev() {
            let cond = TypedExpr {
                kind: TypedExprKind::Binary(
                    BinaryOp::Equal,
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Local(tag_local),
                        ty: Type::I64,
                        span,
                    }),
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Int(idx as u128),
                        ty: Type::I64,
                        span,
                    }),
                ),
                ty: Type::Bool,
                span,
            };
            let then_branch = self.materialize(&arm.clone().with_outer_ty(ty.clone(), span, false));
            current = TypedExpr {
                kind: TypedExprKind::If {
                    condition: Box::new(cond),
                    then_branch: Box::new(then_branch),
                    else_branch: Box::new(current),
                },
                ty: ty.clone(),
                span,
            };
        }
        current
    }

    fn arg_has_known_fields(&self, expr: &TypedExpr, state: &mut FnState) -> bool {
        if state.disable_field_tracking {
            return false;
        }
        let inner = match &expr.kind {
            TypedExprKind::Borrow(place, _)
            | TypedExprKind::BorrowOperand(place)
            | TypedExprKind::ReferenceOperand(place) => place.as_ref(),
            _ => expr,
        };
        let inner = unwrap_empty_block(inner);
        match &inner.kind {
            TypedExprKind::Block { bindings, result }
                if bindings
                    .iter()
                    .all(|(l, _)| !l.ty.needs_drop(&self.module.types())) =>
            {
                self.arg_has_known_fields(result, state)
            }
            TypedExprKind::Local(id) => state.env_fields.keys().any(|(k, _)| *k == *id),
            TypedExprKind::Record(fields) => fields.iter().any(|(_, e)| {
                (is_fn_or_ref_fn(&e.ty)
                    && (self.extract_known(e, state).is_some()
                        || self.extract_choice_source(e, state).is_some()))
                    || self.arg_has_known_fields(e, state)
            }),
            TypedExprKind::Tuple(items) => items.iter().any(|e| {
                (is_fn_or_ref_fn(&e.ty) && self.extract_known(e, state).is_some())
                    || self.arg_has_known_fields(e, state)
            }),
            _ => false,
        }
    }

    /// Rule B: extracts a `Known` from `expr`, peeking through a `Block` when either:
    /// - its bindings are all pure and no leaf references them (so Rule F can drop them), or
    /// - its bindings are all `!needs_drop` and `allow_hoist` is true, returning the bindings to
    ///   hoist into the caller's binding list in exact evaluation order.
    fn extract_known_with_block(
        &self,
        expr: &TypedExpr,
        state: &mut FnState,
        allow_hoist: bool,
    ) -> Option<(Vec<(Local, TypedExpr)>, Known)> {
        if let Some(k) = self.extract_known(expr, state) {
            return Some((Vec::new(), k));
        }
        let TypedExprKind::Block { bindings, result } = &expr.kind else {
            return None;
        };
        let types = self.types();
        let all_non_drop = bindings.iter().all(|(l, _)| !l.ty.needs_drop(&types));
        let all_pure = bindings
            .iter()
            .all(|(l, init)| !l.mutable && self.is_pure_binding_init(init, state));
        let mut local_ids = BTreeSet::new();
        let mut saved_known = Vec::new();
        let mut saved_mut = Vec::new();
        let mut ok = true;
        for (local, init) in bindings {
            local_ids.insert(local.id);
            if local.mutable && state.mutated.insert(local.id) {
                saved_mut.push(local.id);
            }
            if !local.mutable && !state.mutated.contains(&local.id) {
                if let Some(k) = self.extract_known(init, state) {
                    let prev = state.env_known.insert(local.id, k);
                    saved_known.push((local.id, prev));
                }
            } else if !all_hoistable_check(all_non_drop, allow_hoist) {
                ok = false;
                break;
            }
        }
        let extracted = if ok {
            self.extract_known_with_block(result, state, allow_hoist && all_non_drop)
        } else {
            None
        };
        for (id, prev) in saved_known.into_iter().rev() {
            match prev {
                Some(k) => {
                    state.env_known.insert(id, k);
                }
                None => {
                    state.env_known.remove(&id);
                }
            }
        }
        for id in saved_mut {
            state.mutated.remove(&id);
        }
        let (mut inner_hoist, known) = extracted?;
        let mentions_block_local = known.mentions_any(&local_ids);
        if !mentions_block_local && all_pure && inner_hoist.is_empty() {
            return Some((Vec::new(), known));
        }
        if allow_hoist && all_non_drop {
            let mut hoisted = Vec::with_capacity(bindings.len() + inner_hoist.len());
            hoisted.extend(bindings.iter().cloned());
            hoisted.append(&mut inner_hoist);
            return Some((hoisted, known));
        }
        None
    }

    fn materialize_unborrowed(&self, known: &Known) -> TypedExpr {
        self.materialize(&Known {
            borrowed: false,
            ty: match &known.ty {
                Type::Reference(inner, false) => (**inner).clone(),
                other => other.clone(),
            },
            ..known.clone()
        })
    }

    fn materialize(&self, known: &Known) -> TypedExpr {
        debug_assert_eq!(
            known.borrowed,
            matches!(known.ty, Type::Reference(_, false)),
            "Known::borrowed must match Known::ty"
        );
        let f = self
            .func(known.function)
            .expect("known function must exist");
        let inner_ty = if known.borrowed {
            match &known.ty {
                Type::Reference(inner, false) => (**inner).clone(),
                _ => fn_type_after(f, known.bound.len()),
            }
        } else {
            known.ty.clone()
        };
        let inner_expr = if known.bound.is_empty() {
            if f.module == "$lambda" && f.capture_count == 0 {
                TypedExpr {
                    kind: TypedExprKind::Closure(known.function, Vec::new()),
                    ty: inner_ty,
                    span: known.span,
                }
            } else {
                TypedExpr {
                    kind: TypedExprKind::Function(FunctionRef::User(known.function)),
                    ty: inner_ty,
                    span: known.span,
                }
            }
        } else {
            let args: Vec<TypedExpr> = known
                .bound
                .iter()
                .map(|arg| match arg {
                    KnownArg::Atom(atom) => atom.to_expr(),
                    KnownArg::ReadOnlyLocal(id, ty, span) | KnownArg::ScopedLocal(id, ty, span) => {
                        TypedExpr {
                            kind: TypedExprKind::Local(*id),
                            ty: ty.clone(),
                            span: *span,
                        }
                    }
                    KnownArg::Known(k) => self.materialize(k),
                })
                .collect();
            if f.module == "$lambda" {
                let cc = f.capture_count;
                if args.len() == cc {
                    TypedExpr {
                        kind: TypedExprKind::Closure(known.function, args),
                        ty: inner_ty,
                        span: known.span,
                    }
                } else {
                    let cap_args = args[..cc].to_vec();
                    let rest_args = args[cc..].to_vec();
                    let closure_ty = fn_type_after(f, cc);
                    let closure = TypedExpr {
                        kind: TypedExprKind::Closure(known.function, cap_args),
                        ty: closure_ty,
                        span: known.span,
                    };
                    TypedExpr {
                        kind: TypedExprKind::Call(Box::new(closure), rest_args),
                        ty: inner_ty,
                        span: known.span,
                    }
                }
            } else {
                let callee_ty = fn_type_after(f, 0);
                let callee = TypedExpr {
                    kind: TypedExprKind::Function(FunctionRef::User(known.function)),
                    ty: callee_ty,
                    span: known.span,
                };
                TypedExpr {
                    kind: TypedExprKind::Call(Box::new(callee), args),
                    ty: inner_ty,
                    span: known.span,
                }
            }
        };
        if known.borrowed {
            TypedExpr {
                kind: TypedExprKind::BorrowOperand(Box::new(inner_expr)),
                ty: known.ty.clone(),
                span: known.span,
            }
        } else {
            inner_expr
        }
    }

    fn rewrite(&mut self, expr: TypedExpr, state: &mut FnState) -> TypedExpr {
        let in_scrutinee = std::mem::replace(&mut state.in_match_scrutinee, false);
        if state.budget_exhausted || state.depth_limit_reached() {
            return if state.env_subst.is_empty() {
                expr
            } else {
                apply_subst_only(expr, &state.env_subst)
            };
        }
        match expr.kind {
            TypedExprKind::Local(id) => self.rewrite_local(id, expr.ty, expr.span, state),
            TypedExprKind::Dereference(inner) => {
                let rewritten_inner = self.rewrite(*inner, state);
                // Rule D kind 3/5: Dereference(Borrow(place, _)) -> place.
                if let TypedExprKind::Borrow(ref place, _) = rewritten_inner.kind
                    && place.ty == expr.ty
                    && place.is_place()
                {
                    state.changed = true;
                    return (**place).clone();
                }
                TypedExpr {
                    kind: TypedExprKind::Dereference(Box::new(rewritten_inner)),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::ReferenceOperand(inner) => TypedExpr {
                kind: TypedExprKind::ReferenceOperand(Box::new(self.rewrite(*inner, state))),
                ty: expr.ty,
                span: expr.span,
            },
            TypedExprKind::Assign(place, value) => {
                let rewritten_place = self.rewrite_place(*place, state);
                let rewritten_value = self.rewrite(*value, state);
                TypedExpr {
                    kind: TypedExprKind::Assign(
                        Box::new(rewritten_place),
                        Box::new(rewritten_value),
                    ),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Borrow(place, is_mut) => {
                let rewritten_place = self.rewrite_place(*place, state);
                TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(rewritten_place), is_mut),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Block { bindings, result } => {
                self.rewrite_block(bindings, *result, expr.ty, expr.span, in_scrutinee, state)
            }
            TypedExprKind::Match(matched) => {
                self.rewrite_match(*matched, expr.ty, expr.span, state)
            }
            TypedExprKind::Closure(id, caps) => {
                self.rewrite_closure(id, caps, expr.ty, expr.span, state)
            }
            TypedExprKind::Call(callee, args) => {
                self.rewrite_call(*callee, args, expr.ty, expr.span, in_scrutinee, state)
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                self.rewrite_pipe(*lhs, *rhs, expr.ty, expr.span, in_scrutinee, state)
            }
            TypedExprKind::Try(mut handled) => {
                let outer = state.caught;
                state.depth += 1;
                state.caught = true;
                handled.body = self.rewrite(handled.body, state);
                state.caught = if handled.finally.is_some() {
                    true
                } else {
                    outer
                };
                handled.handler = self.rewrite(handled.handler, state);
                if let Some(finally) = handled.finally.take() {
                    state.caught = outer;
                    handled.finally = Some(self.rewrite(finally, state));
                }
                state.depth -= 1;
                state.caught = outer;
                TypedExpr {
                    kind: TypedExprKind::Try(handled),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                state.depth += 1;
                let condition = self.rewrite(*condition, state);
                let then_branch = self.rewrite(*then_branch, state);
                let else_branch = self.rewrite(*else_branch, state);
                state.depth -= 1;
                let types = self.types();
                // PS19 (FP-K14): lift single-field function-wrapper records out of `if` branches
                // (`if c then State { run: f } else State { run: g }` ->
                // `State { run: if c then f else g }`) so `KnownChoice` handles them directly.
                if !expr.ty.has_user_drop(&types)
                    && let TypedExprKind::Record(then_fields) = &then_branch.kind
                    && let TypedExprKind::Record(else_fields) = &else_branch.kind
                    && then_fields.len() == 1
                    && else_fields.len() == 1
                    && then_fields[0].0 == else_fields[0].0
                    && matches!(then_fields[0].1.ty, Type::Function(..))
                    && then_fields[0].1.ty == else_fields[0].1.ty
                {
                    let field_idx = then_fields[0].0;
                    let field_ty = then_fields[0].1.ty.clone();
                    let TypedExprKind::Record(mut tf) = then_branch.kind else {
                        unreachable!()
                    };
                    let TypedExprKind::Record(mut ef) = else_branch.kind else {
                        unreachable!()
                    };
                    let then_fn = tf.pop().unwrap().1;
                    let else_fn = ef.pop().unwrap().1;
                    state.changed = true;
                    return TypedExpr {
                        kind: TypedExprKind::Record(vec![(
                            field_idx,
                            TypedExpr {
                                kind: TypedExprKind::If {
                                    condition: Box::new(condition),
                                    then_branch: Box::new(then_fn),
                                    else_branch: Box::new(else_fn),
                                },
                                ty: field_ty,
                                span: expr.span,
                            },
                        )]),
                        ty: expr.ty,
                        span: expr.span,
                    };
                }
                TypedExpr {
                    kind: TypedExprKind::If {
                        condition: Box::new(condition),
                        then_branch: Box::new(then_branch),
                        else_branch: Box::new(else_branch),
                    },
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Field(base, idx) => {
                state.depth += 1;
                let rewritten_base = self.rewrite(*base, state);
                state.depth -= 1;
                let types = self.types();
                let (hoisted, base_inner) = match rewritten_base.kind {
                    TypedExprKind::Block { bindings, result }
                        if bindings.iter().all(|(l, _)| !l.ty.needs_drop(&types)) =>
                    {
                        (bindings, *result)
                    }
                    kind => (
                        Vec::new(),
                        TypedExpr {
                            kind,
                            ty: rewritten_base.ty,
                            span: rewritten_base.span,
                        },
                    ),
                };
                match base_inner.kind {
                    TypedExprKind::Record(fields)
                        if !base_inner.ty.has_user_drop(&types)
                            && !matches!(
                                base_inner.ty,
                                Type::Record(id, _) if self.module.records[id].packed.is_some()
                            )
                            && fields.iter().all(|(fi, fe)| {
                                *fi == idx
                                    || (!fe.ty.needs_drop(&types)
                                        && self.is_pure_binding_init(fe, state))
                            }) =>
                    {
                        if let Some((_, selected)) = fields.into_iter().find(|(fi, _)| *fi == idx) {
                            state.changed = true;
                            return wrap_bindings(hoisted, selected, expr.span);
                        }
                        unreachable!("typed Record field index must exist")
                    }
                    TypedExprKind::Tuple(items)
                        if idx < items.len()
                            && items.iter().enumerate().all(|(ii, ie)| {
                                ii == idx
                                    || (!ie.ty.needs_drop(&types)
                                        && self.is_pure_binding_init(ie, state))
                            }) =>
                    {
                        let selected = items.into_iter().nth(idx).unwrap();
                        state.changed = true;
                        wrap_bindings(hoisted, selected, expr.span)
                    }
                    kind => {
                        let rebuilt_base = wrap_bindings(
                            hoisted,
                            TypedExpr {
                                kind,
                                ty: base_inner.ty,
                                span: base_inner.span,
                            },
                            expr.span,
                        );
                        let rebuilt = TypedExpr {
                            kind: TypedExprKind::Field(Box::new(rebuilt_base), idx),
                            ty: expr.ty,
                            span: expr.span,
                        };
                        if !state.disable_field_tracking
                            && let Some((id, path)) = field_place_path(&rebuilt)
                            && !path.is_empty()
                            && let Some(known) = state.env_fields.get(&(id, path.clone())).cloned()
                        {
                            state.used_fields.insert((id, path));
                            if known.bound.is_empty()
                                && !known.borrowed
                                && !matches!(known.ty, Type::Reference(_, false))
                                && !matches!(rebuilt.ty, Type::Reference(_, false))
                            {
                                state.changed = true;
                                return self.materialize(&known.with_outer_ty(
                                    rebuilt.ty,
                                    rebuilt.span,
                                    false,
                                ));
                            }
                        }
                        rebuilt
                    }
                }
            }
            _ => {
                let mut rebuilt = TypedExpr {
                    kind: expr.kind,
                    ty: expr.ty,
                    span: expr.span,
                };
                let _ = rebuilt.try_for_each_child_mut(&mut |child| {
                    let placeholder = TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span: child.span,
                    };
                    let taken = std::mem::replace(child, placeholder);
                    state.depth += 1;
                    *child = self.rewrite(taken, state);
                    state.depth -= 1;
                    Ok(())
                });
                if !state.disable_field_tracking
                    && let Some((id, path)) = field_place_path(&rebuilt)
                    && !path.is_empty()
                    && let Some(known) = state.env_fields.get(&(id, path.clone())).cloned()
                {
                    state.used_fields.insert((id, path));
                    if known.bound.is_empty()
                        && !known.borrowed
                        && !matches!(known.ty, Type::Reference(_, false))
                        && !matches!(rebuilt.ty, Type::Reference(_, false))
                    {
                        state.changed = true;
                        return self.materialize(&known.with_outer_ty(
                            rebuilt.ty,
                            rebuilt.span,
                            false,
                        ));
                    }
                }
                rebuilt
            }
        }
    }

    fn rewrite_place(&mut self, expr: TypedExpr, state: &mut FnState) -> TypedExpr {
        if state.budget_exhausted || state.depth_limit_reached() {
            return if state.env_subst.is_empty() {
                expr
            } else {
                apply_subst_only(expr, &state.env_subst)
            };
        }
        match expr.kind {
            TypedExprKind::Local(id) => {
                if let Some(subst) = state.env_subst.get(&id)
                    && matches!(subst.kind, TypedExprKind::Local(_))
                {
                    state.changed = true;
                    return TypedExpr {
                        span: expr.span,
                        ..subst.clone()
                    };
                }
                if let Some(entry) = state.pending_mat.get_mut(&id) {
                    entry.1 = true;
                }
                TypedExpr {
                    kind: TypedExprKind::Local(id),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Dereference(inner) => {
                if let TypedExprKind::Local(id) = inner.kind
                    && let Some(TypedExpr {
                        kind: TypedExprKind::Borrow(place, _),
                        ..
                    }) = state.env_subst.get(&id)
                    && place.ty == expr.ty
                    && place.is_place()
                {
                    state.changed = true;
                    return (**place).clone();
                }
                state.depth += 1;
                let rewritten_inner = self.rewrite(*inner, state);
                state.depth -= 1;
                if let TypedExprKind::Borrow(ref place, _) = rewritten_inner.kind
                    && place.ty == expr.ty
                    && place.is_place()
                {
                    state.changed = true;
                    return (**place).clone();
                }
                TypedExpr {
                    kind: TypedExprKind::Dereference(Box::new(rewritten_inner)),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Field(base, idx) => {
                state.depth += 1;
                let rewritten_base = self.rewrite_place(*base, state);
                state.depth -= 1;
                TypedExpr {
                    kind: TypedExprKind::Field(Box::new(rewritten_base), idx),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::Index(base, idx) => {
                state.depth += 1;
                let rewritten_base = self.rewrite_place(*base, state);
                let rewritten_idx = self.rewrite(*idx, state);
                state.depth -= 1;
                TypedExpr {
                    kind: TypedExprKind::Index(Box::new(rewritten_base), Box::new(rewritten_idx)),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::ReferenceOperand(inner) => {
                state.depth += 1;
                let rewritten_inner = self.rewrite_place(*inner, state);
                state.depth -= 1;
                TypedExpr {
                    kind: TypedExprKind::ReferenceOperand(Box::new(rewritten_inner)),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::UnionPayload { value, case_id } => {
                state.depth += 1;
                let rewritten_value = self.rewrite_place(*value, state);
                state.depth -= 1;
                TypedExpr {
                    kind: TypedExprKind::UnionPayload {
                        value: Box::new(rewritten_value),
                        case_id,
                    },
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::ListTail(inner, offset) => {
                state.depth += 1;
                let rewritten_inner = self.rewrite_place(*inner, state);
                state.depth -= 1;
                TypedExpr {
                    kind: TypedExprKind::ListTail(Box::new(rewritten_inner), offset),
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            _ => self.rewrite(expr, state),
        }
    }

    fn rewrite_local(&mut self, id: usize, ty: Type, span: Span, state: &mut FnState) -> TypedExpr {
        if let Some(subst) = state.env_subst.get(&id).cloned() {
            state.changed = true;
            return TypedExpr { span, ..subst };
        }
        if let Some(known) = state.env_known.get(&id).cloned() {
            if known.bound.is_empty()
                && !known.borrowed
                && !matches!(known.ty, Type::Reference(_, false))
                && !matches!(ty, Type::Reference(_, false))
            {
                state.changed = true;
                return self.materialize(&known.with_outer_ty(ty, span, false));
            }
            if let Some(entry) = state.pending_mat.get_mut(&id) {
                entry.1 = true;
            }
        }
        TypedExpr {
            kind: TypedExprKind::Local(id),
            ty,
            span,
        }
    }

    fn rewrite_block(
        &mut self,
        bindings: Vec<(Local, TypedExpr)>,
        result: TypedExpr,
        ty: Type,
        span: Span,
        in_scrutinee: bool,
        state: &mut FnState,
    ) -> TypedExpr {
        let mut saved_known: Vec<(usize, Option<Known>)> = Vec::new();
        let mut saved_choice: Vec<(usize, Option<KnownChoice>)> = Vec::new();
        let mut saved_ctors: Vec<(usize, Option<usize>)> = Vec::new();
        let mut saved_ctor_known: Vec<(usize, Option<(usize, Known)>)> = Vec::new();
        let mut saved_ctor_tails: Vec<(usize, bool)> = Vec::new();
        let mut saved_fields: Vec<SavedFieldEntry> = Vec::new();
        let mut saved_field_choices: Vec<(FieldPath, Option<KnownChoice>)> = Vec::new();
        let mut saved_pure_agg: Vec<(usize, bool)> = Vec::new();
        let mut saved_records: Vec<(usize, bool)> = Vec::new();
        let mut saved_mut: Vec<usize> = Vec::new();
        let mut choice_slots: BTreeMap<usize, (Local, TypedExpr, Vec<Known>)> = BTreeMap::new();
        let mut field_choice_slots: BTreeMap<usize, (Local, TypedExpr, usize, Type, Vec<Known>)> =
            BTreeMap::new();
        let mut new_bindings: Vec<(Local, TypedExpr)> = Vec::with_capacity(bindings.len());

        for (local, init) in bindings {
            super::fusion_law::count_binding_visit(1);
            let mut rewritten_init = self.rewrite(init, state);
            if local.mutable && state.mutated.insert(local.id) {
                saved_mut.push(local.id);
            }
            if !local.mutable && !state.mutated.contains(&local.id) {
                let allow_hoist = !(local.provenance == crate::syntax::Provenance::Generated
                    && local.name == "$contract.result"
                    && ce_inline::expr_contains_return(&rewritten_init));
                // PS19 (FP-K14): flatten non-drop prelude blocks out of immutable `Record`/`Tuple`
                // initializers (`let m = { let v = ...; State { run: ... } }`) so field tracking
                // and Rule E see the record literal directly.
                if allow_hoist
                    && is_record_or_tuple_or_ref(&local.ty)
                    && matches!(rewritten_init.kind, TypedExprKind::Block { .. })
                {
                    let types = self.types();
                    while let TypedExprKind::Block {
                        ref bindings,
                        ref result,
                    } = rewritten_init.kind
                        && bindings.iter().all(|(l, init)| {
                            !l.ty.needs_drop(&types) && !self.owns_statement_temporary(init)
                        })
                        && !self.owns_statement_temporary(result)
                    {
                        let TypedExprKind::Block { bindings, result } = rewritten_init.kind else {
                            unreachable!()
                        };
                        if !bindings.is_empty() {
                            state.changed = true;
                        }
                        for (h_local, h_init) in bindings {
                            if h_local.mutable && state.mutated.insert(h_local.id) {
                                saved_mut.push(h_local.id);
                            }
                            if !h_local.mutable && !state.mutated.contains(&h_local.id) {
                                if let Some(hk) = self.extract_known(&h_init, state) {
                                    let prev = state.env_known.insert(h_local.id, hk);
                                    saved_known.push((h_local.id, prev));
                                }
                                if !state.disable_field_tracking {
                                    self.record_field_knowns(
                                        h_local.id,
                                        &h_init,
                                        state,
                                        &mut saved_fields,
                                    );
                                }
                            }
                            new_bindings.push((h_local, h_init));
                        }
                        rewritten_init = *result;
                    }
                }
                if let Some((hoisted, known)) =
                    self.extract_known_with_block(&rewritten_init, state, allow_hoist)
                {
                    if !hoisted.is_empty() && !known.borrowed {
                        state.changed = true;
                        for (h_local, h_init) in hoisted {
                            if h_local.mutable && state.mutated.insert(h_local.id) {
                                saved_mut.push(h_local.id);
                            }
                            if !h_local.mutable
                                && !state.mutated.contains(&h_local.id)
                                && let Some(hk) = self.extract_known(&h_init, state)
                            {
                                let prev = state.env_known.insert(h_local.id, hk);
                                saved_known.push((h_local.id, prev));
                            }
                            new_bindings.push((h_local, h_init));
                        }
                        rewritten_init = self.materialize(&known);
                    }
                    let prev = state.env_known.insert(local.id, known);
                    saved_known.push((local.id, prev));
                } else if let Some((tag_expr, arms)) =
                    self.extract_choice_source(&rewritten_init, state)
                {
                    let tag_id = self.fresh_local_id();
                    let tag_local = Local {
                        id: tag_id,
                        ty: Type::I64,
                        name: format!("$fn_tag_{tag_id}"),
                        mutable: false,
                        span: local.span,
                        provenance: Provenance::Generated,
                    };
                    let choice = KnownChoice {
                        tag_local: tag_id,
                        arms: arms.clone(),
                        ty: local.ty.clone(),
                        span: local.span,
                    };
                    let prev = state.env_choice.insert(local.id, choice);
                    saved_choice.push((local.id, prev));
                    choice_slots.insert(local.id, (tag_local, tag_expr, arms));
                }
                if let Some((case_id, known)) = self.extract_ctor_known(&rewritten_init, state) {
                    let prev = state.env_ctor_known.insert(local.id, (case_id, known));
                    saved_ctor_known.push((local.id, prev));
                }
                if !local.ty.needs_drop(&self.module.types()) {
                    let init_inner = unwrap_empty_block(&rewritten_init);
                    if let TypedExprKind::Construct { case_id, .. } = init_inner.kind {
                        let prev = state.env_ctors.insert(local.id, case_id);
                        saved_ctors.push((local.id, prev));
                    } else {
                        let mut tail = init_inner;
                        while let TypedExprKind::Block { result, .. } = &tail.kind {
                            tail = unwrap_empty_block(result);
                        }
                        if matches!(
                            tail.kind,
                            TypedExprKind::If { .. } | TypedExprKind::Match(_)
                        ) && self.all_tails_are_construct_or_trigger4(tail)
                        {
                            let existed = !state.env_ctor_tails.insert(local.id);
                            saved_ctor_tails.push((local.id, existed));
                        }
                    }
                }
            }
            if !state.disable_field_tracking {
                self.record_field_knowns(local.id, &rewritten_init, state, &mut saved_fields);
                if !local.mutable
                    && !state.mutated.contains(&local.id)
                    && !local.ty.has_user_drop(&self.module.types())
                    && let TypedExprKind::Record(fields) = &unwrap_empty_block(&rewritten_init).kind
                    && fields.len() == 1
                    && let (field_idx, field_expr) = &fields[0]
                    && matches!(field_expr.ty, Type::Function(..))
                    && let Some((tag_expr, arms)) = self.extract_choice_source(field_expr, state)
                {
                    let tag_id = self.fresh_local_id();
                    let tag_local = Local {
                        id: tag_id,
                        ty: Type::I64,
                        name: format!("$fn_tag_{tag_id}"),
                        mutable: false,
                        span: local.span,
                        provenance: Provenance::Generated,
                    };
                    let choice = KnownChoice {
                        tag_local: tag_id,
                        arms: arms.clone(),
                        ty: field_expr.ty.clone(),
                        span: local.span,
                    };
                    let key = (local.id, vec![*field_idx]);
                    let prev = state.env_field_choices.insert(key.clone(), choice);
                    saved_field_choices.push((key, prev));
                    field_choice_slots.insert(
                        local.id,
                        (tag_local, tag_expr, *field_idx, field_expr.ty.clone(), arms),
                    );
                }
            }
            if !local.mutable && !state.mutated.contains(&local.id) {
                let init_inner = unwrap_empty_block(&rewritten_init);
                let is_pure_agg = match &init_inner.kind {
                    TypedExprKind::Record(_) | TypedExprKind::Tuple(_) => {
                        self.is_pure_binding_init(init_inner, state)
                    }
                    TypedExprKind::Local(src_id) => state.env_pure_agg.contains(src_id),
                    _ => false,
                };
                if is_pure_agg {
                    let existed = !state.env_pure_agg.insert(local.id);
                    saved_pure_agg.push((local.id, existed));
                }
            }
            if is_known_record_expr(&rewritten_init, &state.env_records, self.module) {
                let existed = !state.env_records.insert(local.id);
                saved_records.push((local.id, existed));
            }
            new_bindings.push((local, rewritten_init));
        }

        state.in_match_scrutinee = in_scrutinee;
        let mut rewritten_result = self.rewrite(result, state);

        // Restore block-local environments AFTER Rule F cleanup so `is_pure_binding_init` sees them.
        let had_bindings = !new_bindings.is_empty();
        let mut live = BTreeSet::new();
        collect_locals(&rewritten_result, &mut live);
        let mut kept_rev: Vec<(Local, TypedExpr)> = Vec::with_capacity(new_bindings.len());
        for (local, init) in new_bindings.into_iter().rev() {
            if let Some((tag_local, tag_expr, arms)) = choice_slots.remove(&local.id)
                && live.contains(&tag_local.id)
            {
                state.changed = true;
                if live.contains(&local.id) {
                    let rebuilt =
                        self.rebuild_choice_from_tag(tag_local.id, &arms, &local.ty, local.span);
                    collect_locals(&rebuilt, &mut live);
                    kept_rev.push((local, rebuilt));
                }
                collect_locals(&tag_expr, &mut live);
                kept_rev.push((tag_local, tag_expr));
                continue;
            }
            if let Some((tag_local, tag_expr, field_idx, field_ty, arms)) =
                field_choice_slots.remove(&local.id)
                && live.contains(&tag_local.id)
            {
                state.changed = true;
                if live.contains(&local.id) {
                    let rebuilt_fn =
                        self.rebuild_choice_from_tag(tag_local.id, &arms, &field_ty, local.span);
                    let rebuilt = TypedExpr {
                        kind: TypedExprKind::Record(vec![(field_idx, rebuilt_fn)]),
                        ty: local.ty.clone(),
                        span: local.span,
                    };
                    collect_locals(&rebuilt, &mut live);
                    kept_rev.push((local, rebuilt));
                }
                collect_locals(&tag_expr, &mut live);
                kept_rev.push((tag_local, tag_expr));
                continue;
            }
            if !local.mutable
                && !live.contains(&local.id)
                && self.is_pure_binding_init(&init, state)
            {
                state.changed = true;
                continue;
            }
            collect_locals(&init, &mut live);
            kept_rev.push((local, init));
        }
        kept_rev.reverse();
        let mut kept = kept_rev;

        // Phase 2 Rule F: forward a trailing immutable `!needs_drop` binding directly into a
        // following `match` scrutinee when unused elsewhere, then retry Rules G/H (and trigger 4).
        rewritten_result = self.fold_rule_f_block_match(&mut kept, rewritten_result, state);

        for (id, existed) in saved_ctor_tails.into_iter().rev() {
            if !existed {
                state.env_ctor_tails.remove(&id);
            }
        }
        for (id, prev) in saved_ctor_known.into_iter().rev() {
            match prev {
                Some(entry) => {
                    state.env_ctor_known.insert(id, entry);
                }
                None => {
                    state.env_ctor_known.remove(&id);
                }
            }
        }
        for (id, prev) in saved_ctors.into_iter().rev() {
            match prev {
                Some(c) => {
                    state.env_ctors.insert(id, c);
                }
                None => {
                    state.env_ctors.remove(&id);
                }
            }
        }
        for (key, prev) in saved_field_choices.into_iter().rev() {
            match prev {
                Some(c) => {
                    state.env_field_choices.insert(key, c);
                }
                None => {
                    state.env_field_choices.remove(&key);
                }
            }
        }
        for (id, prev) in saved_choice.into_iter().rev() {
            match prev {
                Some(c) => {
                    state.env_choice.insert(id, c);
                }
                None => {
                    state.env_choice.remove(&id);
                }
            }
        }
        for (id, prev) in saved_known.into_iter().rev() {
            match prev {
                Some(k) => {
                    state.env_known.insert(id, k);
                }
                None => {
                    state.env_known.remove(&id);
                }
            }
        }
        for (id, existed) in saved_records.into_iter().rev() {
            if !existed {
                state.env_records.remove(&id);
            }
        }
        for (id, existed) in saved_pure_agg.into_iter().rev() {
            if !existed {
                state.env_pure_agg.remove(&id);
            }
        }
        for (key, prev) in saved_fields.into_iter().rev() {
            match prev {
                Some(k) => {
                    state.env_fields.insert(key, k);
                }
                None => {
                    state.env_fields.remove(&key);
                }
            }
        }
        for id in saved_mut {
            state.mutated.remove(&id);
        }

        if kept.is_empty() {
            if self.is_live_place(&rewritten_result, state)
                || self.owns_statement_temporary(&rewritten_result)
            {
                if had_bindings {
                    state.changed = true;
                }
                return TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: kept,
                        result: Box::new(rewritten_result),
                    },
                    ty,
                    span,
                };
            }
            state.changed = true;
            return rewritten_result;
        }
        if kept.len() == 1
            && !kept[0].0.mutable
            && matches!(rewritten_result.kind, TypedExprKind::Local(id) if id == kept[0].0.id)
        {
            state.changed = true;
            return self.as_value(kept.pop().unwrap().1, state);
        }

        TypedExpr {
            kind: TypedExprKind::Block {
                bindings: kept,
                result: Box::new(rewritten_result),
            },
            ty,
            span,
        }
    }

    /// Whether placing `expr` in a position that distinguishes places from values
    /// would observe the underlying storage instead of the extracted/copied value.
    fn is_live_place(&self, expr: &TypedExpr, state: &FnState) -> bool {
        match field_place_path(expr) {
            Some((root, _)) => {
                state.mutated.contains(&root) || expr.ty.needs_drop(&self.module.types())
            }
            None => expr.is_place(),
        }
    }

    fn as_value(&self, expr: TypedExpr, state: &FnState) -> TypedExpr {
        if self.is_live_place(&expr, state) || self.owns_statement_temporary(&expr) {
            let ty = expr.ty.clone();
            let span = expr.span;
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: Vec::new(),
                    result: Box::new(expr),
                },
                ty,
                span,
            }
        } else {
            expr
        }
    }

    fn is_guardless_non_drop_match(&self, matched: &TypedMatch) -> bool {
        !matched.value.ty.needs_drop(&self.module.types())
            && matched.arms.iter().all(|arm| {
                arm.guard.is_none()
                    && arm.alternatives.iter().all(|alt| {
                        alt.steps
                            .iter()
                            .all(|step| is_effect_free_pattern_expr(step.expression()))
                            && alt
                                .bindings
                                .iter()
                                .all(|(_, expr)| is_effect_free_pattern_expr(expr))
                    })
            })
    }

    fn fold_rule_f_block_match(
        &mut self,
        kept: &mut Vec<(Local, TypedExpr)>,
        rewritten_result: TypedExpr,
        state: &mut FnState,
    ) -> TypedExpr {
        let Some((last_local, last_init)) = kept.last() else {
            return rewritten_result;
        };
        let last_id = last_local.id;
        if last_local.mutable || last_local.ty.needs_drop(&self.module.types()) {
            return rewritten_result;
        }
        let init_is_live_place = self.is_live_place(last_init, state);
        let init_lends_temp = self.owns_statement_temporary(last_init);
        let direct_match = matches!(
            &rewritten_result.kind,
            TypedExprKind::Match(m)
                if matches!(m.value.kind, TypedExprKind::Local(id) if id == last_id)
                    && !match_arms_mention_local(&m.arms, last_id)
                    && m.local.id != last_id
                    && !init_lends_temp
                    && (!init_is_live_place || self.is_guardless_non_drop_match(m))
        );
        if direct_match {
            let (_, last_init) = kept.pop().unwrap();
            let TypedExprKind::Match(mut m) = rewritten_result.kind else {
                unreachable!()
            };
            state.changed = true;
            let forwarded_call = is_call_or_pipe_tail(&last_init);
            *m.value = if forwarded_call && is_union_tag_match_shape(&m) {
                state.in_match_scrutinee = true;
                self.rewrite(last_init, state)
            } else {
                last_init
            };
            return self.rewrite_match_after_value(
                *m,
                rewritten_result.ty,
                rewritten_result.span,
                state,
            );
        }
        if let TypedExprKind::Binary(op, lhs, rhs) = &rewritten_result.kind
            && !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Pipe)
            && self
                .is_atom(lhs, state)
                .is_some_and(|a| a.local_id() != Some(last_id))
            && matches!(
                &rhs.kind,
                TypedExprKind::Match(m)
                    if matches!(m.value.kind, TypedExprKind::Local(id) if id == last_id)
                        && !match_arms_mention_local(&m.arms, last_id)
                        && m.local.id != last_id
                        && !init_lends_temp
                        && (!init_is_live_place || self.is_guardless_non_drop_match(m))
            )
        {
            let (_, last_init) = kept.pop().unwrap();
            let TypedExprKind::Binary(op, lhs, rhs) = rewritten_result.kind else {
                unreachable!()
            };
            let TypedExprKind::Match(mut m) = rhs.kind else {
                unreachable!()
            };
            state.changed = true;
            let forwarded_call = is_call_or_pipe_tail(&last_init);
            *m.value = if forwarded_call && is_union_tag_match_shape(&m) {
                state.in_match_scrutinee = true;
                self.rewrite(last_init, state)
            } else {
                last_init
            };
            let new_rhs = self.rewrite_match_after_value(*m, rhs.ty, rhs.span, state);
            return TypedExpr {
                kind: TypedExprKind::Binary(op, lhs, Box::new(new_rhs)),
                ty: rewritten_result.ty,
                span: rewritten_result.span,
            };
        }
        rewritten_result
    }

    fn rewrite_match(
        &mut self,
        mut matched: TypedMatch,
        ty: Type,
        span: Span,
        state: &mut FnState,
    ) -> TypedExpr {
        let union_tag_match = is_union_tag_match_shape(&matched);
        state.in_match_scrutinee = union_tag_match;
        state.depth += 1;
        *matched.value = self.rewrite(*matched.value, state);
        state.depth -= 1;
        self.rewrite_match_after_value(matched, ty, span, state)
    }

    fn rewrite_match_after_value(
        &mut self,
        mut matched: TypedMatch,
        ty: Type,
        span: Span,
        state: &mut FnState,
    ) -> TypedExpr {
        // Rule G: if the scrutinee is a Block whose bindings are all `!needs_drop`, hoist them out.
        if let TypedExprKind::Block { bindings, result } = matched.value.kind.clone()
            && bindings
                .iter()
                .all(|(l, _)| !l.ty.needs_drop(&self.module.types()))
            && !self.owns_statement_temporary(&result)
            && (!self.is_live_place(&result, state) || self.is_guardless_non_drop_match(&matched))
        {
            state.changed = true;
            let mut saved_known: Vec<(usize, Option<Known>)> = Vec::new();
            let mut saved_ctors: Vec<(usize, Option<usize>)> = Vec::new();
            let mut saved_mut: Vec<usize> = Vec::new();
            for (local, init) in &bindings {
                if local.mutable && state.mutated.insert(local.id) {
                    saved_mut.push(local.id);
                }
                if !local.mutable && !state.mutated.contains(&local.id) {
                    if let Some(k) = self.extract_known(init, state) {
                        saved_known.push((local.id, state.env_known.insert(local.id, k)));
                    }
                    if !local.ty.needs_drop(&self.module.types())
                        && let TypedExprKind::Construct { case_id, .. } =
                            unwrap_empty_block(init).kind
                    {
                        saved_ctors.push((local.id, state.env_ctors.insert(local.id, case_id)));
                    }
                }
            }
            *matched.value = *result;
            let inner = self.rewrite_match_after_value(matched, ty, span, state);
            for (id, prev) in saved_ctors.into_iter().rev() {
                match prev {
                    Some(c) => {
                        state.env_ctors.insert(id, c);
                    }
                    None => {
                        state.env_ctors.remove(&id);
                    }
                }
            }
            for (id, prev) in saved_known.into_iter().rev() {
                match prev {
                    Some(k) => {
                        state.env_known.insert(id, k);
                    }
                    None => {
                        state.env_known.remove(&id);
                    }
                }
            }
            for id in saved_mut {
                state.mutated.remove(&id);
            }
            return wrap_bindings(bindings, inner, span);
        }

        // Rule G: known constructor literal in scrutinee position.
        if let Some(simplified) = self.try_rule_g_construct(&matched, &ty, span, state) {
            return simplified;
        }

        // PS06 (FP-C06) / PS19 (FP-K14): known tuple literal or tracked tuple local destructuring.
        if let Some(simplified) = self.try_rule_g_tuple(&matched, &ty, span, state) {
            return simplified;
        }

        // PS06 (FP-C04): known union local holding a known function payload (`Maybe<A -> B>`,
        // `Result<A -> B, E>`, single-function-payload newtype union), including `ref` scrutinees.
        let ctor_scrutinee = {
            let mut e = unwrap_empty_block(&matched.value);
            while let TypedExprKind::Borrow(place, false)
            | TypedExprKind::BorrowOperand(place)
            | TypedExprKind::ReferenceOperand(place)
            | TypedExprKind::Dereference(place) = &e.kind
            {
                e = unwrap_empty_block(place);
            }
            if let TypedExprKind::Local(id) = e.kind
                && !e.ty.has_user_drop(&self.module.types())
            {
                Some(id)
            } else {
                None
            }
        };
        if let Some(id) = ctor_scrutinee
            && let Some((case_id, known)) = state.env_ctor_known.get(&id).cloned()
            && let Some(selected_idx) =
                select_simple_union_arm(matched.local.id, &matched.arms, case_id)
        {
            let m_id = matched.local.id;
            let arm = &matched.arms[selected_idx];
            let alt = &arm.alternatives[0];
            let body_mentions_m = expr_mentions_local(&arm.body, m_id);
            let leaves = arm.body.ty != ty;
            if !leaves && alt.bindings.is_empty() && !body_mentions_m {
                state.changed = true;
                state.depth += 1;
                let body = self.rewrite(arm.body.clone(), state);
                state.depth -= 1;
                let mut res = self.as_value(body, state);
                res.ty = ty;
                return res;
            }
            let payload_binding = if !leaves && alt.bindings.len() == 1 && !body_mentions_m {
                let (binding, proj) = &alt.bindings[0];
                let proj_inner = match &proj.kind {
                    TypedExprKind::Borrow(inner, false)
                    | TypedExprKind::BorrowOperand(inner)
                    | TypedExprKind::ReferenceOperand(inner) => inner.as_ref(),
                    _ => proj,
                };
                let matches_payload = match &proj_inner.kind {
                    TypedExprKind::UnionPayload { value, case_id: pc } if *pc == case_id => {
                        let base = match &value.kind {
                            TypedExprKind::Dereference(inner)
                            | TypedExprKind::ReferenceOperand(inner) => inner.as_ref(),
                            _ => value.as_ref(),
                        };
                        matches!(base.kind, TypedExprKind::Local(lid) if lid == m_id)
                    }
                    _ => false,
                };
                (!binding.mutable && matches_payload).then_some(binding)
            } else {
                None
            };
            if let Some(binding) = payload_binding {
                let binding_known = if matches!(binding.ty, Type::Reference(_, false)) {
                    known.with_outer_ty(binding.ty.clone(), binding.span, true)
                } else {
                    known
                };
                let prev_known = state.env_known.insert(binding.id, binding_known);
                state.depth += 1;
                let body = self.rewrite(arm.body.clone(), state);
                state.depth -= 1;
                match prev_known {
                    Some(k) => {
                        state.env_known.insert(binding.id, k);
                    }
                    None => {
                        state.env_known.remove(&binding.id);
                    }
                }
                if !expr_mentions_local(&body, binding.id) {
                    state.changed = true;
                    let mut res = self.as_value(body, state);
                    res.ty = ty;
                    return res;
                }
                if matched.arms.len() > 1 {
                    state.changed = true;
                    let mut kept_arm = matched.arms.swap_remove(selected_idx);
                    kept_arm.body = body;
                    matched.arms = vec![kept_arm];
                    return TypedExpr {
                        kind: TypedExprKind::Match(Box::new(matched)),
                        ty,
                        span,
                    };
                }
            }
        }

        // Rule G: known constructor local (`!needs_drop`) in scrutinee position.
        if let TypedExprKind::Local(id) = matched.value.kind
            && let Some(&case_id) = state.env_ctors.get(&id)
            && let Some(selected_idx) =
                select_simple_union_arm(matched.local.id, &matched.arms, case_id)
            && matched.arms.len() > 1
        {
            state.changed = true;
            let mut arm = matched.arms.swap_remove(selected_idx);
            self.rewrite_match_arm(&mut arm, state);
            matched.arms = vec![arm];
            return TypedExpr {
                kind: TypedExprKind::Match(Box::new(matched)),
                ty,
                span,
            };
        }

        // Rule H: push union-tag match into tails of an `If` / `Match` scrutinee.
        if let Some(pushed) = self.try_rule_h(&matched, &ty, span, state) {
            return pushed;
        }

        for arm in &mut matched.arms {
            self.rewrite_match_arm(arm, state);
        }
        TypedExpr {
            kind: TypedExprKind::Match(Box::new(matched)),
            ty,
            span,
        }
    }

    fn rewrite_match_arm(&mut self, arm: &mut TypedMatchArm, state: &mut FnState) {
        for alt in &mut arm.alternatives {
            for step in &mut alt.steps {
                let expr = step.expression_mut();
                let placeholder = TypedExpr {
                    kind: TypedExprKind::Unit,
                    ty: Type::Unit,
                    span: expr.span,
                };
                let taken = std::mem::replace(expr, placeholder);
                state.depth += 1;
                *expr = self.rewrite(taken, state);
                state.depth -= 1;
            }
            for (_, proj) in &mut alt.bindings {
                let placeholder = TypedExpr {
                    kind: TypedExprKind::Unit,
                    ty: Type::Unit,
                    span: proj.span,
                };
                let taken = std::mem::replace(proj, placeholder);
                state.depth += 1;
                *proj = self.rewrite(taken, state);
                state.depth -= 1;
            }
        }
        if let Some(guard) = &mut arm.guard {
            let placeholder = TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: guard.span,
            };
            let taken = std::mem::replace(guard, placeholder);
            state.depth += 1;
            *guard = self.rewrite(taken, state);
            state.depth -= 1;
        }
        let placeholder = TypedExpr {
            kind: TypedExprKind::Unit,
            ty: Type::Unit,
            span: arm.body.span,
        };
        let taken = std::mem::replace(&mut arm.body, placeholder);
        state.depth += 1;
        arm.body = self.rewrite(taken, state);
        state.depth -= 1;
    }

    /// Whether `expr` creates a shared-borrow temporary whose lifetime belongs to the enclosing
    /// statement and therefore must not move into a shorter `let` binding, escape its evaluation
    /// unit, or be reordered.
    fn owns_statement_temporary(&self, expr: &TypedExpr) -> bool {
        lends_temporary(self.module, expr, &self.module.types())
    }

    /// PS06 (FP-C06) / PS19 (FP-K14): collapses single-arm irrefutable destructuring of a known
    /// tuple literal `(e0, e1, ...)` into direct `let` bindings, or propagates known function
    /// fields from a tracked tuple local `let pair = (f, g); match pair with | (a, b) -> ...`.
    fn try_rule_g_tuple(
        &mut self,
        matched: &TypedMatch,
        ty: &Type,
        span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        let [arm] = matched.arms.as_slice() else {
            return None;
        };
        if arm.guard.is_some() || arm.body.ty != *ty {
            return None;
        }
        let [alt] = arm.alternatives.as_slice() else {
            return None;
        };
        let m_id = matched.local.id;
        if expr_mentions_local(&arm.body, m_id) {
            return None;
        }
        let steps_ok = alt.steps.iter().all(|step| {
            matches!(
                step,
                PatternStep::Test(TypedExpr {
                    kind: TypedExprKind::Binary(BinaryOp::Equal, lhs, rhs),
                    ..
                }) if matches!(rhs.kind, TypedExprKind::Unit)
                    && matches!(
                        &lhs.kind,
                        TypedExprKind::Field(base, _)
                            if matches!(base.kind, TypedExprKind::Local(id) if id == m_id)
                    )
            )
        });
        if !steps_ok {
            return None;
        }
        let mut by_field: BTreeMap<usize, Local> = BTreeMap::new();
        for (binding, proj) in &alt.bindings {
            let TypedExprKind::Field(base, idx) = &proj.kind else {
                return None;
            };
            if !matches!(base.kind, TypedExprKind::Local(id) if id == m_id) {
                return None;
            }
            if by_field.insert(*idx, binding.clone()).is_some() {
                return None;
            }
        }
        match &matched.value.kind {
            TypedExprKind::Tuple(elements) => {
                if elements.iter().any(|e| self.owns_statement_temporary(e)) {
                    return None;
                }
                let types = self.module.types();
                // Avoid changing drop order when wildcard elements have `drop_runs_code`.
                for (idx, elem) in elements.iter().enumerate() {
                    if !by_field.contains_key(&idx) && elem.ty.drop_runs_code(&types) {
                        return None;
                    }
                }
                let mut bindings = Vec::with_capacity(elements.len());
                for (idx, elem) in elements.iter().enumerate() {
                    if let Some(binding) = by_field.remove(&idx) {
                        bindings.push((binding, elem.clone()));
                    } else if elem.ty.needs_drop(&types) || !self.is_pure_binding_init(elem, state)
                    {
                        let fresh = self.fresh_local_id();
                        bindings.push((
                            Local {
                                id: fresh,
                                ty: elem.ty.clone(),
                                name: format!("$tuple_{fresh}"),
                                mutable: false,
                                span: elem.span,
                                provenance: Provenance::Generated,
                            },
                            elem.clone(),
                        ));
                    }
                }
                if !by_field.is_empty() {
                    return None;
                }
                state.changed = true;
                state.depth += 1;
                let res =
                    self.rewrite_block(bindings, arm.body.clone(), ty.clone(), span, false, state);
                state.depth -= 1;
                Some(res)
            }
            TypedExprKind::Local(src_id)
                if !state.disable_field_tracking
                    && !by_field.is_empty()
                    && by_field.values().all(|l| !l.mutable) =>
            {
                let mut field_knowns: Vec<(usize, Known)> = Vec::with_capacity(by_field.len());
                for (&idx, binding) in &by_field {
                    let known = state.env_fields.get(&(*src_id, vec![idx]))?.clone();
                    field_knowns.push((binding.id, known));
                }
                let mut saved_known = Vec::with_capacity(field_knowns.len());
                for (bid, known) in &field_knowns {
                    saved_known.push((*bid, state.env_known.insert(*bid, known.clone())));
                }
                state.depth += 1;
                let body = self.rewrite(arm.body.clone(), state);
                state.depth -= 1;
                for (bid, prev) in saved_known.into_iter().rev() {
                    match prev {
                        Some(k) => {
                            state.env_known.insert(bid, k);
                        }
                        None => {
                            state.env_known.remove(&bid);
                        }
                    }
                }
                let any_used = field_knowns
                    .iter()
                    .any(|(bid, _)| expr_mentions_local(&body, *bid));
                if !any_used {
                    for &idx in by_field.keys() {
                        state.used_fields.insert((*src_id, vec![idx]));
                    }
                    state.changed = true;
                    let mut res = self.as_value(body, state);
                    res.ty = ty.clone();
                    return Some(res);
                }
                None
            }
            _ => None,
        }
    }

    fn try_rule_g_construct(
        &mut self,
        matched: &TypedMatch,
        ty: &Type,
        span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        let TypedExprKind::Construct {
            case_id, payload, ..
        } = &matched.value.kind
        else {
            return None;
        };
        if matched.value.ty.has_user_drop(&self.module.types()) {
            return None;
        }
        let selected_idx = select_simple_union_arm(matched.local.id, &matched.arms, *case_id)?;
        let arm = &matched.arms[selected_idx];
        let alt = &arm.alternatives[0];
        let m_id = matched.local.id;
        let body_mentions_m = expr_mentions_local(&arm.body, m_id);
        let leaves = arm.body.ty != *ty;
        let payload_owns_temp = payload
            .as_deref()
            .is_some_and(|p| self.owns_statement_temporary(p));

        if !leaves && !payload_owns_temp && alt.bindings.is_empty() && !body_mentions_m {
            let types = self.module.types();
            // GB91 (B1): a recursive union drops non-child fields in declaration order and
            // children in reverse order, whereas a `$payload` tuple drops fields in declaration
            // order. Keep the match when the payload's drop can execute user-visible code.
            if types.recursive(&matched.value.ty)
                && payload
                    .as_deref()
                    .is_some_and(|p| p.ty.drop_runs_code(&types))
            {
                return None;
            }
            state.changed = true;
            let mut body = arm.body.clone();
            state.depth += 1;
            body = self.rewrite(body, state);
            state.depth -= 1;
            let Some(payload_expr) = payload else {
                let mut res = self.as_value(body, state);
                res.ty = ty.clone();
                return Some(res);
            };
            let p_ty = payload_expr.ty.clone();
            let p_span = payload_expr.span;
            if !p_ty.needs_drop(&self.module.types())
                && self.is_pure_binding_init(payload_expr, state)
            {
                let mut res = self.as_value(body, state);
                res.ty = ty.clone();
                return Some(res);
            }
            let fresh = self.fresh_local_id();
            let tmp = Local {
                id: fresh,
                ty: p_ty,
                name: format!("$payload_{fresh}"),
                mutable: false,
                span: p_span,
                provenance: Provenance::Generated,
            };
            return Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(tmp, (**payload_expr).clone())],
                    result: Box::new(body),
                },
                ty: ty.clone(),
                span,
            });
        }

        if !leaves
            && !payload_owns_temp
            && alt.bindings.len() == 1
            && !body_mentions_m
            && let Some(payload_expr) = payload
            && let (binding, proj) = &alt.bindings[0]
            && matches!(
                &proj.kind,
                TypedExprKind::UnionPayload { value, case_id: pc }
                    if *pc == *case_id && matches!(value.kind, TypedExprKind::Local(id) if id == m_id)
            )
        {
            state.changed = true;
            let mut saved_known = None;
            let mut saved_ctor = None;
            let mut saved_mut = false;
            if binding.mutable && state.mutated.insert(binding.id) {
                saved_mut = true;
            }
            if !binding.mutable && !state.mutated.contains(&binding.id) {
                if let Some(k) = self.extract_known(payload_expr, state) {
                    saved_known = Some((binding.id, state.env_known.insert(binding.id, k)));
                }
                if !binding.ty.needs_drop(&self.module.types())
                    && let TypedExprKind::Construct {
                        case_id: inner_c, ..
                    } = unwrap_empty_block(payload_expr).kind
                {
                    saved_ctor = Some((binding.id, state.env_ctors.insert(binding.id, inner_c)));
                }
            }
            state.depth += 1;
            let body = self.rewrite(arm.body.clone(), state);
            state.depth -= 1;
            let unused_pure = !binding.mutable
                && !expr_mentions_local(&body, binding.id)
                && self.is_pure_binding_init(payload_expr, state);
            if let Some((id, prev)) = saved_ctor {
                match prev {
                    Some(c) => {
                        state.env_ctors.insert(id, c);
                    }
                    None => {
                        state.env_ctors.remove(&id);
                    }
                }
            }
            if let Some((id, prev)) = saved_known {
                match prev {
                    Some(k) => {
                        state.env_known.insert(id, k);
                    }
                    None => {
                        state.env_known.remove(&id);
                    }
                }
            }
            if saved_mut {
                state.mutated.remove(&binding.id);
            }
            if unused_pure {
                let mut res = self.as_value(body, state);
                res.ty = ty.clone();
                return Some(res);
            }
            return Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(binding.clone(), (**payload_expr).clone())],
                    result: Box::new(body),
                },
                ty: ty.clone(),
                span,
            });
        }

        if leaves || matched.arms.len() > 1 {
            state.changed = true;
            let mut kept_arm = arm.clone();
            self.rewrite_match_arm(&mut kept_arm, state);
            return Some(TypedExpr {
                kind: TypedExprKind::Match(Box::new(TypedMatch {
                    local: matched.local.clone(),
                    value: matched.value.clone(),
                    arms: vec![kept_arm],
                    from_let: matched.from_let,
                })),
                ty: ty.clone(),
                span,
            });
        }
        None
    }

    fn try_rule_h(
        &mut self,
        matched: &TypedMatch,
        ty: &Type,
        span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        if state.budget_exhausted || state.depth_limit_reached() {
            return None;
        }
        let inner = unwrap_empty_block(&matched.value);
        if !matches!(
            inner.kind,
            TypedExprKind::If { .. } | TypedExprKind::Match(_)
        ) {
            return None;
        }
        if !matched
            .arms
            .iter()
            .all(|arm| is_simple_union_arm(matched.local.id, arm))
        {
            return None;
        }
        let types = self.module.types();
        let mut ctor_tails: Vec<usize> = Vec::new();
        let mut other_tails: usize = 0;
        if !inspect_rule_h_tails(
            self.module,
            &matched.value,
            &types,
            &mut ctor_tails,
            &mut other_tails,
        ) {
            return None;
        }
        if other_tails > 1 || ctor_tails.is_empty() {
            return None;
        }
        let mut arm_counts = vec![0usize; matched.arms.len()];
        for &c in &ctor_tails {
            let idx = select_simple_union_arm(matched.local.id, &matched.arms, c)?;
            arm_counts[idx] += 1;
        }
        if other_tails == 1 {
            for count in &mut arm_counts {
                *count += 1;
            }
        }
        let allow_loop_dup = other_tails == 1
            && self.options.effort != Effort::Size
            && matched
                .arms
                .iter()
                .any(|arm| expr_contains_loop_break(&arm.body));
        let mut added = 0usize;
        for (idx, &count) in arm_counts.iter().enumerate() {
            if count >= 2 {
                let arm_nodes = count_nodes(&matched.arms[idx].body);
                let max_dup = if allow_loop_dup && count == 2 {
                    LOOP_DUPLICATE_ARM_NODES
                } else {
                    DUPLICATE_ARM_NODES
                };
                if arm_nodes > max_dup {
                    return None;
                }
                added = added.saturating_add(arm_nodes.saturating_mul(count - 1));
            }
        }
        if added > 0 && !state.can_add_nodes(added) {
            return None;
        }
        state.charge_nodes(added);
        state.changed = true;
        let mut used_arm = vec![false; matched.arms.len()];
        let rewritten = self.push_match_into_tails(
            (*matched.value).clone(),
            matched,
            ty,
            span,
            &mut used_arm,
            state,
        );
        Some(rewritten)
    }

    fn push_match_into_tails(
        &mut self,
        expr: TypedExpr,
        outer: &TypedMatch,
        outer_ty: &Type,
        outer_span: Span,
        used_arm: &mut [bool],
        state: &mut FnState,
    ) -> TypedExpr {
        match expr.kind {
            TypedExprKind::Block { bindings, result } => {
                let new_res = self
                    .push_match_into_tails(*result, outer, outer_ty, outer_span, used_arm, state);
                TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings,
                        result: Box::new(new_res),
                    },
                    ty: outer_ty.clone(),
                    span: expr.span,
                }
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let new_then = self.push_match_into_tails(
                    *then_branch,
                    outer,
                    outer_ty,
                    outer_span,
                    used_arm,
                    state,
                );
                let new_else = self.push_match_into_tails(
                    *else_branch,
                    outer,
                    outer_ty,
                    outer_span,
                    used_arm,
                    state,
                );
                TypedExpr {
                    kind: TypedExprKind::If {
                        condition,
                        then_branch: Box::new(new_then),
                        else_branch: Box::new(new_else),
                    },
                    ty: outer_ty.clone(),
                    span: expr.span,
                }
            }
            TypedExprKind::Match(mut inner_match) => {
                for arm in &mut inner_match.arms {
                    let placeholder = TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span: arm.body.span,
                    };
                    let taken = std::mem::replace(&mut arm.body, placeholder);
                    arm.body = self
                        .push_match_into_tails(taken, outer, outer_ty, outer_span, used_arm, state);
                }
                TypedExpr {
                    kind: TypedExprKind::Match(inner_match),
                    ty: outer_ty.clone(),
                    span: expr.span,
                }
            }
            TypedExprKind::Construct { case_id, .. } => {
                let idx = select_simple_union_arm(outer.local.id, &outer.arms, case_id)
                    .expect("validated by inspect_rule_h_tails");
                let mut m = if used_arm[idx] {
                    self.remap_outer_match(outer, expr, outer_ty, outer_span, state)
                } else {
                    TypedMatch {
                        local: outer.local.clone(),
                        value: Box::new(expr),
                        arms: outer.arms.clone(),
                        from_let: outer.from_let,
                    }
                };
                used_arm[idx] = true;
                let kept_arm = m.arms[idx].clone();
                m.arms = vec![kept_arm];
                if let Some(simplified) = self.try_rule_g_construct(&m, outer_ty, outer_span, state)
                {
                    return simplified;
                }
                self.rewrite_match_arm(&mut m.arms[0], state);
                TypedExpr {
                    kind: TypedExprKind::Match(Box::new(m)),
                    ty: outer_ty.clone(),
                    span: outer_span,
                }
            }
            _ => {
                let expr = self.as_value(expr, state);
                let any_used = used_arm.iter().any(|&u| u);
                let m = if any_used {
                    self.remap_outer_match(outer, expr, outer_ty, outer_span, state)
                } else {
                    TypedMatch {
                        local: outer.local.clone(),
                        value: Box::new(expr),
                        arms: outer.arms.clone(),
                        from_let: outer.from_let,
                    }
                };
                for u in used_arm.iter_mut() {
                    *u = true;
                }
                state.depth += 1;
                let res = if is_call_or_pipe_tail(&m.value) && is_union_tag_match_shape(&m) {
                    self.rewrite_match(m, outer_ty.clone(), outer_span, state)
                } else {
                    self.rewrite_match_after_value(m, outer_ty.clone(), outer_span, state)
                };
                state.depth -= 1;
                res
            }
        }
    }

    fn remap_outer_match(
        &mut self,
        outer: &TypedMatch,
        new_value: TypedExpr,
        outer_ty: &Type,
        outer_span: Span,
        state: &mut FnState,
    ) -> TypedMatch {
        // Remap `outer.local` and all locals bound inside `outer.arms`, without touching `new_value`.
        let placeholder = TypedExpr {
            kind: TypedExprKind::Unit,
            ty: new_value.ty.clone(),
            span: new_value.span,
        };
        let mut wrapper = TypedExpr {
            kind: TypedExprKind::Match(Box::new(TypedMatch {
                local: outer.local.clone(),
                value: Box::new(placeholder),
                arms: outer.arms.clone(),
                from_let: outer.from_let,
            })),
            ty: outer_ty.clone(),
            span: outer_span,
        };
        let mut remap = BTreeMap::new();
        ce_inline::remap_expr(
            &mut wrapper,
            &mut remap,
            &mut self.next_local,
            &mut state.mutated,
        );
        let TypedExprKind::Match(mut remapped) = wrapper.kind else {
            unreachable!()
        };
        *remapped.value = new_value;
        *remapped
    }

    fn record_field_knowns(
        &self,
        root_local: usize,
        init: &TypedExpr,
        state: &mut FnState,
        saved_fields: &mut Vec<SavedFieldEntry>,
    ) {
        fn walk(
            simplifier: &Simplifier<'_, '_>,
            root_local: usize,
            expr: &TypedExpr,
            path: &mut Vec<usize>,
            forbidden: &BTreeSet<usize>,
            state: &mut FnState,
            saved_fields: &mut Vec<SavedFieldEntry>,
        ) {
            let expr = unwrap_empty_block(expr);
            match &expr.kind {
                TypedExprKind::Block { bindings, result } => {
                    let mut inner_known: Vec<(usize, Option<Known>)> = Vec::new();
                    let mut inner_fields: Vec<SavedFieldEntry> = Vec::new();
                    let mut inner_forbidden = forbidden.clone();
                    for (local, b_init) in bindings {
                        inner_forbidden.insert(local.id);
                        if !local.mutable && !state.mutated.contains(&local.id) {
                            if let Some(known) = simplifier.extract_known(b_init, state) {
                                let prev = state.env_known.insert(local.id, known);
                                inner_known.push((local.id, prev));
                            }
                            let mut sub_path = Vec::new();
                            walk(
                                simplifier,
                                local.id,
                                b_init,
                                &mut sub_path,
                                forbidden,
                                state,
                                &mut inner_fields,
                            );
                        }
                    }
                    walk(
                        simplifier,
                        root_local,
                        result,
                        path,
                        &inner_forbidden,
                        state,
                        saved_fields,
                    );
                    for (key, prev) in inner_fields.into_iter().rev() {
                        match prev {
                            Some(k) => {
                                state.env_fields.insert(key, k);
                            }
                            None => {
                                state.env_fields.remove(&key);
                            }
                        }
                    }
                    for (id, prev) in inner_known.into_iter().rev() {
                        match prev {
                            Some(k) => {
                                state.env_known.insert(id, k);
                            }
                            None => {
                                state.env_known.remove(&id);
                            }
                        }
                    }
                }
                TypedExprKind::Record(fields) => {
                    for (idx, field_expr) in fields {
                        path.push(*idx);
                        walk(
                            simplifier,
                            root_local,
                            field_expr,
                            path,
                            forbidden,
                            state,
                            saved_fields,
                        );
                        path.pop();
                    }
                }
                TypedExprKind::Tuple(items) => {
                    for (idx, item_expr) in items.iter().enumerate() {
                        path.push(idx);
                        walk(
                            simplifier,
                            root_local,
                            item_expr,
                            path,
                            forbidden,
                            state,
                            saved_fields,
                        );
                        path.pop();
                    }
                }
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::ReferenceOperand(inner) => {
                    walk(
                        simplifier,
                        root_local,
                        inner,
                        path,
                        forbidden,
                        state,
                        saved_fields,
                    );
                }
                TypedExprKind::Local(src_id) if !state.mutated.contains(src_id) => {
                    let copied: Vec<(Vec<usize>, Known)> = state
                        .env_fields
                        .iter()
                        .filter(|&((k_id, _), k)| {
                            *k_id == *src_id && (forbidden.is_empty() || !k.mentions_any(forbidden))
                        })
                        .map(|((_, suffix), k)| (suffix.clone(), k.clone()))
                        .collect();
                    for (suffix, known) in copied {
                        let mut full = path.clone();
                        full.extend(suffix);
                        let key = (root_local, full);
                        let prev = state.env_fields.insert(key.clone(), known);
                        saved_fields.push((key, prev));
                    }
                    if !path.is_empty()
                        && is_fn_or_ref_fn(&expr.ty)
                        && let Some(known) = simplifier.extract_known(expr, state)
                        && (forbidden.is_empty() || !known.mentions_any(forbidden))
                    {
                        let key = (root_local, path.clone());
                        let prev = state.env_fields.insert(key.clone(), known);
                        saved_fields.push((key, prev));
                    }
                }
                TypedExprKind::Field(..) => {
                    if let Some((src_id, src_path)) = field_place_path(expr)
                        && !state.mutated.contains(&src_id)
                    {
                        let copied: Vec<(Vec<usize>, Known)> = state
                            .env_fields
                            .iter()
                            .filter(|&((k_id, suffix), k)| {
                                *k_id == src_id
                                    && suffix.starts_with(&src_path)
                                    && (forbidden.is_empty() || !k.mentions_any(forbidden))
                            })
                            .map(|((_, suffix), k)| (suffix[src_path.len()..].to_vec(), k.clone()))
                            .collect();
                        for (rem, known) in copied {
                            let mut full = path.clone();
                            full.extend(rem);
                            if !full.is_empty() {
                                let key = (root_local, full);
                                let prev = state.env_fields.insert(key.clone(), known);
                                saved_fields.push((key, prev));
                            }
                        }
                    }
                }
                _ if !path.is_empty() && is_fn_or_ref_fn(&expr.ty) => {
                    if let Some(known) = simplifier.extract_known(expr, state)
                        && (forbidden.is_empty() || !known.mentions_any(forbidden))
                    {
                        let key = (root_local, path.clone());
                        let prev = state.env_fields.insert(key.clone(), known);
                        saved_fields.push((key, prev));
                    }
                }
                _ => {}
            }
        }
        let mut path = Vec::new();
        let forbidden = BTreeSet::new();
        let before_len = saved_fields.len();
        walk(
            self,
            root_local,
            init,
            &mut path,
            &forbidden,
            state,
            saved_fields,
        );
        // If `root_local` is mutated (e.g. a state-machine iterator record mutated in place), its
        // closure field cannot be dead-eliminated by Rule F; propagating a closure that captures a
        // `needs_drop` value (such as a heap array) into the loop body would break last-use moving
        // into the surviving closure environment and force an extra copy.
        if state.mutated.contains(&root_local) && saved_fields.len() > before_len {
            let types = self.types();
            let added: Vec<_> = saved_fields.drain(before_len..).collect();
            let mut drop_keys = Vec::new();
            for (key, prev) in added {
                let clones_owned = state.env_fields.get(&key).is_some_and(|known| {
                    let mut leaves = Vec::new();
                    known.collect_local_leaves(&mut leaves);
                    leaves.iter().any(|(_, ty, _)| ty.needs_drop(&types))
                });
                if clones_owned {
                    drop_keys.push((key, prev));
                } else {
                    saved_fields.push((key, prev));
                }
            }
            for (key, prev) in drop_keys.into_iter().rev() {
                match prev {
                    Some(k) => {
                        state.env_fields.insert(key, k);
                    }
                    None => {
                        state.env_fields.remove(&key);
                    }
                }
            }
        }
    }

    /// Rule E: embeds known function captures into a cloned `$lambda` function.
    fn rewrite_closure(
        &mut self,
        lambda_id: usize,
        caps: Vec<TypedExpr>,
        ty: Type,
        span: Span,
        state: &mut FnState,
    ) -> TypedExpr {
        let mut rewritten_caps = Vec::with_capacity(caps.len());
        let mut hoisted_bindings = Vec::new();
        for cap in caps {
            let r = self.rewrite(cap, state);
            if let Some((hoisted, known)) = self.extract_known_with_block(&r, state, true)
                && !hoisted.is_empty()
                && !known.borrowed
                && hoisted
                    .iter()
                    .all(|(l, _)| !l.ty.needs_drop(&self.module.types()))
            {
                hoisted_bindings.extend(hoisted);
                rewritten_caps.push(self.materialize(&known));
            } else {
                rewritten_caps.push(r);
            }
        }
        let result = self.try_embed_closure_captures(lambda_id, rewritten_caps, ty, span, state);
        wrap_bindings(hoisted_bindings, result, span)
    }

    fn try_embed_closure_captures(
        &mut self,
        lambda_id: usize,
        caps: Vec<TypedExpr>,
        ty: Type,
        span: Span,
        state: &mut FnState,
    ) -> TypedExpr {
        if self.new_lambdas.len() >= MAX_NEW_LAMBDAS
            || state.budget_exhausted
            || state.depth_limit_reached()
            || !self.can_inline_function(lambda_id, INLINE_BODY_NODES)
        {
            return TypedExpr {
                kind: TypedExprKind::Closure(lambda_id, caps),
                ty,
                span,
            };
        }
        let Some(orig_lambda) = self.func(lambda_id).cloned() else {
            return TypedExpr {
                kind: TypedExprKind::Closure(lambda_id, caps),
                ty,
                span,
            };
        };
        if orig_lambda.module != "$lambda"
            || orig_lambda.capture_count != caps.len()
            || orig_lambda.parameters.len() < caps.len()
        {
            return TypedExpr {
                kind: TypedExprKind::Closure(lambda_id, caps),
                ty,
                span,
            };
        }
        let mut embedded: Vec<(usize, Known)> = Vec::new();
        let mut embedded_choices: Vec<(usize, KnownChoice)> = Vec::new();
        let mut embedded_fields: EmbeddedFieldList<Known> = Vec::new();
        let mut embedded_field_choices: EmbeddedFieldList<KnownChoice> = Vec::new();
        let mut kept_caps: Vec<(Local, TypedExpr)> = Vec::new();
        for (param, cap) in orig_lambda.parameters[..caps.len()].iter().zip(&caps) {
            if !param.mutable
                && is_fn_or_ref_fn(&param.ty)
                && let Some(known) = self.extract_known(cap, state)
                && param.ty == known.ty
            {
                embedded.push((param.id, known));
            } else if !param.mutable
                && matches!(param.ty, Type::Function(..))
                && let TypedExprKind::Local(cap_id) = cap.kind
                && let Some(choice) = state.env_choice.get(&cap_id).cloned()
                && param.ty == choice.ty
            {
                embedded_choices.push((param.id, choice));
            } else if !param.mutable
                && !state.disable_field_tracking
                && is_record_or_tuple_or_ref(&param.ty)
                && !param.ty.has_user_drop(&self.module.types())
                && let Some(cap_id) = match &unwrap_empty_block(cap).kind {
                    TypedExprKind::Local(id) => Some(*id),
                    TypedExprKind::Borrow(inner, false)
                    | TypedExprKind::BorrowOperand(inner)
                    | TypedExprKind::ReferenceOperand(inner) => match inner.kind {
                        TypedExprKind::Local(id) => Some(id),
                        _ => None,
                    },
                    _ => None,
                }
                && !state.mutated.contains(&cap_id)
            {
                let fields: Vec<(Vec<usize>, Known)> = state
                    .env_fields
                    .iter()
                    .filter(|&((k_id, _), _)| *k_id == cap_id)
                    .map(|((_, path), k)| (path.clone(), k.clone()))
                    .collect();
                let field_choices: Vec<(Vec<usize>, KnownChoice)> = state
                    .env_field_choices
                    .iter()
                    .filter(|&((k_id, _), _)| *k_id == cap_id)
                    .map(|((_, path), c)| (path.clone(), c.clone()))
                    .collect();
                let types = self.module.types();
                let fields_paths: Vec<&[usize]> =
                    fields.iter().map(|(p, _)| p.as_slice()).collect();
                let choice_paths: Vec<&[usize]> =
                    field_choices.iter().map(|(p, _)| p.as_slice()).collect();
                if !fields.is_empty()
                    && !sibling_fields_drop_runs_code(&param.ty, &fields_paths, &types)
                    && fields
                        .iter()
                        .all(|(_, k)| !k.bound.iter().any(KnownArg::has_scoped_local))
                {
                    embedded_fields.push((param.id, cap_id, fields));
                } else if !field_choices.is_empty()
                    && !sibling_fields_drop_runs_code(&param.ty, &choice_paths, &types)
                {
                    embedded_field_choices.push((param.id, cap_id, field_choices));
                } else {
                    kept_caps.push((param.clone(), cap.clone()));
                }
            } else {
                kept_caps.push((param.clone(), cap.clone()));
            }
        }
        if embedded.is_empty()
            && embedded_choices.is_empty()
            && embedded_fields.is_empty()
            && embedded_field_choices.is_empty()
        {
            return TypedExpr {
                kind: TypedExprKind::Closure(lambda_id, caps),
                ty,
                span,
            };
        }

        // Collect leaf locals from all embedded known/choice/field captures in deterministic order.
        let mut leaf_order: Vec<(usize, Type, Span)> = Vec::new();
        let mut leaf_seen: BTreeMap<usize, usize> = BTreeMap::new();
        let mut add_leaf =
            |simplifier: &mut Self, leaf_id: usize, leaf_ty: Type, leaf_span: Span| {
                if let std::collections::btree_map::Entry::Vacant(e) = leaf_seen.entry(leaf_id) {
                    let fresh_cap = simplifier.fresh_local_id();
                    e.insert(fresh_cap);
                    leaf_order.push((leaf_id, leaf_ty, leaf_span));
                }
            };
        for (_, known) in &embedded {
            let mut leaves = Vec::new();
            known.collect_local_leaves(&mut leaves);
            for (leaf_id, leaf_ty, leaf_span) in leaves {
                add_leaf(self, leaf_id, leaf_ty, leaf_span);
            }
        }
        for (_, choice) in &embedded_choices {
            let mut leaves = Vec::new();
            choice.collect_local_leaves(&mut leaves);
            for (leaf_id, leaf_ty, leaf_span) in leaves {
                add_leaf(self, leaf_id, leaf_ty, leaf_span);
            }
        }
        for (_, _, fields) in &embedded_fields {
            for (_, known) in fields {
                let mut leaves = Vec::new();
                known.collect_local_leaves(&mut leaves);
                for (leaf_id, leaf_ty, leaf_span) in leaves {
                    add_leaf(self, leaf_id, leaf_ty, leaf_span);
                }
            }
        }
        for (_, _, field_choices) in &embedded_field_choices {
            for (_, choice) in field_choices {
                let mut leaves = Vec::new();
                choice.collect_local_leaves(&mut leaves);
                for (leaf_id, leaf_ty, leaf_span) in leaves {
                    add_leaf(self, leaf_id, leaf_ty, leaf_span);
                }
            }
        }

        // Build cloned lambda parameters: remaining captures + new leaf captures + original args.
        let mut remap = BTreeMap::new();
        let mut new_params = Vec::with_capacity(
            kept_caps.len() + leaf_order.len() + (orig_lambda.parameters.len() - caps.len()),
        );
        let mut new_cap_exprs = Vec::with_capacity(kept_caps.len() + leaf_order.len());
        let mut new_mutated = BTreeSet::new();

        for (param, cap_expr) in kept_caps {
            let fresh = self.fresh_local_id();
            if param.mutable {
                new_mutated.insert(fresh);
            }
            remap.insert(param.id, fresh);
            let mut p = param;
            p.id = fresh;
            new_params.push(p);
            new_cap_exprs.push(cap_expr);
        }
        for (leaf_id, leaf_ty, leaf_span) in &leaf_order {
            let fresh = leaf_seen[leaf_id];
            new_params.push(Local {
                id: fresh,
                ty: leaf_ty.clone(),
                name: format!("$cap_{fresh}"),
                mutable: false,
                span: *leaf_span,
                provenance: Provenance::Generated,
            });
            new_cap_exprs.push(TypedExpr {
                kind: TypedExprKind::Local(*leaf_id),
                ty: leaf_ty.clone(),
                span: *leaf_span,
            });
        }
        for param in &orig_lambda.parameters[caps.len()..] {
            let fresh = self.fresh_local_id();
            if param.mutable {
                new_mutated.insert(fresh);
            }
            remap.insert(param.id, fresh);
            let mut p = param.clone();
            p.id = fresh;
            new_params.push(p);
        }

        let mut embedded_entries: Vec<(Local, Known)> = Vec::with_capacity(embedded.len());
        for (orig_id, mut known) in embedded {
            known.replace_local_leaves(&leaf_seen);
            let fresh = self.fresh_local_id();
            remap.insert(orig_id, fresh);
            let orig_param = orig_lambda
                .parameters
                .iter()
                .find(|p| p.id == orig_id)
                .unwrap();
            embedded_entries.push((
                Local {
                    id: fresh,
                    ty: orig_param.ty.clone(),
                    name: orig_param.name.clone(),
                    mutable: false,
                    span: orig_param.span,
                    provenance: Provenance::Generated,
                },
                known,
            ));
        }

        let mut embedded_choice_entries: Vec<(Local, KnownChoice)> =
            Vec::with_capacity(embedded_choices.len());
        for (orig_id, mut choice) in embedded_choices {
            choice.replace_local_leaves(&leaf_seen);
            let fresh = self.fresh_local_id();
            remap.insert(orig_id, fresh);
            let orig_param = orig_lambda
                .parameters
                .iter()
                .find(|p| p.id == orig_id)
                .unwrap();
            embedded_choice_entries.push((
                Local {
                    id: fresh,
                    ty: orig_param.ty.clone(),
                    name: orig_param.name.clone(),
                    mutable: false,
                    span: orig_param.span,
                    provenance: Provenance::Generated,
                },
                choice,
            ));
        }

        let mut embedded_field_entries: EmbeddedFieldList<Known> =
            Vec::with_capacity(embedded_fields.len());
        for (orig_id, cap_id, mut fields) in embedded_fields {
            for (_, known) in &mut fields {
                known.replace_local_leaves(&leaf_seen);
            }
            let fresh = self.fresh_local_id();
            remap.insert(orig_id, fresh);
            embedded_field_entries.push((fresh, cap_id, fields));
        }

        let mut embedded_field_choice_entries: EmbeddedFieldList<KnownChoice> =
            Vec::with_capacity(embedded_field_choices.len());
        for (orig_id, cap_id, mut field_choices) in embedded_field_choices {
            for (_, choice) in &mut field_choices {
                choice.replace_local_leaves(&leaf_seen);
            }
            let fresh = self.fresh_local_id();
            remap.insert(orig_id, fresh);
            embedded_field_choice_entries.push((fresh, cap_id, field_choices));
        }

        let mut body = orig_lambda.body.clone();
        ce_inline::remap_expr(
            &mut body,
            &mut remap,
            &mut self.next_local,
            &mut new_mutated,
        );
        add_mutated_roots(&body, &mut new_mutated);

        let budget = self.options.effort.added_nodes(count_nodes(&body));
        let saved_lambdas = self.new_lambdas.len();
        let mut lambda_state = FnState::new(new_mutated, budget, false);
        lambda_state.depth = state.depth + 1;
        for (local, known) in &embedded_entries {
            lambda_state.env_known.insert(local.id, known.clone());
            lambda_state
                .pending_mat
                .insert(local.id, (known.clone(), false));
        }
        for (local, choice) in &embedded_choice_entries {
            lambda_state.env_choice.insert(local.id, choice.clone());
        }
        for (fresh, _, fields) in &embedded_field_entries {
            for (path, known) in fields {
                lambda_state
                    .env_fields
                    .insert((*fresh, path.clone()), known.clone());
            }
        }
        for (fresh, _, field_choices) in &embedded_field_choice_entries {
            for (path, choice) in field_choices {
                lambda_state
                    .env_field_choices
                    .insert((*fresh, path.clone()), choice.clone());
            }
        }
        let rewritten_body = self.rewrite(body, &mut lambda_state);

        // If any embedded capture with non-empty `bound` ended up materialized as a value inside
        // the new lambda, abort embedding so we never move a closure allocation into repeated calls.
        let mut body_locals = BTreeSet::new();
        collect_locals(&rewritten_body, &mut body_locals);
        let aborted = embedded_entries.iter().any(|(l, _)| {
            lambda_state.pending_mat.get(&l.id).is_some_and(|(_, u)| *u)
                || body_locals.contains(&l.id)
        }) || embedded_choice_entries
            .iter()
            .any(|(l, _)| body_locals.contains(&l.id))
            || embedded_field_entries
                .iter()
                .any(|(fresh, _, _)| body_locals.contains(fresh))
            || embedded_field_choice_entries
                .iter()
                .any(|(fresh, _, _)| body_locals.contains(fresh));
        if aborted
            || (!lambda_state.used_fields.is_empty()
                && has_field_violation(&rewritten_body, &lambda_state.used_fields))
            || self.new_lambdas.len() >= MAX_NEW_LAMBDAS
        {
            self.new_lambdas.truncate(saved_lambdas);
            return TypedExpr {
                kind: TypedExprKind::Closure(lambda_id, caps),
                ty,
                span,
            };
        }
        for (_, cap_id, fields) in &embedded_field_entries {
            for (path, _) in fields {
                state.used_fields.insert((*cap_id, path.clone()));
            }
        }
        for (_, cap_id, field_choices) in &embedded_field_choice_entries {
            for (path, _) in field_choices {
                state.used_fields.insert((*cap_id, path.clone()));
            }
        }

        let new_id = self.original_len + self.new_lambdas.len();
        let mut new_func = orig_lambda;
        new_func.module = "$lambda".into();
        new_func.read_by_default = Vec::new();
        new_func.region_sources = None;
        new_func.callback_contracts = Vec::new();
        new_func.region_slots = None;
        new_func.name = new_id.to_string();
        new_func.visibility = Visibility::Public;
        new_func.exported = false;
        new_func.signature = Signature {
            parameters: new_params.iter().map(|p| p.ty.clone()).collect(),
            result: new_func.signature.result,
        };
        new_func.capture_count = new_cap_exprs.len();
        new_func.parameters = new_params;
        new_func.body = rewritten_body;
        new_func.is_once = false;
        new_func.owned_captures = false;
        new_func.contracts = Default::default();
        self.new_lambdas.push(new_func);
        state.changed = true;
        TypedExpr {
            kind: TypedExprKind::Closure(new_id, new_cap_exprs),
            ty,
            span,
        }
    }

    fn rewrite_call(
        &mut self,
        callee: TypedExpr,
        args: Vec<TypedExpr>,
        ty: Type,
        span: Span,
        in_scrutinee: bool,
        state: &mut FnState,
    ) -> TypedExpr {
        // Flatten chained calls `((head a0) a1)` while preserving exact call structure for fallback.
        let mut groups: Vec<(Vec<TypedExpr>, Type, Span)> = vec![(args, ty, span)];
        let mut head = callee;
        while let TypedExprKind::Call(inner_callee, inner_args) = head.kind {
            groups.push((inner_args, head.ty, head.span));
            head = *inner_callee;
        }
        groups.reverse();

        let mut done: Vec<TypedExpr> = Vec::new();
        let rewritten_head = self.rewrite_callee_head(head, state);
        if groups.len() == 1
            && let Some(rewritten_io) = self.try_rewrite_direct_io_call(
                &rewritten_head,
                &groups[0].0,
                &groups[0].1,
                groups[0].2,
                state,
            )
        {
            return rewritten_io;
        }
        if let Some((head_hoist, known)) =
            self.extract_known_with_block(&rewritten_head, state, true)
        {
            let mut flat_args: Vec<TypedExpr> = Vec::new();
            let mut group_types = Vec::with_capacity(groups.len());
            for (g_args, g_ty, g_span) in &groups {
                flat_args.extend(g_args.iter().cloned());
                group_types.push((g_args.len(), g_ty.clone(), *g_span));
            }
            if let Some(applied) = self.apply_known_call(
                known,
                flat_args,
                false,
                in_scrutinee,
                &group_types,
                head_hoist,
                &mut done,
                state,
            ) {
                return applied;
            }
        } else if let Some((choice_hoist, choice)) =
            self.extract_choice_callee(&rewritten_head, state)
        {
            let mut flat_args: Vec<TypedExpr> = Vec::new();
            for (g_args, _, _) in &groups {
                flat_args.extend(g_args.iter().cloned());
            }
            let (_, outer_ty, outer_span) = groups.last().unwrap();
            if let Some(applied) = self.apply_known_choice(
                choice,
                flat_args,
                false,
                in_scrutinee,
                outer_ty.clone(),
                *outer_span,
                choice_hoist,
                &mut done,
                state,
            ) {
                return applied;
            }
        }

        // Fallback: finish materializing callee head if `rewrite_callee_head` deferred it, then
        // rebuild original nested `Call` chain reusing any args already rewritten by `apply_known_call`.
        let mut done_iter = done.into_iter();
        let mut current = self.finish_callee_head(rewritten_head, state);
        for (g_args, g_ty, g_span) in groups {
            let rewritten_args: Vec<TypedExpr> = g_args
                .into_iter()
                .map(|a| done_iter.next().unwrap_or_else(|| self.rewrite(a, state)))
                .collect();
            current = TypedExpr {
                kind: TypedExprKind::Call(Box::new(current), rewritten_args),
                ty: g_ty,
                span: g_span,
            };
        }
        current
    }

    fn rewrite_pipe(
        &mut self,
        lhs: TypedExpr,
        rhs: TypedExpr,
        ty: Type,
        span: Span,
        in_scrutinee: bool,
        state: &mut FnState,
    ) -> TypedExpr {
        // Source evaluation order for `lhs |> f a0 ..`: `lhs` FIRST, then `f`, then `a0 ..`.
        let rewritten_lhs = self.rewrite(lhs, state);

        let (head, prefix_groups) = match rhs.kind {
            TypedExprKind::Call(inner_callee, inner_args) => {
                let mut groups = vec![(inner_args, rhs.ty, rhs.span)];
                let mut h = *inner_callee;
                while let TypedExprKind::Call(c, a) = h.kind {
                    groups.push((a, h.ty, h.span));
                    h = *c;
                }
                groups.reverse();
                (h, groups)
            }
            _ => (rhs, Vec::new()),
        };

        let rewritten_head = self.rewrite_callee_head(head, state);
        let lhs_needs_drop = match &rewritten_lhs.kind {
            TypedExprKind::BorrowOperand(inner) => inner.ty.needs_drop(&self.module.types()),
            TypedExprKind::Borrow(inner, _) if !inner.is_place() => {
                inner.ty.needs_drop(&self.module.types())
            }
            _ => rewritten_lhs.ty.needs_drop(&self.module.types()),
        };
        let rhs_may_jump = lhs_needs_drop
            && (expr_may_jump(&rewritten_head, state.caught)
                || prefix_groups
                    .iter()
                    .any(|(args, _, _)| args.iter().any(|a| expr_may_jump(a, state.caught))));
        let mut done: Vec<TypedExpr> = Vec::new();
        if !rhs_may_jump
            && let Some((head_hoist, known)) =
                self.extract_known_with_block(&rewritten_head, state, true)
        {
            let arity = self.func(known.function).map_or(0, |f| f.parameters.len());
            let mut prefix_args: Vec<TypedExpr> = Vec::new();
            for (g_args, _, _) in &prefix_groups {
                prefix_args.extend(g_args.iter().cloned());
            }
            let total_args = known.bound.len() + prefix_args.len() + 1;
            if total_args >= arity {
                let mut all_args = prefix_args;
                all_args.push(rewritten_lhs.clone());
                let group_types = vec![(all_args.len(), ty.clone(), span)];
                if let Some(applied) = self.apply_known_call(
                    known,
                    all_args,
                    true,
                    in_scrutinee,
                    &group_types,
                    head_hoist,
                    &mut done,
                    state,
                ) {
                    return applied;
                }
            }
        } else if !rhs_may_jump
            && let Some((choice_hoist, choice)) = self.extract_choice_callee(&rewritten_head, state)
        {
            let mut all_args: Vec<TypedExpr> = Vec::new();
            for (g_args, _, _) in &prefix_groups {
                all_args.extend(g_args.iter().cloned());
            }
            all_args.push(rewritten_lhs.clone());
            if let Some(applied) = self.apply_known_choice(
                choice,
                all_args,
                true,
                in_scrutinee,
                ty.clone(),
                span,
                choice_hoist,
                &mut done,
                state,
            ) {
                return applied;
            }
        }

        // Fallback: finish materializing callee head and rebuild original `Pipe` shape, reusing
        // any prefix arguments already rewritten by `apply_known_call`.
        let mut done_iter = done.into_iter();
        let mut rebuilt_rhs = self.finish_callee_head(rewritten_head, state);
        for (g_args, g_ty, g_span) in prefix_groups {
            let rewritten_args: Vec<TypedExpr> = g_args
                .into_iter()
                .map(|a| done_iter.next().unwrap_or_else(|| self.rewrite(a, state)))
                .collect();
            rebuilt_rhs = TypedExpr {
                kind: TypedExprKind::Call(Box::new(rebuilt_rhs), rewritten_args),
                ty: g_ty,
                span: g_span,
            };
        }
        TypedExpr {
            kind: TypedExprKind::Binary(
                BinaryOp::Pipe,
                Box::new(rewritten_lhs),
                Box::new(rebuilt_rhs),
            ),
            ty,
            span,
        }
    }

    fn finish_callee_head(&mut self, head: TypedExpr, state: &mut FnState) -> TypedExpr {
        if let TypedExprKind::Local(id) = head.kind {
            return self.rewrite_local(id, head.ty, head.span, state);
        }
        head
    }

    /// Rewrites a call head without prematurely materializing a `Known` local (Rule C needs it).
    fn rewrite_callee_head(&mut self, head: TypedExpr, state: &mut FnState) -> TypedExpr {
        if let TypedExprKind::Local(id) = head.kind {
            if let Some(subst) = state.env_subst.get(&id).cloned() {
                state.changed = true;
                return TypedExpr {
                    span: head.span,
                    ..subst
                };
            }
            if state.env_known.contains_key(&id) || state.env_choice.contains_key(&id) {
                return head;
            }
        }
        self.rewrite(head, state)
    }

    /// PS06 (FP-C23): rewrites `IO.run (IO.thunk work)` or `IO.run (direct_fn args)` that appear
    /// after inlining higher-order `IO` combinators directly into `work ()` / `lambda(args..., ())`.
    fn try_rewrite_direct_io_call(
        &mut self,
        head: &TypedExpr,
        raw_args: &[TypedExpr],
        ty: &Type,
        span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        if self.options.coverage || state.budget_exhausted || state.depth_limit_reached() {
            return None;
        }
        let TypedExprKind::Function(FunctionRef::User(run_id)) = head.kind else {
            return None;
        };
        if !io_direct::is_io_run(self.func(run_id)?) {
            return None;
        }
        if self.watches {
            let types = self.types();
            if !self
                .func(self.current_fn)
                .is_some_and(|cur| io_direct::drops_unseen(cur, &types, &|_| None))
            {
                return None;
            }
        }
        let [raw_action] = raw_args else {
            return None;
        };
        let rewritten_action = self.rewrite(raw_action.clone(), state);
        let types = self.types();
        let (hoist_bindings, action_tail) = match rewritten_action.kind {
            TypedExprKind::Block { bindings, result }
                if bindings
                    .iter()
                    .all(|(l, _)| !l.ty.needs_drop(&self.module.types())) =>
            {
                (bindings, *result)
            }
            kind => (
                Vec::new(),
                TypedExpr {
                    kind,
                    ty: rewritten_action.ty,
                    span: rewritten_action.span,
                },
            ),
        };
        let action_inner = io_direct::made(&action_tail);
        let TypedExprKind::Call(inner_callee, inner_args) = &action_inner.kind else {
            return None;
        };
        let TypedExprKind::Function(FunctionRef::User(inner_id)) = inner_callee.kind else {
            return None;
        };
        let inner_func = self.func(inner_id)?;
        if io_direct::is_io_thunk(inner_func)
            && let [work] = inner_args.as_slice()
        {
            let valid_work = match &work.kind {
                TypedExprKind::Closure(lid, caps) => {
                    self.func(*lid)
                        .is_some_and(|f| !f.is_once && !f.owned_captures)
                        && (!self.watches
                            || !caps.iter().any(|c| io_direct::seen_to_drop(&c.ty, &types)))
                }
                TypedExprKind::Function(FunctionRef::User(lid)) => self
                    .func(*lid)
                    .is_some_and(|f| !f.is_once && !f.owned_captures),
                _ => false,
            };
            if valid_work {
                state.changed = true;
                let direct_call = TypedExpr {
                    kind: TypedExprKind::Call(
                        Box::new(work.clone()),
                        vec![TypedExpr {
                            kind: TypedExprKind::Unit,
                            ty: Type::Unit,
                            span,
                        }],
                    ),
                    ty: ty.clone(),
                    span,
                };
                state.depth += 1;
                let simplified = self.rewrite(direct_call, state);
                state.depth -= 1;
                return Some(wrap_bindings(hoist_bindings, simplified, span));
            }
        }
        if inner_id < self.original_len
            && let Some(direct) = io_direct::direct_io_function(inner_func, self.module)
        {
            let types = self.types();
            let safe = inner_args.len() == direct.arity
                && (!self.watches
                    || !direct
                        .captures
                        .iter()
                        .any(|c| io_direct::seen_to_drop(&c.ty, &types)))
                && inner_args
                    .iter()
                    .enumerate()
                    .all(|(i, a)| direct.sources.contains(&i) || io_direct::is_idle(a, &types));
            if safe {
                state.changed = true;
                let mut passed = Vec::with_capacity(direct.sources.len() + 1);
                for &source in &direct.sources {
                    passed.push(inner_args[source].clone());
                }
                passed.push(TypedExpr {
                    kind: TypedExprKind::Unit,
                    ty: Type::Unit,
                    span,
                });
                let direct_call = TypedExpr {
                    kind: TypedExprKind::Call(
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Function(FunctionRef::User(direct.lambda)),
                            ty: direct.callee,
                            span: inner_callee.span,
                        }),
                        passed,
                    ),
                    ty: ty.clone(),
                    span,
                };
                state.depth += 1;
                let simplified = self.rewrite(direct_call, state);
                state.depth -= 1;
                return Some(wrap_bindings(hoist_bindings, simplified, span));
            }
        }
        None
    }

    fn extract_choice_callee(
        &mut self,
        head: &TypedExpr,
        state: &mut FnState,
    ) -> Option<(Vec<(Local, TypedExpr)>, KnownChoice)> {
        if let TypedExprKind::Local(id) = head.kind
            && let Some(choice) = state.env_choice.get(&id).cloned()
        {
            return Some((Vec::new(), choice));
        }
        if !state.disable_field_tracking
            && let Some((id, path)) = field_place_path(head)
            && !path.is_empty()
            && let Some(choice) = state.env_field_choices.get(&(id, path.clone())).cloned()
        {
            state.used_fields.insert((id, path));
            return Some((Vec::new(), choice));
        }
        let (tag_expr, arms) = self.extract_choice_source(head, state)?;
        let tag_id = self.fresh_local_id();
        let tag_local = Local {
            id: tag_id,
            ty: Type::I64,
            name: format!("$fn_tag_{tag_id}"),
            mutable: false,
            span: head.span,
            provenance: Provenance::Generated,
        };
        let choice = KnownChoice {
            tag_local: tag_id,
            arms,
            ty: head.ty.clone(),
            span: head.span,
        };
        Some((vec![(tag_local, tag_expr)], choice))
    }

    /// PS06 (FP-C05/FP-C22): expands a saturated call to a `KnownChoice` (`tag_local`, 2..=4
    /// `Known` arms) into a tag comparison cascade with direct/inlined calls in each arm, staging
    /// arguments once before the branch to preserve exact evaluation order and ownership.
    #[allow(clippy::too_many_arguments)]
    fn apply_known_choice(
        &mut self,
        choice: KnownChoice,
        raw_args: Vec<TypedExpr>,
        is_pipe: bool,
        in_scrutinee: bool,
        outer_ty: Type,
        outer_span: Span,
        mut head_hoist: Vec<(Local, TypedExpr)>,
        done: &mut Vec<TypedExpr>,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        if state.budget_exhausted || state.depth_limit_reached() || choice.arms.len() < 2 {
            return None;
        }
        let mut total_nodes = choice.arms.len() * 4;
        for arm in &choice.arms {
            let func = self.func(arm.function)?;
            if arm.bound.len() + raw_args.len() != func.parameters.len() {
                return None;
            }
            if self.can_inline_function(arm.function, INLINE_BODY_NODES) {
                total_nodes = total_nodes.saturating_add(self.func_nodes(arm.function));
            }
        }
        if !state.can_add_nodes(total_nodes) {
            return None;
        }
        if !head_hoist.is_empty() && raw_args.iter().any(|a| self.owns_statement_temporary(a)) {
            return None;
        }

        let sat_args: Vec<TypedExpr> = if is_pipe {
            let mut raw = raw_args;
            let piped = raw.pop()?;
            let piped = if !head_hoist.is_empty() || !raw.is_empty() {
                self.stage_piped_before_hoist(piped, &mut head_hoist, state)?
            } else {
                piped
            };
            let mut out: Vec<TypedExpr> = raw.into_iter().map(|a| self.rewrite(a, state)).collect();
            out.push(piped);
            out
        } else {
            raw_args
                .into_iter()
                .map(|a| self.rewrite(a, state))
                .collect()
        };

        let mut arg_bindings: Vec<(Local, TypedExpr)> = Vec::new();
        let mut arg_refs: Vec<TypedExpr> = Vec::with_capacity(sat_args.len());
        let mut ok = true;
        for arg in &sat_args {
            if self.owns_statement_temporary(arg) {
                ok = false;
                break;
            }
            if self.is_atom(arg, state).is_some() {
                arg_refs.push(arg.clone());
                continue;
            }
            match &arg.kind {
                TypedExprKind::Borrow(place, is_mut) if is_field_only_place(place) => {
                    arg_refs.push(TypedExpr {
                        kind: TypedExprKind::Borrow(place.clone(), *is_mut),
                        ty: arg.ty.clone(),
                        span: arg.span,
                    });
                }
                TypedExprKind::BorrowOperand(inner) if is_field_only_place(inner) => {
                    arg_refs.push(arg.clone());
                }
                TypedExprKind::BorrowOperand(inner) if matches!(&arg.ty, Type::Reference(r, false) if **r == inner.ty) =>
                {
                    let tmp_id = self.fresh_local_id();
                    let tmp_ty = inner.ty.clone();
                    let tmp_local = Local {
                        id: tmp_id,
                        ty: tmp_ty.clone(),
                        name: format!("$choice_arg_{tmp_id}"),
                        mutable: false,
                        span: inner.span,
                        provenance: Provenance::Generated,
                    };
                    arg_bindings.push((tmp_local, (**inner).clone()));
                    arg_refs.push(TypedExpr {
                        kind: TypedExprKind::Borrow(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(tmp_id),
                                ty: tmp_ty,
                                span: arg.span,
                            }),
                            false,
                        ),
                        ty: arg.ty.clone(),
                        span: arg.span,
                    });
                }
                TypedExprKind::BorrowOperand(_) => {
                    ok = false;
                    break;
                }
                _ => {
                    let tmp_id = self.fresh_local_id();
                    let tmp_local = Local {
                        id: tmp_id,
                        ty: arg.ty.clone(),
                        name: format!("$choice_arg_{tmp_id}"),
                        mutable: false,
                        span: arg.span,
                        provenance: Provenance::Generated,
                    };
                    arg_bindings.push((tmp_local, arg.clone()));
                    arg_refs.push(TypedExpr {
                        kind: TypedExprKind::Local(tmp_id),
                        ty: arg.ty.clone(),
                        span: arg.span,
                    });
                }
            }
        }
        if !ok {
            if is_pipe {
                let mut rest = sat_args;
                rest.pop();
                done.extend(rest);
            } else {
                done.extend(sat_args);
            }
            return None;
        }

        let group_types = vec![(arg_refs.len(), outer_ty.clone(), outer_span)];
        let mut arm_exprs: Vec<TypedExpr> = Vec::with_capacity(choice.arms.len());
        for arm in &choice.arms {
            let applied = self.apply_already_rewritten(
                arm.clone(),
                arg_refs.clone(),
                false,
                in_scrutinee,
                &group_types,
                Vec::new(),
                state,
            )?;
            arm_exprs.push(applied);
        }

        state.changed = true;
        let mut dispatched = arm_exprs.pop().unwrap();
        for (idx, arm_expr) in arm_exprs.into_iter().enumerate().rev() {
            let cond = TypedExpr {
                kind: TypedExprKind::Binary(
                    BinaryOp::Equal,
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Local(choice.tag_local),
                        ty: Type::I64,
                        span: outer_span,
                    }),
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Int(idx as u128),
                        ty: Type::I64,
                        span: outer_span,
                    }),
                ),
                ty: Type::Bool,
                span: outer_span,
            };
            dispatched = TypedExpr {
                kind: TypedExprKind::If {
                    condition: Box::new(cond),
                    then_branch: Box::new(arm_expr),
                    else_branch: Box::new(dispatched),
                },
                ty: outer_ty.clone(),
                span: outer_span,
            };
        }
        let mut pre = head_hoist;
        pre.extend(arg_bindings);
        Some(wrap_bindings(pre, dispatched, outer_span))
    }

    /// Rule C: applies `raw_args` (already rewritten ONLY if `is_pipe` for the last element) to
    /// `known`. Returns `None` if Rule D declines and no over-application/partial simplification
    /// applies (caller rebuilds original shape after rewriting any remaining unrewritten args).
    #[allow(clippy::too_many_arguments)]
    fn apply_known_call(
        &mut self,
        known: Known,
        raw_args: Vec<TypedExpr>,
        is_pipe: bool,
        in_scrutinee: bool,
        group_types: &[(usize, Type, Span)],
        mut head_hoist: Vec<(Local, TypedExpr)>,
        done: &mut Vec<TypedExpr>,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        let func = self.func(known.function)?.clone();
        let arity = func.parameters.len();
        let bound_len = known.bound.len();
        if bound_len > arity {
            return None;
        }
        let total = bound_len + raw_args.len();
        let (_, outer_ty, outer_span) = group_types.last()?.clone();

        if total < arity {
            // Partial application: rewrite args and return materialized call with hoisted bindings.
            let rewritten_args: Vec<TypedExpr> = raw_args
                .into_iter()
                .map(|a| self.rewrite(a, state))
                .collect();
            let callee = self.materialize_unborrowed(&known);
            let call = TypedExpr {
                kind: TypedExprKind::Call(Box::new(callee), rewritten_args),
                ty: outer_ty,
                span: outer_span,
            };
            return Some(wrap_bindings(head_hoist, call, outer_span));
        }

        let sat_count = arity - bound_len;
        let is_over_applied = total > arity;

        if (is_over_applied || !head_hoist.is_empty())
            && raw_args
                .iter()
                .any(|arg| self.owns_statement_temporary(arg))
        {
            return None;
        }

        if is_over_applied {
            // Over-application: split into saturated call + remaining args.
            let mut raw_iter = raw_args;
            let rest_raw = raw_iter.split_off(sat_count);
            let sat_raw = raw_iter;

            // For a pipe (`lhs |> f a0 ..`), `lhs` is the last element of `rest_raw` and was
            // ALREADY evaluated first; stage it before `head_hoist` and `sat_raw` if needed.
            let mut pipe_pre = Vec::new();
            let rest_prepared: Vec<TypedExpr> = if is_pipe {
                let mut r = rest_raw;
                let piped = r.pop()?;
                if matches!(piped.kind, TypedExprKind::BorrowOperand(_)) {
                    return None;
                }
                let staged_piped = if self.is_atom(&piped, state).is_some()
                    || self.extract_known(&piped, state).is_some()
                {
                    piped
                } else {
                    let id = self.fresh_local_id();
                    let p_ty = piped.ty.clone();
                    let p_span = piped.span;
                    pipe_pre.push((
                        Local {
                            id,
                            ty: p_ty.clone(),
                            name: format!("$pipe_{id}"),
                            mutable: false,
                            span: p_span,
                            provenance: Provenance::Generated,
                        },
                        piped,
                    ));
                    TypedExpr {
                        kind: TypedExprKind::Local(id),
                        ty: p_ty,
                        span: p_span,
                    }
                };
                let mut rewritten_rest: Vec<TypedExpr> =
                    r.into_iter().map(|a| self.rewrite(a, state)).collect();
                rewritten_rest.push(staged_piped);
                rewritten_rest
            } else {
                rest_raw
            };

            let sat_ty = fn_type_after(&func, arity);
            let sat_args: Vec<TypedExpr> = sat_raw
                .into_iter()
                .map(|a| self.rewrite(a, state))
                .collect();
            let sat_eval_order: Vec<usize> = (0..sat_args.len()).collect();

            let mut pre = pipe_pre;
            pre.append(&mut head_hoist);

            let sat_result = if self.can_inline_with_triggers(
                known.function,
                &func,
                &known,
                &sat_args,
                true,
                false,
                state,
            ) {
                match self.inline_call(
                    known.function,
                    &func,
                    known,
                    sat_args.clone(),
                    &sat_eval_order,
                    false,
                    sat_ty.clone(),
                    outer_span,
                    state,
                ) {
                    Some(res) => res,
                    None => {
                        // GA96: return already-rewritten arguments to the caller so fallback
                        // rebuilding never rewrites nested over-applications exponentially.
                        done.extend(sat_args);
                        if is_pipe {
                            let mut rest = rest_prepared;
                            rest.pop();
                            done.extend(rest);
                        }
                        return None;
                    }
                }
            } else {
                let callee = self.materialize_unborrowed(&known);
                TypedExpr {
                    kind: TypedExprKind::Call(Box::new(callee), sat_args),
                    ty: sat_ty,
                    span: outer_span,
                }
            };

            let rewritten_rest: Vec<TypedExpr> = if is_pipe {
                rest_prepared
            } else {
                rest_prepared
                    .into_iter()
                    .map(|a| self.rewrite(a, state))
                    .collect()
            };

            if let Some((sat_hoist, next_known)) =
                self.extract_known_with_block(&sat_result, state, true)
            {
                pre.extend(sat_hoist);
                let rest_groups = vec![(rewritten_rest.len(), outer_ty.clone(), outer_span)];
                if let Some(applied) = self.apply_already_rewritten(
                    next_known,
                    rewritten_rest.clone(),
                    false,
                    in_scrutinee,
                    &rest_groups,
                    pre.clone(),
                    state,
                ) {
                    return Some(applied);
                }
            }
            if let Some(inlined) = self.try_inline_partial_over_app(
                &sat_result,
                &rewritten_rest,
                in_scrutinee,
                &outer_ty,
                outer_span,
                state,
            ) {
                return Some(wrap_bindings(pre, inlined, outer_span));
            }
            let call = TypedExpr {
                kind: TypedExprKind::Call(Box::new(sat_result), rewritten_rest),
                ty: outer_ty,
                span: outer_span,
            };
            return Some(wrap_bindings(pre, call, outer_span));
        }

        // Saturated call (`total == arity`).
        let mut head_hoist = head_hoist;
        let sat_args: Vec<TypedExpr> = if is_pipe {
            let mut raw = raw_args;
            let piped = raw.pop()?;
            let piped = if !head_hoist.is_empty() {
                self.stage_piped_before_hoist(piped, &mut head_hoist, state)?
            } else {
                piped
            };
            let mut out: Vec<TypedExpr> = raw.into_iter().map(|a| self.rewrite(a, state)).collect();
            out.push(piped);
            out
        } else {
            raw_args
                .into_iter()
                .map(|a| self.rewrite(a, state))
                .collect()
        };
        let eval_order: Vec<usize> = if is_pipe {
            let last = sat_args.len() - 1;
            let mut order = Vec::with_capacity(sat_args.len());
            order.push(last);
            order.extend(0..last);
            order
        } else {
            (0..sat_args.len()).collect()
        };

        let inlined = if self.can_inline_with_triggers(
            known.function,
            &func,
            &known,
            &sat_args,
            false,
            in_scrutinee,
            state,
        ) {
            self.inline_call(
                known.function,
                &func,
                known.clone(),
                sat_args.clone(),
                &eval_order,
                is_pipe,
                outer_ty.clone(),
                outer_span,
                state,
            )
        } else {
            None
        };
        let Some(inlined) = inlined else {
            // `sat_args` were already rewritten; rebuild directly without rewriting them again.
            let callee = self.materialize_unborrowed(&known);
            let call = if is_pipe {
                let mut args_rev = sat_args;
                let piped = args_rev.pop()?;
                let rhs = if args_rev.is_empty() {
                    callee
                } else {
                    TypedExpr {
                        kind: TypedExprKind::Call(Box::new(callee), args_rev),
                        ty: fn_type_after(&func, arity - 1),
                        span: outer_span,
                    }
                };
                TypedExpr {
                    kind: TypedExprKind::Binary(BinaryOp::Pipe, Box::new(piped), Box::new(rhs)),
                    ty: outer_ty,
                    span: outer_span,
                }
            } else {
                TypedExpr {
                    kind: TypedExprKind::Call(Box::new(callee), sat_args),
                    ty: outer_ty,
                    span: outer_span,
                }
            };
            return Some(wrap_bindings(head_hoist, call, outer_span));
        };
        Some(wrap_bindings(head_hoist, inlined, outer_span))
    }

    /// Stages a piped operand into a temporary placed before `head_hoist` so callee initialization
    /// never runs before the piped operand. Preserves borrows of places by staging the reference
    /// itself, and leaves explicit rvalue-borrow temporaries untouched.
    fn stage_piped_before_hoist(
        &mut self,
        piped: TypedExpr,
        head_hoist: &mut Vec<(Local, TypedExpr)>,
        state: &FnState,
    ) -> Option<TypedExpr> {
        if self.is_atom(&piped, state).is_some() && !matches!(piped.kind, TypedExprKind::Local(_)) {
            return Some(piped);
        }
        let span = piped.span;
        let ty = piped.ty.clone();
        match piped.kind {
            TypedExprKind::BorrowOperand(inner) => {
                let staged = self.stage_piped_before_hoist(*inner, head_hoist, state)?;
                Some(TypedExpr {
                    kind: TypedExprKind::BorrowOperand(Box::new(staged)),
                    ty,
                    span,
                })
            }
            TypedExprKind::Borrow(inner, mutable) => {
                let borrow = TypedExpr {
                    kind: TypedExprKind::Borrow(inner, mutable),
                    ty: ty.clone(),
                    span,
                };
                if self.owns_statement_temporary(&borrow) {
                    return None;
                }
                let TypedExprKind::Borrow(inner, mutable) = borrow.kind else {
                    unreachable!()
                };
                if let TypedExprKind::Local(id) = inner.kind
                    && !mutable
                    && !state.mutated.contains(&id)
                {
                    return Some(TypedExpr {
                        kind: TypedExprKind::Borrow(inner, false),
                        ty,
                        span,
                    });
                }
                if inner.is_place() {
                    let tmp_id = self.fresh_local_id();
                    let tmp_local = Local {
                        id: tmp_id,
                        ty: ty.clone(),
                        name: format!("$pipe_{tmp_id}"),
                        mutable: false,
                        span,
                        provenance: Provenance::Generated,
                    };
                    head_hoist.insert(
                        0,
                        (
                            tmp_local,
                            TypedExpr {
                                kind: TypedExprKind::Borrow(inner, mutable),
                                ty: ty.clone(),
                                span,
                            },
                        ),
                    );
                    return Some(TypedExpr {
                        kind: TypedExprKind::Local(tmp_id),
                        ty,
                        span,
                    });
                }
                let inner_ty = inner.ty.clone();
                let inner_span = inner.span;
                let tmp_id = self.fresh_local_id();
                let tmp_local = Local {
                    id: tmp_id,
                    ty: inner_ty.clone(),
                    name: format!("$pipe_{tmp_id}"),
                    mutable,
                    span: inner_span,
                    provenance: Provenance::Generated,
                };
                head_hoist.insert(0, (tmp_local, *inner));
                Some(TypedExpr {
                    kind: TypedExprKind::Borrow(
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(tmp_id),
                            ty: inner_ty,
                            span: inner_span,
                        }),
                        mutable,
                    ),
                    ty,
                    span,
                })
            }
            other => {
                let tmp_id = self.fresh_local_id();
                let tmp_local = Local {
                    id: tmp_id,
                    ty: ty.clone(),
                    name: format!("$pipe_{tmp_id}"),
                    mutable: false,
                    span,
                    provenance: Provenance::Generated,
                };
                head_hoist.insert(
                    0,
                    (
                        tmp_local,
                        TypedExpr {
                            kind: other,
                            ty: ty.clone(),
                            span,
                        },
                    ),
                );
                Some(TypedExpr {
                    kind: TypedExprKind::Local(tmp_id),
                    ty,
                    span,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_already_rewritten(
        &mut self,
        known: Known,
        sat_args: Vec<TypedExpr>,
        is_pipe: bool,
        in_scrutinee: bool,
        group_types: &[(usize, Type, Span)],
        head_hoist: Vec<(Local, TypedExpr)>,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        let func = self.func(known.function)?.clone();
        let arity = func.parameters.len();
        let bound_len = known.bound.len();
        let (_, outer_ty, outer_span) = group_types.last()?.clone();
        let mut head_hoist = head_hoist;
        let mut sat_args = sat_args;
        if bound_len + sat_args.len() == arity {
            if is_pipe && !head_hoist.is_empty() {
                let piped = sat_args.pop()?;
                let staged = self.stage_piped_before_hoist(piped, &mut head_hoist, state)?;
                sat_args.push(staged);
            }
            let eval_order: Vec<usize> = if is_pipe {
                let last = sat_args.len() - 1;
                let mut order = Vec::with_capacity(sat_args.len());
                order.push(last);
                order.extend(0..last);
                order
            } else {
                (0..sat_args.len()).collect()
            };
            if self.can_inline_with_triggers(
                known.function,
                &func,
                &known,
                &sat_args,
                false,
                in_scrutinee,
                state,
            ) && let Some(inlined) = self.inline_call(
                known.function,
                &func,
                known.clone(),
                sat_args.clone(),
                &eval_order,
                is_pipe,
                outer_ty.clone(),
                outer_span,
                state,
            ) {
                return Some(wrap_bindings(head_hoist, inlined, outer_span));
            }
            let callee = self.materialize_unborrowed(&known);
            let call = TypedExpr {
                kind: TypedExprKind::Call(Box::new(callee), sat_args),
                ty: outer_ty,
                span: outer_span,
            };
            return Some(wrap_bindings(head_hoist, call, outer_span));
        }
        if bound_len + sat_args.len() < arity {
            let callee = self.materialize_unborrowed(&known);
            let call = TypedExpr {
                kind: TypedExprKind::Call(Box::new(callee), sat_args),
                ty: outer_ty,
                span: outer_span,
            };
            return Some(wrap_bindings(head_hoist, call, outer_span));
        }
        // Further over-application: split again.
        let sat_count = arity - bound_len;
        let mut rest = sat_args;
        let remaining = rest.split_off(sat_count);
        let sat_ty = fn_type_after(&func, arity);
        let sat_eval_order: Vec<usize> = (0..rest.len()).collect();
        let sat_result = if self.can_inline_with_triggers(
            known.function,
            &func,
            &known,
            &rest,
            true,
            false,
            state,
        ) {
            match self.inline_call(
                known.function,
                &func,
                known.clone(),
                rest.clone(),
                &sat_eval_order,
                false,
                sat_ty.clone(),
                outer_span,
                state,
            ) {
                Some(inlined) => inlined,
                None => {
                    let callee = self.materialize_unborrowed(&known);
                    TypedExpr {
                        kind: TypedExprKind::Call(Box::new(callee), rest),
                        ty: sat_ty,
                        span: outer_span,
                    }
                }
            }
        } else {
            let callee = self.materialize_unborrowed(&known);
            TypedExpr {
                kind: TypedExprKind::Call(Box::new(callee), rest),
                ty: sat_ty,
                span: outer_span,
            }
        };
        let mut pre = head_hoist;
        if let Some((sat_hoist, next_known)) =
            self.extract_known_with_block(&sat_result, state, true)
        {
            pre.extend(sat_hoist);
            let rest_groups = vec![(remaining.len(), outer_ty, outer_span)];
            return self.apply_already_rewritten(
                next_known,
                remaining,
                false,
                in_scrutinee,
                &rest_groups,
                pre,
                state,
            );
        }
        if let Some(inlined) = self.try_inline_partial_over_app(
            &sat_result,
            &remaining,
            in_scrutinee,
            &outer_ty,
            outer_span,
            state,
        ) {
            return Some(wrap_bindings(pre, inlined, outer_span));
        }
        let call = TypedExpr {
            kind: TypedExprKind::Call(Box::new(sat_result), remaining),
            ty: outer_ty,
            span: outer_span,
        };
        Some(wrap_bindings(pre, call, outer_span))
    }

    /// Attempts to inline a saturated application formed when an over-application produces a
    /// partial `Call(Function(User(id)), partial_args)` whose arguments are not all atoms
    /// (for example `State.Bind (put (s * 31 + v)) k` immediately applied to `s1`).
    fn try_inline_partial_over_app(
        &mut self,
        sat_result: &TypedExpr,
        remaining: &[TypedExpr],
        in_scrutinee: bool,
        outer_ty: &Type,
        outer_span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        let mut inner = sat_result;
        let mut hoisted: Vec<&[(Local, TypedExpr)]> = Vec::new();
        while let TypedExprKind::Block { bindings, result } = &inner.kind {
            if bindings
                .iter()
                .any(|(l, _)| l.ty.needs_drop(&self.module.types()))
            {
                return None;
            }
            hoisted.push(bindings);
            inner = result;
        }
        let TypedExprKind::Call(callee, partial_args) = &inner.kind else {
            return None;
        };
        let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
            return None;
        };
        if !self.is_known_fn_allowed(id) {
            return None;
        }
        let func = self.func(id)?.clone();
        let arity = func.parameters.len();
        if partial_args.len() + remaining.len() != arity {
            return None;
        }
        let mut all_args = Vec::with_capacity(arity);
        all_args.extend(partial_args.iter().cloned());
        all_args.extend(remaining.iter().cloned());
        let known = Known {
            function: id,
            bound: Vec::new(),
            borrowed: false,
            ty: callee.ty.clone(),
            span: callee.span,
        };
        if !self.can_inline_with_triggers(id, &func, &known, &all_args, false, in_scrutinee, state)
        {
            return None;
        }
        let eval_order: Vec<usize> = (0..arity).collect();
        let inlined = self.inline_call(
            id,
            &func,
            known,
            all_args,
            &eval_order,
            false,
            outer_ty.clone(),
            outer_span,
            state,
        )?;
        let mut pre = Vec::new();
        for group in hoisted {
            pre.extend(group.iter().cloned());
        }
        Some(wrap_bindings(pre, inlined, outer_span))
    }

    #[allow(clippy::too_many_arguments)]
    fn can_inline_with_triggers(
        &self,
        func_id: usize,
        func: &CheckedFunction,
        known: &Known,
        args: &[TypedExpr],
        immediately_applied: bool,
        in_scrutinee: bool,
        state: &mut FnState,
    ) -> bool {
        if state.budget_exhausted
            || state.depth_limit_reached()
            || (state.caught && ce_inline::raises(&func.body))
        {
            return false;
        }
        // Trigger (1): callee is a `$lambda`.
        let trigger_lambda = func.module == "$lambda";
        // Trigger (2): at least one function/union-fn/record-fn parameter receives a known value.
        let bound_fn = func.parameters[..known.bound.len()]
            .iter()
            .zip(&known.bound)
            .any(|(p, b)| is_fn_or_ref_fn(&p.ty) && matches!(b, KnownArg::Known(_)));
        let arg_fn = func.parameters[known.bound.len()..]
            .iter()
            .zip(args)
            .any(|(p, a)| {
                if p.mutable {
                    return false;
                }
                if is_fn_or_ref_fn(&p.ty) {
                    return self.extract_call_arg_known(a, state).is_some()
                        || matches!(a.kind, TypedExprKind::Local(id) if state.env_choice.contains_key(&id))
                        || self.extract_choice_source(a, state).is_some()
                        || matches!(&a.kind, TypedExprKind::Block { result, .. } if self.extract_known(result, state).is_some());
                }
                if is_union_or_ref(&p.ty) && self.extract_ctor_known(a, state).is_some() {
                    return true;
                }
                is_record_or_tuple_or_ref(&p.ty) && self.arg_has_known_fields(a, state)
            });
        // Trigger (3): returns a function and result is immediately applied.
        let trigger_over = immediately_applied && is_fn_or_ref_fn(&func.signature.result);

        let large_trigger = trigger_lambda || bound_fn || arg_fn || trigger_over;
        if large_trigger && self.can_inline_function(func_id, INLINE_BODY_NODES) {
            return state.can_add_nodes(self.func_nodes(func_id));
        }

        // PS19 (FP-K14): small constructor helper returning a `Record`/`Tuple` with a known
        // closure/function field (e.g., `State.Return`, `State.Zero`, `get`, `put`).
        let trigger_fn_record = is_record_or_tuple_or_ref(&func.signature.result)
            && expr_constructs_fn_aggregate(&func.body);

        // PS10 (FP-G07): tiny std record constructors (e.g. slice/range/skip/take/chain/zip
        // adapters) and record-consuming state-machine loop terminals without callbacks.
        let trigger_std_record_ctor = !self.options.coverage
            && self.options.effort != Effort::Size
            && func.origin.module == ModuleOrigin::Std
            && matches!(func.signature.result, Type::Record(..))
            && expr_constructs_plain_record(&func.body)
            && self.can_inline_function(func_id, 24);
        if trigger_std_record_ctor {
            return state.can_add_nodes(self.func_nodes(func_id));
        }

        // PS20 (FP-G01): std Seq producers (`Array.to_seq`, `List.to_seq`, `Seq.take`,
        // `Seq.of_iter`) construct a `Seq` via `Seq.__state` / `Seq.__state_mut`; inlining them
        // exposes non-escaping pipelines to `devirtualize_seq_pipelines`.
        let trigger_seq_producer = !self.options.coverage
            && self.options.effort != Effort::Size
            && func.origin.module == ModuleOrigin::Std
            && matches!(func.signature.result, Type::Record(..))
            && expr_constructs_seq_state(&func.body, self.module)
            && self.can_inline_function(func_id, 64);
        if trigger_seq_producer {
            return state.can_add_nodes(self.func_nodes(func_id));
        }

        let has_known_record_arg =
            func.parameters[known.bound.len()..]
                .iter()
                .zip(args)
                .any(|(p, a)| {
                    is_record_or_mut_ref(&p.ty)
                        && is_known_record_expr(a, &state.env_records, self.module)
                });
        let trigger_record_state_loop = !self.options.coverage
            && self.options.effort != Effort::Size
            && has_known_record_arg
            && ((expr_has_scrutinee_call_while(&func.body)
                && self.can_inline_function(func_id, SCRUTINEE_BODY_NODES))
                || (func.origin.module == ModuleOrigin::Std
                    && expr_forwards_record_call(&func.body)
                    && self.can_inline_function(func_id, 32)));
        if trigger_record_state_loop {
            return state.can_add_nodes(self.func_nodes(func_id));
        }

        // Phase 2 triggers (4) & (5): match scrutinees (`trigger_4`) allow larger adapter step
        // bodies outside `-Os`/`-Oz` so multi-stage state machines collapse completely.
        let trigger_4 = in_scrutinee;
        let scrutinee_cap = if self.options.effort != Effort::Size {
            SCRUTINEE_BODY_NODES
        } else {
            SMALL_BODY_NODES
        };
        if trigger_4 && self.can_inline_function(func_id, scrutinee_cap) {
            return state.can_add_nodes(self.func_nodes(func_id));
        }
        let trigger_5 = if let TypedExprKind::Match(ref m) = unwrap_empty_block(&func.body).kind
            && is_union_tag_match_shape(m)
            && let TypedExprKind::Local(param_id) = m.value.kind
        {
            func.parameters[known.bound.len()..]
                .iter()
                .zip(args)
                .any(|(p, a)| {
                    p.id == param_id
                        && matches!(p.ty, Type::Union(..))
                        && self.is_trigger5_arg(a, state)
                })
        } else {
            false
        };
        if (trigger_fn_record || trigger_5) && self.can_inline_function(func_id, SMALL_BODY_NODES) {
            return state.can_add_nodes(self.func_nodes(func_id));
        }
        false
    }

    fn is_trigger5_arg(&self, expr: &TypedExpr, state: &FnState) -> bool {
        let inner = unwrap_empty_block(expr);
        match &inner.kind {
            TypedExprKind::Construct { .. } => true,
            TypedExprKind::Local(id) => {
                state.env_ctors.contains_key(id) || state.env_ctor_tails.contains(id)
            }
            TypedExprKind::Block { result, .. } => self.is_trigger5_arg(result, state),
            TypedExprKind::If { .. } | TypedExprKind::Match(_) => {
                self.all_tails_are_construct_or_trigger4(inner)
            }
            _ => self.is_trigger4_call(inner),
        }
    }

    fn is_trigger4_call(&self, expr: &TypedExpr) -> bool {
        match &unwrap_empty_block(expr).kind {
            TypedExprKind::Call(callee, _) => {
                if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind {
                    self.can_inline_function(id, SMALL_BODY_NODES)
                } else {
                    false
                }
            }
            TypedExprKind::Binary(BinaryOp::Pipe, _, rhs) => {
                let mut h = rhs.as_ref();
                while let TypedExprKind::Call(inner_c, _) = &h.kind {
                    h = inner_c;
                }
                if let TypedExprKind::Function(FunctionRef::User(id)) = h.kind {
                    self.can_inline_function(id, SMALL_BODY_NODES)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn all_tails_are_construct_or_trigger4(&self, expr: &TypedExpr) -> bool {
        let mut trigger4_count = 0usize;
        let ok = self.check_tails(expr, &mut trigger4_count);
        ok && trigger4_count <= 1
    }

    fn try_forward_closure_call_arg(
        &self,
        local_id: usize,
        mat: &TypedExpr,
        body: &mut TypedExpr,
        state: &FnState,
    ) -> bool {
        let TypedExprKind::Closure(_, caps) = &mat.kind else {
            return false;
        };
        let types = self.module.types();
        let caps_safe = caps.iter().all(|cap| match &cap.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit => true,
            TypedExprKind::Local(id) => !cap.ty.needs_drop(&types) && !state.mutated.contains(id),
            _ => false,
        });
        if !caps_safe || count_local_uses(body, local_id) != 1 {
            return false;
        }
        replace_single_call_arg(body, local_id, mat)
    }

    fn check_tails(&self, expr: &TypedExpr, trigger4_count: &mut usize) -> bool {
        match &expr.kind {
            TypedExprKind::Construct { .. } => true,
            TypedExprKind::Block { result, .. } => self.check_tails(result, trigger4_count),
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_tails(then_branch, trigger4_count)
                    && self.check_tails(else_branch, trigger4_count)
            }
            TypedExprKind::Match(m) => {
                !m.arms.is_empty()
                    && m.arms
                        .iter()
                        .all(|a| self.check_tails(&a.body, trigger4_count))
            }
            _ if self.is_trigger4_call(expr) => {
                *trigger4_count += 1;
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn inline_call(
        &mut self,
        func_id: usize,
        func: &CheckedFunction,
        known: Known,
        args: Vec<TypedExpr>,
        eval_order: &[usize],
        is_pipe: bool,
        result_ty: Type,
        call_span: Span,
        state: &mut FnState,
    ) -> Option<TypedExpr> {
        if self.options.keeps(func) || func.precompiled.is_some() {
            return None;
        }
        let bound_len = known.bound.len();
        let copy = self
            .inlined
            .copy(func_id, traps::inherits_position(func), call_span);
        let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
        let mut pre_slots: Vec<Option<(Local, TypedExpr)>> = Vec::new();
        let mut kind1_entries: Vec<(usize, Local, Known, Option<TypedExpr>)> = Vec::new();
        let mut choice_entries: Vec<(usize, Local, KnownChoice)> = Vec::new();
        let mut field_choice_entries: Vec<(usize, Local, usize, KnownChoice)> = Vec::new();
        let mut ctor_known_entries: Vec<(usize, (usize, Known))> = Vec::new();
        let mut field_arg_entries: Vec<(usize, TypedExpr)> = Vec::new();
        let mut subst_entries: Vec<(usize, TypedExpr)> = Vec::new();
        let mut substituted_debug_params: Vec<crate::inlined::InlinedParam> = Vec::new();
        let mut pre_slot_param_index: BTreeMap<usize, usize> = BTreeMap::new();
        let debug_params = self.options.debug;
        let record_subst_param = |out: &mut Vec<crate::inlined::InlinedParam>,
                                  param: &Local,
                                  param_idx: usize,
                                  expr: &TypedExpr| {
            if debug_params
                && param.provenance == Provenance::User
                && param.name != "_"
                && let Some(value) = crate::inlined::param_value_from_expr(expr)
            {
                out.push(crate::inlined::InlinedParam {
                    arg: param_idx + 1,
                    name: param.name.clone(),
                    span: param.span,
                    ty: param.ty.clone(),
                    value,
                });
            }
        };
        let mut drop_binding_count: usize = 0;
        let mut kind5_drop_count: usize = 0;
        let mut saw_kind6 = false;
        let mut drop_order_unsafe = false;
        let mut added_mutated: Vec<usize> = Vec::new();
        let mut added_record_locals: Vec<usize> = Vec::new();

        // Bind already-bound arguments from `known.bound`.
        for (param_idx, (param, b_arg)) in func.parameters[..bound_len]
            .iter()
            .zip(known.bound)
            .enumerate()
        {
            let fresh = self.fresh_local_id();
            remap.insert(param.id, fresh);
            match b_arg {
                KnownArg::Known(k) if !param.mutable && is_fn_or_ref_fn(&param.ty) => {
                    let local = Local {
                        id: fresh,
                        ty: param.ty.clone(),
                        name: param.name.clone(),
                        mutable: false,
                        span: self.inlined.placed(copy, param.span),
                        provenance: Provenance::Generated,
                    };
                    kind1_entries.push((pre_slots.len(), local, k, None));
                    pre_slots.push(None);
                }
                KnownArg::Atom(atom)
                    if !param.mutable
                        && (matches!(atom, Atom::Local(..))
                            || !param_is_directly_borrowed(&func.body, param.id)) =>
                {
                    let expr = atom.to_expr();
                    record_subst_param(&mut substituted_debug_params, param, param_idx, &expr);
                    subst_entries.push((fresh, expr));
                }
                KnownArg::ReadOnlyLocal(id, ty, span) if !param.mutable => {
                    let expr = TypedExpr {
                        kind: TypedExprKind::Local(id),
                        ty,
                        span,
                    };
                    record_subst_param(&mut substituted_debug_params, param, param_idx, &expr);
                    subst_entries.push((fresh, expr));
                }
                KnownArg::ReadOnlyLocal(id, ty, span) | KnownArg::ScopedLocal(id, ty, span) => {
                    let local = Local {
                        id: fresh,
                        ty: param.ty.clone(),
                        name: param.name.clone(),
                        mutable: param.mutable,
                        span: self.inlined.placed(copy, param.span),
                        provenance: Provenance::Generated,
                    };
                    if param.mutable {
                        added_mutated.push(fresh);
                    }
                    if param.ty.needs_drop(&self.module.types()) {
                        drop_binding_count += 1;
                        saw_kind6 = true;
                    }
                    if self.options.debug
                        && param.provenance == Provenance::User
                        && param.name != "_"
                    {
                        pre_slot_param_index.insert(fresh, param_idx + 1);
                    }
                    pre_slots.push(Some((
                        local,
                        TypedExpr {
                            kind: TypedExprKind::Local(id),
                            ty,
                            span,
                        },
                    )));
                }
                KnownArg::Atom(atom) => {
                    let local = Local {
                        id: fresh,
                        ty: param.ty.clone(),
                        name: param.name.clone(),
                        mutable: param.mutable,
                        span: self.inlined.placed(copy, param.span),
                        provenance: Provenance::Generated,
                    };
                    if param.mutable {
                        added_mutated.push(fresh);
                    }
                    if self.options.debug
                        && param.provenance == Provenance::User
                        && param.name != "_"
                    {
                        pre_slot_param_index.insert(fresh, param_idx + 1);
                    }
                    pre_slots.push(Some((local, atom.to_expr())));
                }
                KnownArg::Known(k) => {
                    let mat = self.materialize(&k);
                    let local = Local {
                        id: fresh,
                        ty: param.ty.clone(),
                        name: param.name.clone(),
                        mutable: param.mutable,
                        span: self.inlined.placed(copy, param.span),
                        provenance: Provenance::Generated,
                    };
                    if param.mutable {
                        added_mutated.push(fresh);
                    }
                    if param.ty.needs_drop(&self.module.types()) {
                        drop_binding_count += 1;
                        saw_kind6 = true;
                    }
                    if self.options.debug
                        && param.provenance == Provenance::User
                        && param.name != "_"
                    {
                        pre_slot_param_index.insert(fresh, param_idx + 1);
                    }
                    pre_slots.push(Some((local, mat)));
                }
            }
        }

        // Bind call arguments in exact evaluation order (Rules D 1-6).
        let mut arg_opts: Vec<Option<TypedExpr>> = args.into_iter().map(Some).collect();
        for &arg_idx in eval_order {
            let param_idx = bound_len + arg_idx;
            let param = &func.parameters[param_idx];
            let arg = arg_opts[arg_idx].take()?;
            if drop_binding_count > 0 && expr_may_jump(&arg, state.caught) {
                return None;
            }
            let temp_check = match &arg.kind {
                TypedExprKind::BorrowOperand(inner) => inner.as_ref(),
                _ => &arg,
            };
            if self.owns_statement_temporary(temp_check) {
                return None;
            }
            let fresh = self.fresh_local_id();
            remap.insert(param.id, fresh);

            // Kind 1: known function value into immutable function / shared-ref-to-function param.
            if !param.mutable
                && is_fn_or_ref_fn(&param.ty)
                && let Some((hoisted, mut k)) = self.extract_call_arg_known(&arg, state)
                && hoisted
                    .iter()
                    .all(|(l, _)| !l.ty.needs_drop(&self.module.types()))
            {
                // Avoid inlining when a non-borrowed capturing closure would be bound in
                // `pre_slots` solely to forward it to multiple non-callee uses (losing
                // `stack_closure` promotion on backends where `staying` is empty, e.g. Windows).
                if !k.borrowed
                    && !k.bound.is_empty()
                    && count_local_uses(&func.body, param.id) >= 2
                    && !has_callee_use(&func.body, param.id)
                {
                    return None;
                }
                let orig_arg = if matches!(arg.kind, TypedExprKind::Block { .. }) {
                    let mut skipped = BTreeSet::new();
                    let mut cur = &arg;
                    while let TypedExprKind::Block { bindings, result } = &cur.kind {
                        for (l, _) in bindings {
                            skipped.insert(l.id);
                        }
                        cur = result;
                    }
                    for (hl, _) in &hoisted {
                        skipped.remove(&hl.id);
                    }
                    (!skipped.iter().any(|&id| expr_mentions_local(cur, id))).then(|| cur.clone())
                } else {
                    Some(arg.clone())
                };
                for (hl, hi) in hoisted {
                    if hl.mutable {
                        added_mutated.push(hl.id);
                    }
                    pre_slots.push(Some((hl, hi)));
                }
                // Stage any `ScopedLocal` captures into `pre_slots` so their drop timing matches
                // the original call boundary exactly.
                for b_arg in &mut k.bound {
                    if let KnownArg::ScopedLocal(cap_id, cap_ty, cap_span) = b_arg {
                        let staged_id = self.fresh_local_id();
                        let staged_local = Local {
                            id: staged_id,
                            ty: cap_ty.clone(),
                            name: format!("$cap_{staged_id}"),
                            mutable: false,
                            span: *cap_span,
                            provenance: Provenance::Generated,
                        };
                        if cap_ty.needs_drop(&self.module.types()) {
                            drop_binding_count += 1;
                            saw_kind6 = true;
                        }
                        pre_slots.push(Some((
                            staged_local,
                            TypedExpr {
                                kind: TypedExprKind::Local(*cap_id),
                                ty: cap_ty.clone(),
                                span: *cap_span,
                            },
                        )));
                        *b_arg = KnownArg::ReadOnlyLocal(staged_id, cap_ty.clone(), *cap_span);
                    }
                }
                let local = Local {
                    id: fresh,
                    ty: param.ty.clone(),
                    name: param.name.clone(),
                    mutable: false,
                    span: self.inlined.placed(copy, param.span),
                    provenance: Provenance::Generated,
                };
                kind1_entries.push((pre_slots.len(), local, k, orig_arg));
                pre_slots.push(None);
                continue;
            }

            // Kind 1b (PS06 FP-C05): `KnownChoice` function value into immutable function param.
            if !param.mutable
                && matches!(param.ty, Type::Function(..))
                && let Some((choice_hoist, choice)) = self.extract_choice_callee(&arg, state)
            {
                for (hl, hi) in choice_hoist {
                    pre_slots.push(Some((hl, hi)));
                }
                let local = Local {
                    id: fresh,
                    ty: param.ty.clone(),
                    name: param.name.clone(),
                    mutable: false,
                    span: self.inlined.placed(copy, param.span),
                    provenance: Provenance::Generated,
                };
                choice_entries.push((pre_slots.len(), local, choice));
                pre_slots.push(None);
                continue;
            }

            // Kind 2: atom into immutable param.
            if !param.mutable
                && let Some(atom) = self.is_atom(&arg, state)
                && (matches!(atom, Atom::Local(..))
                    || !param_is_directly_borrowed(&func.body, param.id))
            {
                let expr = atom.to_expr();
                record_subst_param(&mut substituted_debug_params, param, param_idx, &expr);
                subst_entries.push((fresh, expr));
                continue;
            }

            // Kind 3: `Borrow(field-only place, _)` (or `BorrowOperand(field-only place)`) into
            // immutable param, provided the param is not itself directly re-borrowed.
            if !param.mutable
                && let Some(borrow_expr) = match &arg.kind {
                    TypedExprKind::Borrow(place, is_mut) if is_field_only_place(place) => {
                        Some(TypedExpr {
                            kind: TypedExprKind::Borrow(place.clone(), *is_mut),
                            ty: arg.ty.clone(),
                            span: arg.span,
                        })
                    }
                    TypedExprKind::BorrowOperand(inner)
                        if is_field_only_place(inner)
                            && matches!(&arg.ty, Type::Reference(r, false) if **r == inner.ty)
                            && param.ty == arg.ty =>
                    {
                        Some(TypedExpr {
                            kind: TypedExprKind::Borrow(inner.clone(), false),
                            ty: arg.ty.clone(),
                            span: arg.span,
                        })
                    }
                    _ => None,
                }
                && !param_is_directly_borrowed(&func.body, param.id)
            {
                record_subst_param(
                    &mut substituted_debug_params,
                    param,
                    param_idx,
                    &borrow_expr,
                );
                subst_entries.push((fresh, borrow_expr));
                continue;
            }

            // Kind 5: `BorrowOperand(e)` (temporary) -> `let t = e` + substitute `Borrow(Local(t), false)`.
            if !param.mutable
                && matches!(
                    &arg.kind,
                    TypedExprKind::BorrowOperand(inner)
                        if matches!(&arg.ty, Type::Reference(r, false) if **r == inner.ty)
                )
                && param.ty == arg.ty
                && !param_is_directly_borrowed(&func.body, param.id)
            {
                let TypedExprKind::BorrowOperand(inner) = arg.kind else {
                    unreachable!()
                };
                if saw_kind6 && inner.ty.needs_drop(&self.module.types()) {
                    drop_order_unsafe = true;
                }
                if inner.ty.needs_drop(&self.module.types()) {
                    kind5_drop_count += 1;
                    drop_binding_count += 1;
                }
                let t_id = self.fresh_local_id();
                let t_ty = inner.ty.clone();
                let t_local = Local {
                    id: t_id,
                    ty: t_ty.clone(),
                    name: format!("$tmp_{t_id}"),
                    mutable: false,
                    span: inner.span,
                    provenance: Provenance::Generated,
                };
                pre_slots.push(Some((t_local, *inner)));
                let borrow_expr = TypedExpr {
                    kind: TypedExprKind::Borrow(
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(t_id),
                            ty: t_ty,
                            span: arg.span,
                        }),
                        false,
                    ),
                    ty: arg.ty,
                    span: arg.span,
                };
                record_subst_param(
                    &mut substituted_debug_params,
                    param,
                    param_idx,
                    &borrow_expr,
                );
                subst_entries.push((fresh, borrow_expr));
                continue;
            }

            // Kind 4 (`Borrow` with complex place or mutable param) and Kind 6 (by-value binding).
            // Never place `BorrowOperand` inside a `Block` binding (only valid in call-arg slots).
            if matches!(arg.kind, TypedExprKind::BorrowOperand(_)) {
                return None;
            }
            let mut arg = arg;
            let record_arg = is_record_or_mut_ref(&param.ty)
                && is_known_record_expr(&arg, &state.env_records, self.module);
            if !param.mutable && is_record_or_tuple_or_ref(&param.ty) {
                let types = self.types();
                while let TypedExprKind::Block {
                    ref bindings,
                    ref result,
                } = arg.kind
                    && bindings.iter().all(|(l, init)| {
                        !l.ty.needs_drop(&types) && !self.owns_statement_temporary(init)
                    })
                    && !self.owns_statement_temporary(result)
                {
                    let TypedExprKind::Block { bindings, result } = arg.kind else {
                        unreachable!()
                    };
                    for (hl, hi) in bindings {
                        if hl.mutable {
                            added_mutated.push(hl.id);
                        }
                        pre_slots.push(Some((hl, hi)));
                    }
                    arg = *result;
                }
            }
            // Kind 4b (PS19 FP-K14): single-field record whose function field is a `KnownChoice`.
            if !param.mutable
                && !state.disable_field_tracking
                && matches!(param.ty, Type::Record(..))
                && !param.ty.has_user_drop(&self.module.types())
                && let TypedExprKind::Record(fields) = &unwrap_empty_block(&arg).kind
                && fields.len() == 1
                && let (field_idx, field_expr) = &fields[0]
                && matches!(field_expr.ty, Type::Function(..))
                && let Some((tag_expr, arms)) = self.extract_choice_source(field_expr, state)
            {
                let tag_id = self.fresh_local_id();
                let tag_local = Local {
                    id: tag_id,
                    ty: Type::I64,
                    name: format!("$fn_tag_{tag_id}"),
                    mutable: false,
                    span: arg.span,
                    provenance: Provenance::Generated,
                };
                pre_slots.push(Some((tag_local, tag_expr)));
                let choice = KnownChoice {
                    tag_local: tag_id,
                    arms,
                    ty: field_expr.ty.clone(),
                    span: arg.span,
                };
                let local = Local {
                    id: fresh,
                    ty: param.ty.clone(),
                    name: param.name.clone(),
                    mutable: false,
                    span: self.inlined.placed(copy, param.span),
                    provenance: Provenance::Generated,
                };
                field_choice_entries.push((pre_slots.len(), local, *field_idx, choice));
                pre_slots.push(None);
                continue;
            }
            if !param.mutable {
                if let Some(ctor_known) = self.extract_ctor_known(&arg, state) {
                    ctor_known_entries.push((fresh, ctor_known));
                }
                if !state.disable_field_tracking && is_record_or_tuple_or_ref(&param.ty) {
                    field_arg_entries.push((fresh, arg.clone()));
                }
            }
            let is_kind4 = matches!(arg.kind, TypedExprKind::Borrow(..));
            if !is_kind4 && param.ty.needs_drop(&self.module.types()) {
                drop_binding_count += 1;
                saw_kind6 = true;
            }
            if param.mutable {
                added_mutated.push(fresh);
            }
            let local = Local {
                id: fresh,
                ty: param.ty.clone(),
                name: param.name.clone(),
                mutable: param.mutable,
                span: self.inlined.placed(copy, param.span),
                provenance: Provenance::Generated,
            };
            if record_arg {
                added_record_locals.push(fresh);
            }
            if self.options.debug && param.provenance == Provenance::User && param.name != "_" {
                pre_slot_param_index.insert(fresh, param_idx + 1);
            }
            pre_slots.push(Some((local, arg)));
        }

        // Preserve drop order: reject >= 2 needs_drop kind-5 temporaries, or >= 2 needs_drop
        // bindings (kind 5/6) for pipes or kind-6-before-kind-5.
        if kind5_drop_count >= 2 || (drop_binding_count >= 2 && (is_pipe || drop_order_unsafe)) {
            return None;
        }

        let body_nodes = self.func_nodes(func_id);
        state.charge_nodes(body_nodes);
        state.changed = true;

        let mut body = func.body.clone();
        for id in &added_mutated {
            state.mutated.insert(*id);
        }
        ce_inline::remap_expr(
            &mut body,
            &mut remap,
            &mut self.next_local,
            &mut state.mutated,
        );
        self.inlined.place(copy, &mut body);
        add_mutated_roots(&body, &mut state.mutated);

        // Save/restore outer env entries that collide (fresh IDs never collide, but restore cleanly).
        let mut saved_known = Vec::new();
        let mut saved_pending = Vec::new();
        for (_, local, known, _) in &kind1_entries {
            saved_known.push((local.id, state.env_known.insert(local.id, known.clone())));
            saved_pending.push((
                local.id,
                state.pending_mat.insert(local.id, (known.clone(), false)),
            ));
        }
        let mut saved_choice = Vec::new();
        for (_, local, choice) in &choice_entries {
            saved_choice.push((local.id, state.env_choice.insert(local.id, choice.clone())));
        }
        let mut saved_field_choices: Vec<(FieldPath, Option<KnownChoice>)> = Vec::new();
        for (_, local, field_idx, choice) in &field_choice_entries {
            let key = (local.id, vec![*field_idx]);
            let prev = state.env_field_choices.insert(key.clone(), choice.clone());
            saved_field_choices.push((key, prev));
        }
        let mut saved_ctor_known = Vec::new();
        for (id, entry) in ctor_known_entries {
            saved_ctor_known.push((id, state.env_ctor_known.insert(id, entry)));
        }
        let mut saved_fields: Vec<SavedFieldEntry> = Vec::new();
        let mut saved_pure_agg: Vec<(usize, bool)> = Vec::new();
        let mut saved_records: Vec<(usize, bool)> = Vec::new();
        for &id in &added_record_locals {
            let existed = !state.env_records.insert(id);
            saved_records.push((id, existed));
        }
        for (id, init) in &field_arg_entries {
            let src_local = match &unwrap_empty_block(init).kind {
                TypedExprKind::Local(src_id) => Some(*src_id),
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::ReferenceOperand(inner) => match inner.kind {
                    TypedExprKind::Local(src_id) => Some(src_id),
                    _ => None,
                },
                _ => None,
            };
            if let Some(src_id) = src_local {
                let copied: Vec<(Vec<usize>, Known)> = state
                    .env_fields
                    .iter()
                    .filter(|&((k_id, _), _)| *k_id == src_id)
                    .map(|((_, path), k)| (path.clone(), k.clone()))
                    .collect();
                for (path, k) in copied {
                    let prev = state.env_fields.insert((*id, path.clone()), k);
                    saved_fields.push(((*id, path), prev));
                }
                if state.env_pure_agg.contains(&src_id) {
                    let existed = !state.env_pure_agg.insert(*id);
                    saved_pure_agg.push((*id, existed));
                }
            } else {
                self.record_field_knowns(*id, init, state, &mut saved_fields);
                if self.is_pure_binding_init(init, state) {
                    let existed = !state.env_pure_agg.insert(*id);
                    saved_pure_agg.push((*id, existed));
                }
            }
        }
        let subst_debug_map: BTreeMap<usize, Option<crate::inlined::ParamValue>> =
            if self.options.debug && self.inlined.has_params() {
                subst_entries
                    .iter()
                    .map(|(id, expr)| (*id, crate::inlined::param_value_from_expr(expr)))
                    .collect()
            } else {
                BTreeMap::new()
            };
        let mut saved_subst = Vec::new();
        for (id, expr) in subst_entries {
            saved_subst.push((id, state.env_subst.insert(id, expr)));
        }

        let prev_changed = state.changed;
        state.depth += 1;
        let mut rewritten_body = self.rewrite(body, state);
        state.depth -= 1;

        for &(id, _) in &saved_subst {
            debug_assert!(
                !expr_mentions_local(&rewritten_body, id),
                "inline_call({}) left unsubstituted param local {id}",
                func.name
            );
        }

        for (id, prev) in saved_subst.into_iter().rev() {
            match prev {
                Some(e) => {
                    state.env_subst.insert(id, e);
                }
                None => {
                    state.env_subst.remove(&id);
                }
            }
        }
        let mut body_locals = BTreeSet::new();
        if !kind1_entries.is_empty()
            || !choice_entries.is_empty()
            || !field_choice_entries.is_empty()
        {
            collect_locals(&rewritten_body, &mut body_locals);
        }
        for (slot_idx, local, field_idx, choice) in field_choice_entries.into_iter().rev() {
            if body_locals.contains(&local.id) {
                let rebuilt_fn = self.rebuild_choice_from_tag(
                    choice.tag_local,
                    &choice.arms,
                    &choice.ty,
                    local.span,
                );
                let rebuilt = TypedExpr {
                    kind: TypedExprKind::Record(vec![(field_idx, rebuilt_fn)]),
                    ty: local.ty.clone(),
                    span: local.span,
                };
                pre_slots[slot_idx] = Some((local, rebuilt));
            }
        }
        for (slot_idx, local, choice) in choice_entries.into_iter().rev() {
            if body_locals.contains(&local.id) {
                let rebuilt = self.rebuild_choice_from_tag(
                    choice.tag_local,
                    &choice.arms,
                    &local.ty,
                    local.span,
                );
                pre_slots[slot_idx] = Some((local, rebuilt));
            }
        }
        let mut abort_inline = false;
        // Process from highest `slot_idx` to lowest so inserting a staged temporary for a
        // borrowed callback never shifts the saved index of an unprocessed entry.
        for (slot_idx, local, known, orig_arg) in kind1_entries.into_iter().rev() {
            let used = state.pending_mat.get(&local.id).is_some_and(|(_, u)| *u)
                || body_locals.contains(&local.id);
            if used {
                if known.borrowed {
                    let reuse_place = orig_arg.filter(|orig| match &orig.kind {
                        TypedExprKind::Local(_) => true,
                        TypedExprKind::Borrow(place, false) => place.is_place(),
                        _ => false,
                    });
                    if let Some(orig) = reuse_place {
                        pre_slots[slot_idx] = Some((local, orig));
                        continue;
                    }
                    // Stage inner value so the borrowed ref outlives the entire inlined block.
                    let inner_expr = self.materialize(&Known {
                        borrowed: false,
                        ty: match &known.ty {
                            Type::Reference(inner, false) => (**inner).clone(),
                            other => other.clone(),
                        },
                        ..known.clone()
                    });
                    let tmp_id = self.fresh_local_id();
                    let tmp_ty = inner_expr.ty.clone();
                    let tmp_local = Local {
                        id: tmp_id,
                        ty: tmp_ty.clone(),
                        name: format!("$fn_{tmp_id}"),
                        mutable: false,
                        span: known.span,
                        provenance: Provenance::Generated,
                    };
                    let borrow_expr = TypedExpr {
                        kind: TypedExprKind::Borrow(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(tmp_id),
                                ty: tmp_ty,
                                span: known.span,
                            }),
                            false,
                        ),
                        ty: known.ty.clone(),
                        span: known.span,
                    };
                    pre_slots[slot_idx] = Some((local, borrow_expr));
                    pre_slots.insert(slot_idx, Some((tmp_local, inner_expr)));
                } else {
                    let mat = self.materialize(&known);
                    // Keep single-use immutable closures directly in call-arg slots so backends
                    // that disable `staying` (Windows MSVC) still emit `stack_closure` (alloca).
                    if !self.try_forward_closure_call_arg(
                        local.id,
                        &mat,
                        &mut rewritten_body,
                        state,
                    ) {
                        // Do not turn an un-eliminated closure with `needs_drop` `ReadOnlyLocal`
                        // captures into a `let`-bound closure (which breaks call-arg borrow/stack
                        // capture and adds an extra clone/allocation when the wrapper only forwards
                        // the callback to a builtin such as `Array.sort_with`).
                        let types = self.types();
                        if known
                            .bound
                            .iter()
                            .any(|arg| arg.has_needs_drop_read_only_local(&types))
                        {
                            abort_inline = true;
                        }
                        pre_slots[slot_idx] = Some((local, mat));
                    }
                }
            }
        }
        for (id, existed) in saved_records.into_iter().rev() {
            if !existed {
                state.env_records.remove(&id);
            }
        }
        for (id, existed) in saved_pure_agg.into_iter().rev() {
            if !existed {
                state.env_pure_agg.remove(&id);
            }
        }
        for (key, prev) in saved_fields.into_iter().rev() {
            match prev {
                Some(k) => {
                    state.env_fields.insert(key, k);
                }
                None => {
                    state.env_fields.remove(&key);
                }
            }
        }
        for (id, prev) in saved_ctor_known.into_iter().rev() {
            match prev {
                Some(entry) => {
                    state.env_ctor_known.insert(id, entry);
                }
                None => {
                    state.env_ctor_known.remove(&id);
                }
            }
        }
        for (key, prev) in saved_field_choices.into_iter().rev() {
            match prev {
                Some(c) => {
                    state.env_field_choices.insert(key, c);
                }
                None => {
                    state.env_field_choices.remove(&key);
                }
            }
        }
        for (id, prev) in saved_choice.into_iter().rev() {
            match prev {
                Some(c) => {
                    state.env_choice.insert(id, c);
                }
                None => {
                    state.env_choice.remove(&id);
                }
            }
        }
        for (id, prev) in saved_pending.into_iter().rev() {
            match prev {
                Some(p) => {
                    state.pending_mat.insert(id, p);
                }
                None => {
                    state.pending_mat.remove(&id);
                }
            }
        }
        for (id, prev) in saved_known.into_iter().rev() {
            match prev {
                Some(k) => {
                    state.env_known.insert(id, k);
                }
                None => {
                    state.env_known.remove(&id);
                }
            }
        }
        if abort_inline {
            state.changed = prev_changed;
            return None;
        }

        let bindings: Vec<(Local, TypedExpr)> = pre_slots.into_iter().flatten().collect();
        // Rule F cleanup on the newly formed block bindings.
        let mut live = BTreeSet::new();
        collect_locals(&rewritten_body, &mut live);
        let mut kept_rev = Vec::with_capacity(bindings.len());
        for (local, init) in bindings.into_iter().rev() {
            if !local.mutable
                && !live.contains(&local.id)
                && self.is_pure_binding_init(&init, state)
            {
                if self.options.debug
                    && let Some(&arg) = pre_slot_param_index.get(&local.id)
                    && let Some(value) = crate::inlined::param_value_from_expr(&init)
                {
                    substituted_debug_params.push(crate::inlined::InlinedParam {
                        arg,
                        name: local.name,
                        span: self.inlined.written(local.span),
                        ty: local.ty,
                        value,
                    });
                }
                continue;
            }
            collect_locals(&init, &mut live);
            kept_rev.push((local, init));
        }
        if self.options.debug {
            let chain = self.inlined.copy_chain(copy, call_span);
            self.inlined.record_params(chain, substituted_debug_params);
            self.inlined
                .remap_nested_params(copy, call_span, &func.body, &remap, |fresh_id| {
                    subst_debug_map.get(&fresh_id).cloned()
                });
        }
        kept_rev.reverse();
        let rewritten_body = self.fold_rule_f_block_match(&mut kept_rev, rewritten_body, state);
        if kept_rev.is_empty() {
            let mut res = self.as_value(rewritten_body, state);
            res.ty = result_ty;
            return Some(res);
        }
        if kept_rev.len() == 1
            && !kept_rev[0].0.mutable
            && matches!(rewritten_body.kind, TypedExprKind::Local(id) if id == kept_rev[0].0.id)
        {
            let mut res = self.as_value(kept_rev.pop().unwrap().1, state);
            res.ty = result_ty;
            return Some(res);
        }
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings: kept_rev,
                result: Box::new(rewritten_body),
            },
            ty: result_ty,
            span: call_span,
        })
    }
}

fn all_hoistable_check(all_non_drop: bool, allow_hoist: bool) -> bool {
    all_non_drop && allow_hoist
}

fn is_fn_or_ref_fn(ty: &Type) -> bool {
    match ty {
        Type::Function(..) => true,
        Type::Reference(inner, false) => matches!(inner.as_ref(), Type::Function(..)),
        _ => false,
    }
}

fn is_union_or_ref(ty: &Type) -> bool {
    match ty {
        Type::Union(..) => true,
        Type::Reference(inner, false) => matches!(inner.as_ref(), Type::Union(..)),
        _ => false,
    }
}

fn is_record_or_tuple_or_ref(ty: &Type) -> bool {
    match ty {
        Type::Record(..) | Type::Tuple(..) => true,
        Type::Reference(inner, false) => {
            matches!(inner.as_ref(), Type::Record(..) | Type::Tuple(..))
        }
        _ => false,
    }
}

/// Returns true if stripping an owned record/tuple capture down to only `embedded_paths` could
/// change the drop timing of any non-embedded sibling field (for example, an `Arc<T>` or user-`Drop`
/// sibling whose destructor would run on producer return instead of when the returned closure drops).
fn sibling_fields_drop_runs_code(
    ty: &Type,
    embedded_paths: &[&[usize]],
    types: &TypeContext<'_>,
) -> bool {
    fn walk(
        ty: &Type,
        prefix: &mut Vec<usize>,
        embedded_paths: &[&[usize]],
        types: &TypeContext<'_>,
    ) -> bool {
        if embedded_paths.contains(&prefix.as_slice()) {
            return false;
        }
        let has_descendant = embedded_paths
            .iter()
            .any(|p| p.len() > prefix.len() && p.starts_with(prefix));
        if !has_descendant {
            return ty.drop_runs_code(types);
        }
        if ty.has_user_drop(types) {
            return true;
        }
        match ty {
            Type::Record(id, args) => {
                for (idx, field_ty) in types.record_fields(*id, args).into_iter().enumerate() {
                    prefix.push(idx);
                    let runs = walk(&field_ty, prefix, embedded_paths, types);
                    prefix.pop();
                    if runs {
                        return true;
                    }
                }
                false
            }
            Type::Tuple(items) => {
                for (idx, item_ty) in items.iter().enumerate() {
                    prefix.push(idx);
                    let runs = walk(item_ty, prefix, embedded_paths, types);
                    prefix.pop();
                    if runs {
                        return true;
                    }
                }
                false
            }
            _ => ty.drop_runs_code(types),
        }
    }

    if matches!(ty, Type::Reference(_, false)) {
        return false;
    }
    let mut prefix = Vec::new();
    walk(ty, &mut prefix, embedded_paths, types)
}

fn expr_constructs_fn_aggregate(expr: &TypedExpr) -> bool {
    let inner = unwrap_empty_block(expr);
    match &inner.kind {
        TypedExprKind::Record(fields) => fields.iter().any(|(_, e)| {
            (is_fn_or_ref_fn(&e.ty)
                && matches!(
                    unwrap_empty_block(e).kind,
                    TypedExprKind::Closure(..) | TypedExprKind::Function(FunctionRef::User(_))
                ))
                || expr_constructs_fn_aggregate(e)
        }),
        TypedExprKind::Tuple(items) => items.iter().any(|e| {
            (is_fn_or_ref_fn(&e.ty)
                && matches!(
                    unwrap_empty_block(e).kind,
                    TypedExprKind::Closure(..) | TypedExprKind::Function(FunctionRef::User(_))
                ))
                || expr_constructs_fn_aggregate(e)
        }),
        _ => false,
    }
}

/// Whether `target` appears in `expr` only in non-consuming read positions (indexing, length,
/// shared borrow, comparison operand, or callee head of a call).
fn local_only_read(expr: &TypedExpr, target: usize) -> bool {
    fn is_place_of(mut expr: &TypedExpr, target: usize) -> bool {
        loop {
            match &expr.kind {
                TypedExprKind::Local(id) => return *id == target,
                TypedExprKind::Field(inner, _)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner) => expr = inner,
                _ => return false,
            }
        }
    }
    use TypedExprKind::*;
    match &expr.kind {
        Local(id) => *id != target,
        Borrow(inner, false) | BorrowOperand(inner) | ReferenceOperand(inner) => {
            is_place_of(inner, target) || local_only_read(inner, target)
        }
        Length(base) | StringLength(base) | UnionTag(base) => {
            is_place_of(base, target) || local_only_read(base, target)
        }
        Index(base, idx) => {
            (is_place_of(base, target) || local_only_read(base, target))
                && local_only_read(idx, target)
        }
        Call(callee, args) => {
            (is_place_of(callee, target) || local_only_read(callee, target))
                && args.iter().all(|a| local_only_read(a, target))
        }
        Binary(
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual,
            lhs,
            rhs,
        ) => {
            (is_place_of(lhs, target) || local_only_read(lhs, target))
                && (is_place_of(rhs, target) || local_only_read(rhs, target))
        }
        Binary(BinaryOp::Pipe, lhs, rhs) => {
            (is_place_of(rhs, target) || local_only_read(rhs, target))
                && local_only_read(lhs, target)
        }
        _ => expr
            .children()
            .into_iter()
            .all(|c| local_only_read(c, target)),
    }
}

fn fn_type_after(func: &CheckedFunction, bound: usize) -> Type {
    let remaining = &func.signature.parameters[bound..];
    if remaining.is_empty() {
        func.signature.result.clone()
    } else {
        Type::Function(
            std::sync::Arc::new(FunctionParameters {
                types: remaining.to_vec(),
                conventions: Box::default(),
                purity: crate::syntax::FnPurity::Normal,
            }),
            std::sync::Arc::new(func.signature.result.clone()),
        )
    }
}

fn wrap_bindings(bindings: Vec<(Local, TypedExpr)>, body: TypedExpr, span: Span) -> TypedExpr {
    if bindings.is_empty() {
        body
    } else {
        let ty = body.ty.clone();
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings,
                result: Box::new(body),
            },
            ty,
            span,
        }
    }
}

fn unwrap_empty_block(mut expr: &TypedExpr) -> &TypedExpr {
    while let TypedExprKind::Block { bindings, result } = &expr.kind {
        if !bindings.is_empty() {
            break;
        }
        expr = result;
    }
    expr
}

fn is_field_only_place(mut expr: &TypedExpr) -> bool {
    loop {
        match &expr.kind {
            TypedExprKind::Local(_) => return true,
            TypedExprKind::Field(inner, _) => expr = inner,
            _ => return false,
        }
    }
}

fn field_place_path(mut expr: &TypedExpr) -> Option<(usize, Vec<usize>)> {
    let mut rev = Vec::new();
    loop {
        match &expr.kind {
            TypedExprKind::Local(id) => {
                rev.reverse();
                return Some((*id, rev));
            }
            TypedExprKind::Field(inner, field) => {
                rev.push(*field);
                expr = inner;
            }
            TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Borrow(inner, false)
                if !rev.is_empty() =>
            {
                expr = inner;
            }
            _ => return None,
        }
    }
}

fn place_root_is_local(mut expr: &TypedExpr, param_id: usize) -> bool {
    loop {
        match &expr.kind {
            TypedExprKind::Local(id) => return *id == param_id,
            TypedExprKind::Field(inner, _)
            | TypedExprKind::Index(inner, _)
            | TypedExprKind::ListTail(inner, _)
            | TypedExprKind::UnionPayload { value: inner, .. } => expr = inner,
            _ => return false,
        }
    }
}

fn param_is_directly_borrowed(expr: &TypedExpr, param_id: usize) -> bool {
    match &expr.kind {
        TypedExprKind::Borrow(place, _) | TypedExprKind::BorrowOperand(place) => {
            if place_root_is_local(place, param_id) {
                return true;
            }
            param_is_directly_borrowed(place, param_id)
        }
        TypedExprKind::Closure(_, caps) => caps
            .iter()
            .any(|c| matches!(c.kind, TypedExprKind::Local(id) if id == param_id)),
        _ => expr
            .children()
            .into_iter()
            .any(|c| param_is_directly_borrowed(c, param_id)),
    }
}

/// Std functions recognised directly by codegen (mirrors `Performance` entries in
/// `tests/std_name_ledger.rs`, excluding `cpu_kernel`, which is checked separately).
fn is_emitter_recognised(function: &CheckedFunction) -> bool {
    let base = function
        .name
        .split(".$mono.")
        .next()
        .unwrap_or(&function.name);
    match function.module.as_str() {
        "Array" => {
            matches!(
                base,
                "len" | "create" | "init" | "replicate" | "zero_create"
            ) || super::array_sort_specialization(function).is_some()
        }
        "String" => {
            matches!(base, "len" | "split")
                || super::strings::compact_replacement(function).is_some()
        }
        "Utf8String" => base == "len",
        "Domain" => base == "run",
        "Result" => matches!(
            base,
            "get"
                | "Bind"
                | "Bind2"
                | "BindReturn"
                | "Combine"
                | "Delay"
                | "Return"
                | "ReturnFrom"
                | "Run"
                | "Zero"
        ),
        "Maybe" => matches!(
            base,
            "Bind"
                | "Bind2"
                | "BindReturn"
                | "Combine"
                | "Delay"
                | "Return"
                | "ReturnFrom"
                | "Run"
                | "Zero"
        ),
        "IO" => true,
        _ => false,
    }
}

fn body_blocks_inline(expr: &TypedExpr) -> bool {
    matches!(
        expr.kind,
        TypedExprKind::Return(_)
            | TypedExprKind::Try(_)
            | TypedExprKind::Reraise
            | TypedExprKind::RaisedException
            | TypedExprKind::RoutineGo(_)
            | TypedExprKind::SelectWait(_)
    ) || expr.children().into_iter().any(body_blocks_inline)
}

fn count_local_uses(expr: &TypedExpr, target: usize) -> usize {
    if let TypedExprKind::Local(id) = expr.kind {
        return usize::from(id == target);
    }
    let mut total = 0usize;
    for child in expr.children() {
        total += count_local_uses(child, target);
    }
    total
}

fn has_callee_use(expr: &TypedExpr, target: usize) -> bool {
    match &expr.kind {
        TypedExprKind::Call(callee, args) => {
            if matches!(callee.kind, TypedExprKind::Local(id) if id == target) {
                return true;
            }
            has_callee_use(callee, target) || args.iter().any(|a| has_callee_use(a, target))
        }
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
            if matches!(rhs.kind, TypedExprKind::Local(id) if id == target) {
                return true;
            }
            has_callee_use(lhs, target) || has_callee_use(rhs, target)
        }
        _ => expr
            .children()
            .into_iter()
            .any(|c| has_callee_use(c, target)),
    }
}

fn replace_single_call_arg(expr: &mut TypedExpr, target: usize, replacement: &TypedExpr) -> bool {
    match &mut expr.kind {
        TypedExprKind::Call(_, args) => {
            for arg in args.iter_mut() {
                if matches!(arg.kind, TypedExprKind::Local(id) if id == target) {
                    *arg = replacement.clone();
                    return true;
                }
            }
            false
        }
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings.iter_mut() {
                if replace_single_call_arg(init, target, replacement) {
                    return true;
                }
            }
            replace_single_call_arg(result, target, replacement)
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            replace_single_call_arg(then_branch, target, replacement)
                || replace_single_call_arg(else_branch, target, replacement)
        }
        TypedExprKind::Match(matched) => matched
            .arms
            .iter_mut()
            .any(|arm| replace_single_call_arg(&mut arm.body, target, replacement)),
        _ => false,
    }
}

fn count_nodes(expr: &TypedExpr) -> usize {
    1 + expr.children().into_iter().map(count_nodes).sum::<usize>()
}

fn collect_locals(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    if let TypedExprKind::Local(id) = expr.kind {
        out.insert(id);
    }
    for child in expr.children() {
        collect_locals(child, out);
    }
}

/// Applies mandatory inline-parameter substitutions even after hitting depth/node budgets.
fn apply_subst_only(mut expr: TypedExpr, env_subst: &BTreeMap<usize, TypedExpr>) -> TypedExpr {
    if let TypedExprKind::Local(id) = expr.kind
        && let Some(rep) = env_subst.get(&id)
    {
        return TypedExpr {
            span: expr.span,
            ..rep.clone()
        };
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        let taken = std::mem::replace(
            child,
            TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: child.span,
            },
        );
        *child = apply_subst_only(taken, env_subst);
        Ok(())
    });
    expr
}

fn expr_mentions_local(expr: &TypedExpr, target: usize) -> bool {
    matches!(expr.kind, TypedExprKind::Local(id) if id == target)
        || expr
            .children()
            .into_iter()
            .any(|c| expr_mentions_local(c, target))
}

fn is_effect_free_pattern_expr(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Rational(_)
        | TypedExprKind::String(_)
        | TypedExprKind::ByteString(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::Local(_)
        | TypedExprKind::Static(_)
        | TypedExprKind::Function(_)
        | TypedExprKind::GenericFunction(..)
        | TypedExprKind::Method(_)
        | TypedExprKind::GenericInteger(..)
        | TypedExprKind::GenericFloat(_)
        | TypedExprKind::ConstParam(_) => true,
        TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Cast(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Length(inner)
        | TypedExprKind::StringLength(inner)
        | TypedExprKind::UnionTag(inner)
        | TypedExprKind::UnionPayload { value: inner, .. }
        | TypedExprKind::Unary(_, inner)
        | TypedExprKind::SaturatingIndex(inner) => is_effect_free_pattern_expr(inner),
        TypedExprKind::Index(base, idx) => {
            is_effect_free_pattern_expr(base) && is_effect_free_pattern_expr(idx)
        }
        TypedExprKind::Binary(op, lhs, rhs) if *op != BinaryOp::Pipe => {
            is_effect_free_pattern_expr(lhs) && is_effect_free_pattern_expr(rhs)
        }
        TypedExprKind::Slice { value, start, end } => {
            is_effect_free_pattern_expr(value)
                && start.as_deref().is_none_or(is_effect_free_pattern_expr)
                && end.as_deref().is_none_or(is_effect_free_pattern_expr)
        }
        _ => false,
    }
}

fn match_arms_mention_local(arms: &[TypedMatchArm], target: usize) -> bool {
    arms.iter().any(|arm| {
        arm.alternatives.iter().any(|alt| {
            alt.steps
                .iter()
                .any(|step| expr_mentions_local(step.expression(), target))
                || alt
                    .bindings
                    .iter()
                    .any(|(_, proj)| expr_mentions_local(proj, target))
        }) || arm
            .guard
            .as_ref()
            .is_some_and(|g| expr_mentions_local(g, target))
            || expr_mentions_local(&arm.body, target)
    })
}

fn is_call_or_pipe_tail(expr: &TypedExpr) -> bool {
    match &unwrap_empty_block(expr).kind {
        TypedExprKind::Call(..) | TypedExprKind::Binary(BinaryOp::Pipe, ..) => true,
        TypedExprKind::Block { result, .. } => is_call_or_pipe_tail(result),
        _ => false,
    }
}

fn union_tag_test_case(step: &PatternStep, match_local: usize) -> Option<usize> {
    let PatternStep::Test(test) = step else {
        return None;
    };
    let TypedExprKind::Binary(BinaryOp::Equal, lhs, rhs) = &test.kind else {
        return None;
    };
    let TypedExprKind::UnionTag(inner) = &lhs.kind else {
        return None;
    };
    let inner_base = match &inner.kind {
        TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base) => base.as_ref(),
        _ => inner.as_ref(),
    };
    if !matches!(inner_base.kind, TypedExprKind::Local(id) if id == match_local) {
        return None;
    }
    let TypedExprKind::Int(k) = rhs.kind else {
        return None;
    };
    usize::try_from(k).ok()
}

fn is_simple_union_arm(match_local: usize, arm: &TypedMatchArm) -> bool {
    arm.guard.is_none()
        && arm.alternatives.len() == 1
        && arm.alternatives[0]
            .steps
            .iter()
            .all(|s| union_tag_test_case(s, match_local).is_some())
}

fn is_union_tag_match_shape(matched: &TypedMatch) -> bool {
    matches!(matched.value.ty, Type::Union(..))
        && matched
            .arms
            .iter()
            .any(|arm| is_simple_union_arm(matched.local.id, arm))
}

fn select_simple_union_arm(
    match_local: usize,
    arms: &[TypedMatchArm],
    case_id: usize,
) -> Option<usize> {
    for (idx, arm) in arms.iter().enumerate() {
        if !is_simple_union_arm(match_local, arm) {
            return None;
        }
        let steps = &arm.alternatives[0].steps;
        let mut all_match = true;
        for step in steps {
            let k = union_tag_test_case(step, match_local)?;
            if k != case_id {
                all_match = false;
                break;
            }
        }
        if all_match {
            return Some(idx);
        }
    }
    None
}

/// Whether evaluating `expr` leaves a shared-borrow temporary in the enclosing evaluation unit.
pub(super) fn lends_temporary(
    module: &CheckedModule,
    expr: &TypedExpr,
    types: &TypeContext<'_>,
) -> bool {
    match &expr.kind {
        TypedExprKind::Borrow(value, false)
            if !matches!(value.kind, TypedExprKind::Static(_))
                && value.ty.needs_drop(types)
                && (module.is_explicit_rvalue_borrow(expr, value) || !value.is_place()) =>
        {
            true
        }
        TypedExprKind::Block { .. }
        | TypedExprKind::Closure(..)
        | TypedExprKind::If { .. }
        | TypedExprKind::Match(_)
        | TypedExprKind::Try(_) => false,
        TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, _, _) => false,
        TypedExprKind::ForEach(fe) => lends_temporary(module, &fe.source, types),
        _ => expr
            .children()
            .into_iter()
            .any(|child| lends_temporary(module, child, types)),
    }
}

fn inspect_rule_h_tails(
    module: &CheckedModule,
    expr: &TypedExpr,
    types: &TypeContext<'_>,
    ctor_tails: &mut Vec<usize>,
    other_tails: &mut usize,
) -> bool {
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            if bindings.iter().any(|(l, _)| l.ty.needs_drop(types)) {
                return false;
            }
            inspect_rule_h_tails(module, result, types, ctor_tails, other_tails)
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            inspect_rule_h_tails(module, then_branch, types, ctor_tails, other_tails)
                && inspect_rule_h_tails(module, else_branch, types, ctor_tails, other_tails)
        }
        TypedExprKind::Match(m) => {
            if lends_temporary(module, &m.value, types)
                || m.local.ty.needs_drop(types)
                || m.arms.is_empty()
                || m.arms.iter().any(|arm| arm.body.ty != expr.ty)
            {
                return false;
            }
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    if alt
                        .steps
                        .iter()
                        .any(|s| matches!(s, PatternStep::Bind(l, _) if l.ty.needs_drop(types)))
                    {
                        return false;
                    }
                    if alt.bindings.iter().any(|(l, _)| l.ty.needs_drop(types)) {
                        return false;
                    }
                }
                if !inspect_rule_h_tails(module, &arm.body, types, ctor_tails, other_tails) {
                    return false;
                }
            }
            true
        }
        _ if lends_temporary(module, expr, types) => false,
        TypedExprKind::Construct { case_id, .. } => {
            ctor_tails.push(*case_id);
            true
        }
        _ => {
            *other_tails += 1;
            true
        }
    }
}

fn add_mutated_roots(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    fn root_local(mut e: &TypedExpr) -> Option<usize> {
        loop {
            match &e.kind {
                TypedExprKind::Local(id) => return Some(*id),
                TypedExprKind::Field(inner, _)
                | TypedExprKind::Index(inner, _)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::UnionPayload { value: inner, .. } => e = inner,
                _ => return None,
            }
        }
    }
    match &expr.kind {
        TypedExprKind::Assign(place, _) | TypedExprKind::Borrow(place, true) => {
            if let Some(id) = root_local(place) {
                out.insert(id);
            }
        }
        TypedExprKind::Block { bindings, .. } => {
            for (l, _) in bindings {
                if l.mutable {
                    out.insert(l.id);
                }
            }
        }
        _ => {}
    }
    for child in expr.children() {
        add_mutated_roots(child, out);
    }
}

fn paths_overlap(a: &[usize], b: &[usize]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn has_field_violation(expr: &TypedExpr, used: &BTreeSet<(usize, Vec<usize>)>) -> bool {
    fn place_violation(place: &TypedExpr, used: &BTreeSet<(usize, Vec<usize>)>) -> bool {
        if let Some((id, path)) = field_place_path(place) {
            return used
                .iter()
                .any(|(ux, uq)| *ux == id && paths_overlap(&path, uq));
        }
        // Complex place (`Index`, `Dereference`, `UnionPayload`, ...): conservatively check root.
        let mut e = place;
        loop {
            match &e.kind {
                TypedExprKind::Local(id) => {
                    return used.iter().any(|(ux, _)| *ux == *id);
                }
                TypedExprKind::Field(inner, _)
                | TypedExprKind::Index(inner, _)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::UnionPayload { value: inner, .. }
                | TypedExprKind::ListTail(inner, _) => e = inner,
                _ => return false,
            }
        }
    }

    fn check_place_subexprs(place: &TypedExpr, used: &BTreeSet<(usize, Vec<usize>)>) -> bool {
        match &place.kind {
            TypedExprKind::Index(inner, idx) => {
                has_field_violation(idx, used) || check_place_subexprs(inner, used)
            }
            TypedExprKind::Field(inner, _)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::UnionPayload { value: inner, .. }
            | TypedExprKind::ListTail(inner, _) => check_place_subexprs(inner, used),
            _ => false,
        }
    }

    match &expr.kind {
        TypedExprKind::Assign(place, val) => {
            if place_violation(place, used) || check_place_subexprs(place, used) {
                return true;
            }
            has_field_violation(val, used)
        }
        TypedExprKind::Borrow(place, true) => {
            place_violation(place, used) || check_place_subexprs(place, used)
        }
        TypedExprKind::Field(..) => {
            if field_place_path(expr).is_some() {
                return false;
            }
            expr.children()
                .into_iter()
                .any(|c| has_field_violation(c, used))
        }
        TypedExprKind::Local(id) => used.iter().any(|(ux, _)| *ux == *id),
        _ => expr
            .children()
            .into_iter()
            .any(|c| has_field_violation(c, used)),
    }
}

// ---- PS10: Record state-machine loop simplification (FP-G07..FP-G12) ----

fn is_record_or_mut_ref(ty: &Type) -> bool {
    match ty {
        Type::Record(..) => true,
        Type::Reference(inner, _) => matches!(inner.as_ref(), Type::Record(..)),
        _ => false,
    }
}

fn is_known_record_expr(
    expr: &TypedExpr,
    env_records: &BTreeSet<usize>,
    module: &CheckedModule,
) -> bool {
    let mut cur = unwrap_empty_block(expr);
    loop {
        if seq_state_call_kind(cur, module).is_some() {
            return true;
        }
        match &cur.kind {
            TypedExprKind::Record(_) => return true,
            TypedExprKind::Local(id) => return env_records.contains(id),
            TypedExprKind::Borrow(inner, _)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner) => cur = unwrap_empty_block(inner),
            TypedExprKind::Block { result, .. } => cur = unwrap_empty_block(result),
            _ => return false,
        }
    }
}

fn expr_constructs_seq_state(expr: &TypedExpr, module: &CheckedModule) -> bool {
    let mut tail = unwrap_empty_block(expr);
    while let TypedExprKind::Block { result, .. } = &tail.kind {
        tail = unwrap_empty_block(result);
    }
    seq_state_call_kind(tail, module).is_some()
}

fn expr_constructs_plain_record(expr: &TypedExpr) -> bool {
    fn has_disallowed_subexpr(e: &TypedExpr) -> bool {
        match &e.kind {
            TypedExprKind::While { .. }
            | TypedExprKind::ForEach(_)
            | TypedExprKind::ForRange(_)
            | TypedExprKind::Match(_)
            | TypedExprKind::Binary(BinaryOp::Pipe, ..)
            | TypedExprKind::NewArray(..)
            | TypedExprKind::NewList(..)
            | TypedExprKind::NewLiteral(..) => true,
            TypedExprKind::Array(els) | TypedExprKind::List(els) if !els.is_empty() => true,
            TypedExprKind::Call(callee, _)
                if !matches!(
                    callee.kind,
                    TypedExprKind::Function(FunctionRef::Builtin(_))
                ) =>
            {
                true
            }
            _ => e.children().into_iter().any(has_disallowed_subexpr),
        }
    }
    if has_disallowed_subexpr(expr) {
        return false;
    }
    let mut tail = unwrap_empty_block(expr);
    while let TypedExprKind::Block { result, .. } = &tail.kind {
        tail = unwrap_empty_block(result);
    }
    matches!(tail.kind, TypedExprKind::Record(_))
}

fn expr_has_scrutinee_call_while(expr: &TypedExpr) -> bool {
    fn match_has_call_scrutinee(e: &TypedExpr) -> bool {
        match &e.kind {
            TypedExprKind::Match(m)
                if is_union_tag_match_shape(m) && is_call_or_pipe_tail(&m.value) =>
            {
                true
            }
            TypedExprKind::While { .. }
            | TypedExprKind::ForEach(_)
            | TypedExprKind::ForRange(_) => false,
            _ => e.children().into_iter().any(match_has_call_scrutinee),
        }
    }
    match &expr.kind {
        TypedExprKind::While { body, .. } => match_has_call_scrutinee(body),
        _ => expr
            .children()
            .into_iter()
            .any(expr_has_scrutinee_call_while),
    }
}

fn expr_forwards_record_call(expr: &TypedExpr) -> bool {
    fn has_loop(e: &TypedExpr) -> bool {
        match &e.kind {
            TypedExprKind::While { .. }
            | TypedExprKind::ForEach(_)
            | TypedExprKind::ForRange(_) => true,
            _ => e.children().into_iter().any(has_loop),
        }
    }
    if has_loop(expr) {
        return false;
    }
    fn tail_is_call(e: &TypedExpr) -> bool {
        match &unwrap_empty_block(e).kind {
            TypedExprKind::Call(..) | TypedExprKind::Binary(BinaryOp::Pipe, ..) => true,
            TypedExprKind::Block { result, .. } => tail_is_call(result),
            TypedExprKind::If {
                then_branch,
                else_branch,
                ..
            } => tail_is_call(then_branch) || tail_is_call(else_branch),
            _ => false,
        }
    }
    tail_is_call(expr)
}

fn expr_contains_loop_break(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Break => true,
        TypedExprKind::While { .. }
        | TypedExprKind::ForEach(_)
        | TypedExprKind::ForRange(_)
        | TypedExprKind::Closure(..) => false,
        _ => expr.children().into_iter().any(expr_contains_loop_break),
    }
}

/// Exact field-only place path rooted at a local variable, peeling deref/borrow wrappers.
fn place_key(mut expr: &TypedExpr) -> Option<(usize, Vec<usize>)> {
    let mut rev = Vec::new();
    loop {
        match &expr.kind {
            TypedExprKind::Local(id) => {
                rev.reverse();
                return Some((*id, rev));
            }
            TypedExprKind::Field(inner, idx) => {
                rev.push(*idx);
                expr = inner;
            }
            TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Borrow(inner, _)
            | TypedExprKind::BorrowOperand(inner) => expr = inner,
            _ => return None,
        }
    }
}

fn places_overlap(a: &(usize, Vec<usize>), b: &(usize, Vec<usize>)) -> bool {
    a.0 == b.0 && (a.1.starts_with(&b.1) || b.1.starts_with(&a.1))
}

fn expr_touches_place(expr: &TypedExpr, target: &(usize, Vec<usize>)) -> bool {
    if let Some(p) = place_key(expr) {
        return places_overlap(&p, target);
    }
    match &expr.kind {
        TypedExprKind::Local(id) => *id == target.0,
        TypedExprKind::Closure(_, caps) => caps.iter().any(|c| expr_touches_place(c, target)),
        _ => expr
            .children()
            .into_iter()
            .any(|c| expr_touches_place(c, target)),
    }
}

fn expr_mutates_place(expr: &TypedExpr, target: &(usize, Vec<usize>)) -> bool {
    match &expr.kind {
        TypedExprKind::Assign(place, value) => {
            let writes_place = place_key(place)
                .map(|p| places_overlap(&p, target))
                .unwrap_or_else(|| expr_touches_place(place, target));
            writes_place || expr_mutates_place(value, target)
        }
        TypedExprKind::Borrow(place, true) => place_key(place)
            .map(|p| places_overlap(&p, target))
            .unwrap_or_else(|| expr_touches_place(place, target)),
        _ => expr
            .children()
            .into_iter()
            .any(|c| expr_mutates_place(c, target)),
    }
}

fn record_init_facts(
    root: usize,
    init: &TypedExpr,
    bools: &mut BTreeMap<(usize, Vec<usize>), bool>,
    ctors: &mut BTreeMap<(usize, Vec<usize>), (usize, usize)>,
) {
    fn walk(
        root: usize,
        expr: &TypedExpr,
        path: &mut Vec<usize>,
        bools: &mut BTreeMap<(usize, Vec<usize>), bool>,
        ctors: &mut BTreeMap<(usize, Vec<usize>), (usize, usize)>,
    ) {
        match &unwrap_empty_block(expr).kind {
            TypedExprKind::Bool(b) => {
                bools.insert((root, path.clone()), *b);
            }
            TypedExprKind::Construct {
                union_id,
                case_id,
                payload: None,
            } => {
                ctors.insert((root, path.clone()), (*union_id, *case_id));
            }
            TypedExprKind::Local(src_id) => {
                let copied_bools: Vec<(Vec<usize>, bool)> = bools
                    .iter()
                    .filter(|&((id, _), _)| *id == *src_id)
                    .map(|((_, p), &v)| (p.clone(), v))
                    .collect();
                for (sub, v) in copied_bools {
                    let mut full = path.clone();
                    full.extend(sub);
                    bools.insert((root, full), v);
                }
                let copied_ctors: Vec<(Vec<usize>, (usize, usize))> = ctors
                    .iter()
                    .filter(|&((id, _), _)| *id == *src_id)
                    .map(|((_, p), &v)| (p.clone(), v))
                    .collect();
                for (sub, v) in copied_ctors {
                    let mut full = path.clone();
                    full.extend(sub);
                    ctors.insert((root, full), v);
                }
            }
            TypedExprKind::Record(fields) => {
                for (idx, fe) in fields {
                    path.push(*idx);
                    walk(root, fe, path, bools, ctors);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut path = Vec::new();
    walk(root, init, &mut path, bools, ctors);
}

fn invalidate_facts(
    expr: &TypedExpr,
    bools: &mut BTreeMap<(usize, Vec<usize>), bool>,
    ctors: &mut BTreeMap<(usize, Vec<usize>), (usize, usize)>,
) {
    bools.retain(|k, _| !expr_mutates_place(expr, k));
    ctors.retain(|k, _| !expr_mutates_place(expr, k));
}

fn unit_local(id: usize, span: Span) -> Local {
    Local {
        id,
        ty: Type::Unit,
        name: format!("$stmt_{id}"),
        mutable: false,
        span,
        provenance: Provenance::Generated,
    }
}

fn make_unit(span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Unit,
        ty: Type::Unit,
        span,
    }
}

fn make_break(span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Break,
        ty: Type::Unit,
        span,
    }
}

fn make_bool(v: bool, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Bool(v),
        ty: Type::Bool,
        span,
    }
}

fn make_i64(v: i64, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Int(v as u64 as u128),
        ty: Type::I64,
        span,
    }
}

fn make_bin(op: BinaryOp, lhs: TypedExpr, rhs: TypedExpr, ty: Type, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
        ty,
        span,
    }
}

fn make_not(inner: TypedExpr, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Unary(UnaryOp::Not, Box::new(inner)),
        ty: Type::Bool,
        span,
    }
}

fn make_if(
    condition: TypedExpr,
    then_branch: TypedExpr,
    else_branch: TypedExpr,
    ty: Type,
    span: Span,
) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::If {
            condition: Box::new(condition),
            then_branch: Box::new(then_branch),
            else_branch: Box::new(else_branch),
        },
        ty,
        span,
    }
}

fn make_assign(place: TypedExpr, value: TypedExpr, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Assign(Box::new(place), Box::new(value)),
        ty: Type::Unit,
        span,
    }
}

/// Validates that `expr` accesses `target` ONLY as tail-position `Assign(target, Bool(true))`
/// (with no reads, no other writes, no mutable borrows of prefixes, and no writes inside nested
/// loops) and returns the count of tail transition assignments found.
fn count_tail_bool_transitions(
    expr: &TypedExpr,
    target: &(usize, Vec<usize>),
    in_tail: bool,
) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Assign(place, value)
            if in_tail
                && place_key(place).as_ref() == Some(target)
                && matches!(value.kind, TypedExprKind::Bool(true)) =>
        {
            Some(1)
        }
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings {
                if expr_touches_place(init, target) {
                    return None;
                }
            }
            // Also check trailing statement if result is `Unit`.
            if matches!(result.kind, TypedExprKind::Unit)
                && let Some((_, last_init)) = bindings.last()
                && expr_touches_place(last_init, target)
            {
                return None;
            }
            count_tail_bool_transitions(result, target, in_tail)
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if expr_touches_place(condition, target) {
                return None;
            }
            let a = count_tail_bool_transitions(then_branch, target, in_tail)?;
            let b = count_tail_bool_transitions(else_branch, target, in_tail)?;
            Some(a + b)
        }
        TypedExprKind::Match(m) => {
            if expr_touches_place(&m.value, target) {
                return None;
            }
            let mut total = 0;
            for arm in &m.arms {
                if arm
                    .guard
                    .as_ref()
                    .is_some_and(|g| expr_touches_place(g, target))
                {
                    return None;
                }
                for alt in &arm.alternatives {
                    if alt
                        .steps
                        .iter()
                        .any(|s| expr_touches_place(s.expression(), target))
                        || alt
                            .bindings
                            .iter()
                            .any(|(_, b)| expr_touches_place(b, target))
                    {
                        return None;
                    }
                }
                total += count_tail_bool_transitions(&arm.body, target, in_tail)?;
            }
            Some(total)
        }
        TypedExprKind::While { .. }
        | TypedExprKind::ForEach(_)
        | TypedExprKind::ForRange(_)
        | TypedExprKind::Closure(..) => {
            if expr_touches_place(expr, target) {
                None
            } else {
                Some(0)
            }
        }
        _ => {
            if expr_touches_place(expr, target) {
                None
            } else {
                Some(0)
            }
        }
    }
}

/// Checks whether a block binding list has a tail-position `Assign(target, Bool(true))` as its
/// last statement followed by `Unit` (the exact shape produced by `self.first_done = true; ()`).
fn count_tail_bool_transitions_with_unit(
    expr: &TypedExpr,
    target: &(usize, Vec<usize>),
) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Block { bindings, result }
            if matches!(result.kind, TypedExprKind::Unit) && !bindings.is_empty() =>
        {
            for (_, init) in &bindings[..bindings.len() - 1] {
                if expr_touches_place(init, target) {
                    return None;
                }
            }
            let (_, last_init) = bindings.last().unwrap();
            count_tail_bool_transitions_with_unit(last_init, target)
        }
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings {
                if expr_touches_place(init, target) {
                    return None;
                }
            }
            count_tail_bool_transitions_with_unit(result, target)
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if expr_touches_place(condition, target) {
                return None;
            }
            Some(
                count_tail_bool_transitions_with_unit(then_branch, target)?
                    + count_tail_bool_transitions_with_unit(else_branch, target)?,
            )
        }
        TypedExprKind::Match(m) => {
            if expr_touches_place(&m.value, target) {
                return None;
            }
            let mut total = 0;
            for arm in &m.arms {
                if arm
                    .guard
                    .as_ref()
                    .is_some_and(|g| expr_touches_place(g, target))
                {
                    return None;
                }
                for alt in &arm.alternatives {
                    if alt
                        .steps
                        .iter()
                        .any(|s| expr_touches_place(s.expression(), target))
                        || alt
                            .bindings
                            .iter()
                            .any(|(_, b)| expr_touches_place(b, target))
                    {
                        return None;
                    }
                }
                total += count_tail_bool_transitions_with_unit(&arm.body, target)?;
            }
            Some(total)
        }
        _ => count_tail_bool_transitions(expr, target, true),
    }
}

fn rewrite_tail_bool_transitions(
    expr: TypedExpr,
    target: &(usize, Vec<usize>),
    next_local: &mut usize,
) -> TypedExpr {
    let span = expr.span;
    let ty = expr.ty.clone();
    match expr.kind {
        TypedExprKind::Assign(place, value)
            if place_key(&place).as_ref() == Some(target)
                && matches!(value.kind, TypedExprKind::Bool(true)) =>
        {
            let id = *next_local;
            *next_local = next_local.saturating_add(1);
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(
                        unit_local(id, span),
                        TypedExpr {
                            kind: TypedExprKind::Assign(place, value),
                            ty: Type::Unit,
                            span,
                        },
                    )],
                    result: Box::new(make_break(span)),
                },
                ty: Type::Unit,
                span,
            }
        }
        TypedExprKind::Block {
            mut bindings,
            result,
        } => {
            if matches!(result.kind, TypedExprKind::Unit)
                && bindings
                    .last()
                    .is_some_and(|(_, last_init)| expr_touches_place(last_init, target))
            {
                let (last_local, last_init) = bindings.pop().unwrap();
                let rewritten_last = rewrite_tail_bool_transitions(last_init, target, next_local);
                if matches!(rewritten_last.kind, TypedExprKind::Block { .. })
                    || matches!(rewritten_last.kind, TypedExprKind::Break)
                {
                    return TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings,
                            result: Box::new(rewritten_last),
                        },
                        ty,
                        span,
                    };
                }
                bindings.push((last_local, rewritten_last));
                return TypedExpr {
                    kind: TypedExprKind::Block { bindings, result },
                    ty,
                    span,
                };
            }
            let new_res = rewrite_tail_bool_transitions(*result, target, next_local);
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings,
                    result: Box::new(new_res),
                },
                ty,
                span,
            }
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => TypedExpr {
            kind: TypedExprKind::If {
                condition,
                then_branch: Box::new(rewrite_tail_bool_transitions(
                    *then_branch,
                    target,
                    next_local,
                )),
                else_branch: Box::new(rewrite_tail_bool_transitions(
                    *else_branch,
                    target,
                    next_local,
                )),
            },
            ty,
            span,
        },
        TypedExprKind::Match(mut m) => {
            for arm in &mut m.arms {
                let placeholder = make_unit(arm.body.span);
                let body = std::mem::replace(&mut arm.body, placeholder);
                arm.body = rewrite_tail_bool_transitions(body, target, next_local);
            }
            TypedExpr {
                kind: TypedExprKind::Match(m),
                ty,
                span,
            }
        }
        other => TypedExpr {
            kind: other,
            ty,
            span,
        },
    }
}

/// Checks if `expr` is `place > 0` or `0 < place` for a field-only `i64` place.
fn match_pos_counter_cond(expr: &TypedExpr) -> Option<(TypedExpr, (usize, Vec<usize>))> {
    let TypedExprKind::Binary(op, lhs, rhs) = &unwrap_empty_block(expr).kind else {
        return None;
    };
    match op {
        BinaryOp::Greater if matches!(rhs.kind, TypedExprKind::Int(0)) && lhs.ty == Type::I64 => {
            Some(((**lhs).clone(), place_key(lhs)?))
        }
        BinaryOp::Less if matches!(lhs.kind, TypedExprKind::Int(0)) && rhs.ty == Type::I64 => {
            Some(((**rhs).clone(), place_key(rhs)?))
        }
        _ => None,
    }
}

/// Checks that `expr` never aliases any prefix of `target` and only writes `target` via
/// decrement (`target = target - 1`) or zeroing (`target = 0`).
fn phase1_counter_writes_safe(expr: &TypedExpr, target: &(usize, Vec<usize>)) -> bool {
    match &expr.kind {
        TypedExprKind::Assign(place, value) => {
            let Some(p) = place_key(place) else {
                return !expr_touches_place(place, target)
                    && phase1_counter_writes_safe(value, target);
            };
            if p == *target {
                let is_dec = matches!(
                    &value.kind,
                    TypedExprKind::Binary(BinaryOp::Subtract, lhs, rhs)
                        if place_key(lhs).as_ref() == Some(target)
                            && matches!(rhs.kind, TypedExprKind::Int(1))
                );
                let is_zero = matches!(value.kind, TypedExprKind::Int(0));
                is_dec || is_zero
            } else if places_overlap(&p, target) {
                false
            } else {
                phase1_counter_writes_safe(value, target)
            }
        }
        TypedExprKind::Borrow(place, true) => place_key(place)
            .map(|p| !places_overlap(&p, target))
            .unwrap_or_else(|| !expr_touches_place(place, target)),
        _ => expr
            .children()
            .into_iter()
            .all(|c| phase1_counter_writes_safe(c, target)),
    }
}

fn instrument_top_breaks(expr: TypedExpr, flag_id: usize, next_local: &mut usize) -> TypedExpr {
    let span = expr.span;
    let ty = expr.ty.clone();
    match expr.kind {
        TypedExprKind::Break => {
            let stmt_id = *next_local;
            *next_local = next_local.saturating_add(1);
            let set_flag = make_assign(
                TypedExpr {
                    kind: TypedExprKind::Local(flag_id),
                    ty: Type::Bool,
                    span,
                },
                make_bool(true, span),
                span,
            );
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(unit_local(stmt_id, span), set_flag)],
                    result: Box::new(make_break(span)),
                },
                ty: Type::Unit,
                span,
            }
        }
        TypedExprKind::While { .. }
        | TypedExprKind::ForEach(_)
        | TypedExprKind::ForRange(_)
        | TypedExprKind::Closure(..) => TypedExpr {
            kind: expr.kind,
            ty,
            span,
        },
        other => {
            let mut rebuilt = TypedExpr {
                kind: other,
                ty,
                span,
            };
            let _ = rebuilt.try_for_each_child_mut(&mut |child| {
                let placeholder = make_unit(child.span);
                let taken = std::mem::replace(child, placeholder);
                *child = instrument_top_breaks(taken, flag_id, next_local);
                Ok(())
            });
            rebuilt
        }
    }
}

/// Resolves either a direct `FunctionRef::Builtin` call or a `$builtin.*` wrapper call.
fn match_builtin_call<'e>(
    expr: &'e TypedExpr,
    module: &'e CheckedModule,
) -> Option<(Builtin, &'e [Type], &'e [TypedExpr])> {
    let TypedExprKind::Call(callee, args) = &unwrap_empty_block(expr).kind else {
        return None;
    };
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
            Some((inst.builtin, &inst.types, args.as_slice()))
        }
        TypedExprKind::Function(FunctionRef::User(id)) => {
            let func = module.functions.get(*id)?;
            let inst = call_specialization::builtin_wrapper(func)?;
            (args.len() == inst.builtin.scheme().parameters.len()).then_some((
                inst.builtin,
                &inst.types,
                args.as_slice(),
            ))
        }
        _ => None,
    }
}

/// Checks if `expr` is pure and trap-free given a list of `(base_place, idx_expr_id)` pairs
/// already proven in-bounds by an enclosing `if idx >= 0 && idx < base.length` guard.
fn is_pure_trap_free_expr(
    expr: &TypedExpr,
    module: &CheckedModule,
    types: &TypeContext<'_>,
    overflow: bool,
    guarded_in_bounds: &[(FieldPath, FieldPath)],
    idx_aliases: &BTreeMap<usize, FieldPath>,
) -> bool {
    is_pure_trap_free_expr_with_cursor(
        expr,
        module,
        types,
        overflow,
        guarded_in_bounds,
        idx_aliases,
        false,
    )
}

fn is_pure_trap_free_expr_with_cursor(
    expr: &TypedExpr,
    module: &CheckedModule,
    types: &TypeContext<'_>,
    overflow: bool,
    guarded_in_bounds: &[(FieldPath, FieldPath)],
    idx_aliases: &BTreeMap<usize, FieldPath>,
    cursor_mutated: bool,
) -> bool {
    if expr.ty.needs_drop(types) {
        return false;
    }
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::Local(_)
        | TypedExprKind::Static(_)
        | TypedExprKind::Function(FunctionRef::User(_)) => true,
        TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Length(inner)
        | TypedExprKind::StringLength(inner)
        | TypedExprKind::Cast(inner) => is_pure_trap_free_expr_with_cursor(
            inner,
            module,
            types,
            overflow,
            guarded_in_bounds,
            idx_aliases,
            cursor_mutated,
        ),
        TypedExprKind::Unary(op, inner) => {
            let op_ok = match op {
                UnaryOp::Not | UnaryOp::BitNot | UnaryOp::Plus => true,
                UnaryOp::Negate => (!overflow && inner.ty.is_integer()) || inner.ty.is_float(),
            };
            op_ok
                && is_pure_trap_free_expr_with_cursor(
                    inner,
                    module,
                    types,
                    overflow,
                    guarded_in_bounds,
                    idx_aliases,
                    cursor_mutated,
                )
        }
        TypedExprKind::Binary(op, lhs, rhs) => {
            let op_ok = match op {
                BinaryOp::BitAnd
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Equal
                | BinaryOp::NotEqual
                | BinaryOp::Less
                | BinaryOp::LessEqual
                | BinaryOp::Greater
                | BinaryOp::GreaterEqual
                | BinaryOp::And
                | BinaryOp::Or => true,
                BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply => {
                    (!overflow && lhs.ty.is_integer()) || lhs.ty.is_float()
                }
                _ => false,
            };
            op_ok
                && is_pure_trap_free_expr_with_cursor(
                    lhs,
                    module,
                    types,
                    overflow,
                    guarded_in_bounds,
                    idx_aliases,
                    cursor_mutated,
                )
                && is_pure_trap_free_expr_with_cursor(
                    rhs,
                    module,
                    types,
                    overflow,
                    guarded_in_bounds,
                    idx_aliases,
                    cursor_mutated,
                )
        }
        TypedExprKind::Index(base, idx) => {
            let Some(bp) = place_key(base) else {
                return false;
            };
            let idx_p = if let TypedExprKind::Local(id) = idx.kind
                && let Some(p) = idx_aliases.get(&id)
            {
                Some(p.clone())
            } else if cursor_mutated {
                None
            } else {
                place_key(idx)
            };
            let Some(ip) = idx_p else {
                return false;
            };
            guarded_in_bounds
                .iter()
                .any(|(gb, gi)| gb == &bp && gi == &ip)
        }
        TypedExprKind::Record(fields) => {
            !expr.ty.has_user_drop(types)
                && fields.iter().all(|(_, e)| {
                    is_pure_trap_free_expr_with_cursor(
                        e,
                        module,
                        types,
                        overflow,
                        guarded_in_bounds,
                        idx_aliases,
                        cursor_mutated,
                    )
                })
        }
        TypedExprKind::Tuple(items) => items.iter().all(|e| {
            is_pure_trap_free_expr_with_cursor(
                e,
                module,
                types,
                overflow,
                guarded_in_bounds,
                idx_aliases,
                cursor_mutated,
            )
        }),
        TypedExprKind::Construct { payload, .. } => {
            !expr.ty.has_user_drop(types)
                && !types.recursive(&expr.ty)
                && payload.as_deref().is_none_or(|p| {
                    is_pure_trap_free_expr_with_cursor(
                        p,
                        module,
                        types,
                        overflow,
                        guarded_in_bounds,
                        idx_aliases,
                        cursor_mutated,
                    )
                })
        }
        TypedExprKind::Call(..) => {
            if let Some((
                Builtin::VecLength | Builtin::VecCapacity | Builtin::VecIsEmpty,
                _,
                args,
            )) = match_builtin_call(expr, module)
            {
                args.iter().all(|a| {
                    is_pure_trap_free_expr_with_cursor(
                        a,
                        module,
                        types,
                        overflow,
                        guarded_in_bounds,
                        idx_aliases,
                        cursor_mutated,
                    )
                })
            } else {
                false
            }
        }
        TypedExprKind::Block { bindings, result } => {
            bindings.iter().all(|(l, e)| {
                !l.mutable
                    && is_pure_trap_free_expr_with_cursor(
                        e,
                        module,
                        types,
                        overflow,
                        guarded_in_bounds,
                        idx_aliases,
                        cursor_mutated,
                    )
            }) && is_pure_trap_free_expr_with_cursor(
                result,
                module,
                types,
                overflow,
                guarded_in_bounds,
                idx_aliases,
                cursor_mutated,
            )
        }
        _ => false,
    }
}

/// Checks if `expr` is a loop-invariant limit expression (array length, `Vec.len`, field place,
/// local, or integer constant) not touching `forbidden`.
fn is_loop_invariant_limit(
    expr: &TypedExpr,
    module: &CheckedModule,
    forbidden: &[FieldPath],
) -> bool {
    let inner = unwrap_empty_block(expr);
    if forbidden.iter().any(|p| expr_touches_place(inner, p)) {
        return false;
    }
    match &inner.kind {
        TypedExprKind::Int(_) | TypedExprKind::Local(_) => inner.ty == Type::I64,
        TypedExprKind::Field(..) => place_key(inner).is_some() && inner.ty == Type::I64,
        TypedExprKind::Length(base) | TypedExprKind::StringLength(base) => {
            place_key(base).is_some()
        }
        TypedExprKind::Call(..) => match_builtin_call(inner, module).is_some_and(|(b, _, args)| {
            b == Builtin::VecLength && args.len() == 1 && place_key(&args[0]).is_some()
        }),
        _ => false,
    }
}

/// Extracts `(idx_place, idx_expr, limit_expr, has_nonneg_guard, base_place_if_slice_or_vec)`
/// from an in-range condition such as `i >= 0 && i < xs.length` or `i < finish`.
struct InRangeCond {
    idx_place: FieldPath,
    limit: TypedExpr,
    has_nonneg: bool,
    base_place: Option<FieldPath>,
}

fn match_in_range_cond(
    cond: &TypedExpr,
    module: &CheckedModule,
    idx_aliases: &BTreeMap<usize, FieldPath>,
) -> Option<InRangeCond> {
    fn resolve_idx(e: &TypedExpr, idx_aliases: &BTreeMap<usize, FieldPath>) -> Option<FieldPath> {
        if let TypedExprKind::Local(id) = e.kind
            && let Some(p) = idx_aliases.get(&id)
        {
            return Some(p.clone());
        }
        place_key(e)
    }
    fn limit_base(limit: &TypedExpr, module: &CheckedModule) -> Option<FieldPath> {
        match &unwrap_empty_block(limit).kind {
            TypedExprKind::Length(base) => place_key(base),
            TypedExprKind::Call(..) => {
                match_builtin_call(limit, module).and_then(|(b, _, args)| {
                    (b == Builtin::VecLength && args.len() == 1)
                        .then(|| place_key(&args[0]))
                        .flatten()
                })
            }
            _ => None,
        }
    }
    let inner = unwrap_empty_block(cond);
    if let TypedExprKind::Binary(BinaryOp::And, lhs, rhs) = &inner.kind {
        // `i >= 0 && i < limit`
        if let TypedExprKind::Binary(BinaryOp::GreaterEqual, l1, r1) = &unwrap_empty_block(lhs).kind
            && matches!(r1.kind, TypedExprKind::Int(0))
            && let TypedExprKind::Binary(BinaryOp::Less, l2, r2) = &unwrap_empty_block(rhs).kind
            && let Some(p1) = resolve_idx(l1, idx_aliases)
            && let Some(p2) = resolve_idx(l2, idx_aliases)
            && p1 == p2
        {
            return Some(InRangeCond {
                idx_place: p1,
                limit: (**r2).clone(),
                has_nonneg: true,
                base_place: limit_base(r2, module),
            });
        }
    }
    if let TypedExprKind::Binary(BinaryOp::Less, lhs, rhs) = &inner.kind
        && let Some(p) = resolve_idx(lhs, idx_aliases)
    {
        return Some(InRangeCond {
            idx_place: p,
            limit: (**rhs).clone(),
            has_nonneg: false,
            base_place: limit_base(rhs, module),
        });
    }
    None
}

/// Checks if `cond` is an out-of-range exit condition `cur >= limit`.
fn match_ge_exit_cond(
    cond: &TypedExpr,
    idx_aliases: &BTreeMap<usize, (usize, Vec<usize>)>,
) -> Option<((usize, Vec<usize>), TypedExpr, TypedExpr)> {
    let TypedExprKind::Binary(BinaryOp::GreaterEqual, lhs, rhs) = &unwrap_empty_block(cond).kind
    else {
        return None;
    };
    let p = if let TypedExprKind::Local(id) = lhs.kind
        && let Some(p) = idx_aliases.get(&id)
    {
        p.clone()
    } else {
        place_key(lhs)?
    };
    Some((p, (**lhs).clone(), (**rhs).clone()))
}

fn match_inc_one(
    expr: &TypedExpr,
    target: &(usize, Vec<usize>),
    idx_aliases: &BTreeMap<usize, (usize, Vec<usize>)>,
) -> Option<TypedExpr> {
    let TypedExprKind::Assign(place, value) = &expr.kind else {
        return None;
    };
    if place_key(place).as_ref() != Some(target) {
        return None;
    }
    let TypedExprKind::Binary(BinaryOp::Add, lhs, rhs) = &value.kind else {
        return None;
    };
    let rhs_is_one = matches!(rhs.kind, TypedExprKind::Int(1));
    let lhs_matches = place_key(lhs).as_ref() == Some(target)
        || matches!(lhs.kind, TypedExprKind::Local(id) if idx_aliases.get(&id) == Some(target));
    (rhs_is_one && lhs_matches).then(|| (**place).clone())
}

fn match_dec_one(expr: &TypedExpr, target: &(usize, Vec<usize>)) -> Option<TypedExpr> {
    let TypedExprKind::Assign(place, value) = &expr.kind else {
        return None;
    };
    if place_key(place).as_ref() != Some(target) {
        return None;
    }
    let TypedExprKind::Binary(BinaryOp::Subtract, lhs, rhs) = &value.kind else {
        return None;
    };
    (place_key(lhs).as_ref() == Some(target) && matches!(rhs.kind, TypedExprKind::Int(1)))
        .then(|| (**place).clone())
}

fn flatten_statements<'e>(expr: &'e TypedExpr, out: &mut Vec<&'e TypedExpr>) {
    match &expr.kind {
        TypedExprKind::Unit => {}
        TypedExprKind::Block { bindings, result } => {
            for (l, init) in bindings {
                if l.ty == Type::Unit {
                    flatten_statements(init, out);
                } else {
                    out.push(init);
                }
            }
            flatten_statements(result, out);
        }
        _ => out.push(expr),
    }
}

/// Checks if `exit_arm` is purely `[rem = 0] [flag = true] break`, returning the optional
/// `flag_id` assigned `true` before `break`.
fn parse_skip_exit_arm(
    exit_arm: &TypedExpr,
    rem_place: &(usize, Vec<usize>),
) -> Option<(bool, Option<usize>)> {
    let mut stmts = Vec::new();
    flatten_statements(exit_arm, &mut stmts);
    let last = stmts.pop()?;
    if !matches!(last.kind, TypedExprKind::Break) {
        return None;
    }
    let mut zeroes_rem = false;
    let mut done_flag = None;
    for stmt in stmts {
        let TypedExprKind::Assign(place, val) = &stmt.kind else {
            return None;
        };
        if place_key(place).as_ref() == Some(rem_place) && matches!(val.kind, TypedExprKind::Int(0))
        {
            zeroes_rem = true;
        } else if let TypedExprKind::Local(id) = place.kind
            && matches!(val.kind, TypedExprKind::Bool(true))
            && done_flag.is_none()
        {
            done_flag = Some(id);
        } else {
            return None;
        }
    }
    Some((zeroes_rem, done_flag))
}

/// Checks if `step_arm` ONLY performs `idx += 1` (or `cur -= 1`), `rem -= 1`, and dead pure
/// trap-free bindings (dropping pure `Iter.map` payloads while refusing to drop any side-effecting
/// or trapping expression).
#[allow(clippy::too_many_arguments)]
fn parse_skip_step_arm(
    step_arm: &TypedExpr,
    cursor_place: &FieldPath,
    cursor_is_inc: bool,
    rem_place: &FieldPath,
    module: &CheckedModule,
    types: &TypeContext<'_>,
    overflow: bool,
    guarded_in_bounds: &[(FieldPath, FieldPath)],
    idx_aliases: &BTreeMap<usize, FieldPath>,
) -> Option<TypedExpr> {
    #[allow(clippy::too_many_arguments)]
    fn walk_step(
        expr: &TypedExpr,
        cursor_place: &FieldPath,
        cursor_is_inc: bool,
        rem_place: &FieldPath,
        module: &CheckedModule,
        types: &TypeContext<'_>,
        overflow: bool,
        guarded_in_bounds: &[(FieldPath, FieldPath)],
        idx_aliases: &BTreeMap<usize, FieldPath>,
        cursor_expr: &mut Option<TypedExpr>,
        rem_dec_seen: &mut bool,
    ) -> bool {
        match &expr.kind {
            TypedExprKind::Unit => true,
            TypedExprKind::Block { bindings, result } => {
                let mut local_aliases = idx_aliases.clone();
                for (l, init) in bindings {
                    if cursor_expr.is_none()
                        && !l.mutable
                        && !l.ty.needs_drop(types)
                        && let Some(p) = place_key(init)
                        && p == *cursor_place
                    {
                        local_aliases.insert(l.id, p);
                        continue;
                    }
                    if !walk_step(
                        init,
                        cursor_place,
                        cursor_is_inc,
                        rem_place,
                        module,
                        types,
                        overflow,
                        guarded_in_bounds,
                        &local_aliases,
                        cursor_expr,
                        rem_dec_seen,
                    ) {
                        return false;
                    }
                }
                walk_step(
                    result,
                    cursor_place,
                    cursor_is_inc,
                    rem_place,
                    module,
                    types,
                    overflow,
                    guarded_in_bounds,
                    &local_aliases,
                    cursor_expr,
                    rem_dec_seen,
                )
            }
            TypedExprKind::Assign(..) => {
                if cursor_is_inc
                    && cursor_expr.is_none()
                    && let Some(ce) = match_inc_one(expr, cursor_place, idx_aliases)
                {
                    *cursor_expr = Some(ce);
                    return true;
                }
                if !cursor_is_inc
                    && cursor_expr.is_none()
                    && let Some(ce) = match_dec_one(expr, cursor_place)
                {
                    *cursor_expr = Some(ce);
                    return true;
                }
                if !*rem_dec_seen && match_dec_one(expr, rem_place).is_some() {
                    *rem_dec_seen = true;
                    return true;
                }
                false
            }
            _ => is_pure_trap_free_expr_with_cursor(
                expr,
                module,
                types,
                overflow,
                guarded_in_bounds,
                idx_aliases,
                cursor_expr.is_some(),
            ),
        }
    }
    let mut cursor_expr = None;
    let mut rem_dec_seen = false;
    let ok = walk_step(
        step_arm,
        cursor_place,
        cursor_is_inc,
        rem_place,
        module,
        types,
        overflow,
        guarded_in_bounds,
        idx_aliases,
        &mut cursor_expr,
        &mut rem_dec_seen,
    );
    if ok && rem_dec_seen {
        cursor_expr
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PushCount {
    Zero,
    AlwaysBreak,
    ExactOne,
}

fn vec_push_target(expr: &TypedExpr, module: &CheckedModule) -> Option<usize> {
    let (builtin, _, args) = match_builtin_call(expr, module)?;
    if !matches!(
        builtin,
        Builtin::VecPushMut | Builtin::VecPushMutStd | Builtin::VecPushWithinStd
    ) || args.len() != 2
    {
        return None;
    }
    match &args[1].kind {
        TypedExprKind::Borrow(place, true) => match place.kind {
            TypedExprKind::Local(id) => Some(id),
            _ => None,
        },
        _ => None,
    }
}

fn count_loop_pushes(expr: &TypedExpr, out_id: usize, module: &CheckedModule) -> Option<PushCount> {
    if let Some(target) = vec_push_target(expr, module)
        && target == out_id
    {
        let TypedExprKind::Call(_, args) = &unwrap_empty_block(expr).kind else {
            unreachable!()
        };
        if expr_mentions_local(&args[0], out_id) {
            return None;
        }
        return Some(PushCount::ExactOne);
    }
    match &expr.kind {
        TypedExprKind::Break | TypedExprKind::Return(_) => Some(PushCount::AlwaysBreak),
        TypedExprKind::Continue => Some(PushCount::Zero),
        TypedExprKind::Block { bindings, result } => {
            let mut acc = PushCount::Zero;
            for (_, init) in bindings {
                let c = count_loop_pushes(init, out_id, module)?;
                acc = match (acc, c) {
                    (PushCount::AlwaysBreak, _) => PushCount::AlwaysBreak,
                    (PushCount::Zero, x) => x,
                    (PushCount::ExactOne, PushCount::Zero) => PushCount::ExactOne,
                    _ => return None,
                };
            }
            let c = count_loop_pushes(result, out_id, module)?;
            match (acc, c) {
                (PushCount::AlwaysBreak, _) => Some(PushCount::AlwaysBreak),
                (PushCount::Zero, x) => Some(x),
                (PushCount::ExactOne, PushCount::Zero) => Some(PushCount::ExactOne),
                _ => None,
            }
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if expr_mentions_local(condition, out_id) {
                return None;
            }
            let a = count_loop_pushes(then_branch, out_id, module)?;
            let b = count_loop_pushes(else_branch, out_id, module)?;
            match (a, b) {
                (PushCount::AlwaysBreak, PushCount::AlwaysBreak) => Some(PushCount::AlwaysBreak),
                (PushCount::ExactOne, PushCount::AlwaysBreak)
                | (PushCount::AlwaysBreak, PushCount::ExactOne)
                | (PushCount::ExactOne, PushCount::ExactOne) => Some(PushCount::ExactOne),
                (PushCount::Zero, PushCount::Zero) => Some(PushCount::Zero),
                _ => None,
            }
        }
        TypedExprKind::Match(m) => {
            if expr_mentions_local(&m.value, out_id) || m.arms.is_empty() {
                return None;
            }
            let mut combined: Option<PushCount> = None;
            for arm in &m.arms {
                if arm
                    .guard
                    .as_ref()
                    .is_some_and(|g| expr_mentions_local(g, out_id))
                {
                    return None;
                }
                let c = count_loop_pushes(&arm.body, out_id, module)?;
                combined = Some(match combined {
                    None => c,
                    Some(PushCount::AlwaysBreak) => c,
                    Some(prev) if c == PushCount::AlwaysBreak => prev,
                    Some(prev) if prev == c => prev,
                    Some(_) => return None,
                });
            }
            combined
        }
        TypedExprKind::While { .. } | TypedExprKind::ForEach(_) | TypedExprKind::ForRange(_) => {
            if expr_mentions_local(expr, out_id) {
                None
            } else {
                Some(PushCount::Zero)
            }
        }
        _ => {
            if expr_mentions_local(expr, out_id) {
                None
            } else {
                Some(PushCount::Zero)
            }
        }
    }
}

/// Counts exact assignments to `target` in `expr`, rejecting any overlapping mutation or borrow.
fn count_exact_step_writes(
    expr: &TypedExpr,
    target: &(usize, Vec<usize>),
    predicate: &impl Fn(&TypedExpr) -> bool,
) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Assign(place, value) => {
            let Some(p) = place_key(place) else {
                if expr_touches_place(place, target) {
                    return None;
                }
                return count_exact_step_writes(value, target, predicate);
            };
            if p == *target {
                if predicate(expr) { Some(1) } else { None }
            } else if places_overlap(&p, target) {
                None
            } else {
                count_exact_step_writes(value, target, predicate)
            }
        }
        TypedExprKind::Borrow(place, true) => {
            let ok = place_key(place)
                .map(|p| !places_overlap(&p, target))
                .unwrap_or_else(|| !expr_touches_place(place, target));
            ok.then_some(0)
        }
        TypedExprKind::While { .. } | TypedExprKind::ForEach(_) | TypedExprKind::ForRange(_) => {
            (!expr_mutates_place(expr, target)).then_some(0)
        }
        TypedExprKind::Continue => None,
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            let c = count_exact_step_writes(condition, target, predicate)?;
            let then_breaks = expr_always_exits_loop(then_branch);
            let else_breaks = expr_always_exits_loop(else_branch);
            match (then_breaks, else_breaks) {
                (true, true) => {
                    let _ = count_exact_step_writes(then_branch, target, predicate)?;
                    let _ = count_exact_step_writes(else_branch, target, predicate)?;
                    Some(c)
                }
                (true, false) => {
                    let _ = count_exact_step_writes(then_branch, target, predicate)?;
                    let e = count_exact_step_writes(else_branch, target, predicate)?;
                    Some(c + e)
                }
                (false, true) => {
                    let t = count_exact_step_writes(then_branch, target, predicate)?;
                    let _ = count_exact_step_writes(else_branch, target, predicate)?;
                    Some(c + t)
                }
                (false, false) => {
                    let t = count_exact_step_writes(then_branch, target, predicate)?;
                    let e = count_exact_step_writes(else_branch, target, predicate)?;
                    (t == e).then_some(c + t)
                }
            }
        }
        TypedExprKind::Match(m) => {
            let mut total = count_exact_step_writes(&m.value, target, predicate)?;
            let mut branch_count: Option<usize> = None;
            for arm in &m.arms {
                if arm
                    .guard
                    .as_ref()
                    .is_some_and(|g| expr_mutates_place(g, target))
                {
                    return None;
                }
                for alt in &arm.alternatives {
                    if alt.steps.iter().any(|s| match s {
                        PatternStep::Test(v) | PatternStep::Bind(_, v) => {
                            expr_mutates_place(v, target)
                        }
                    }) || alt
                        .bindings
                        .iter()
                        .any(|(_, p)| expr_mutates_place(p, target))
                    {
                        return None;
                    }
                }
                let arm_c = count_exact_step_writes(&arm.body, target, predicate)?;
                if expr_always_exits_loop(&arm.body) {
                    continue;
                }
                match branch_count {
                    None => branch_count = Some(arm_c),
                    Some(prev) if prev == arm_c => {}
                    Some(_) => return None,
                }
            }
            total += branch_count.unwrap_or(0);
            Some(total)
        }
        TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, lhs, rhs) => {
            let l = count_exact_step_writes(lhs, target, predicate)?;
            if count_exact_step_writes(rhs, target, predicate)? != 0 {
                return None;
            }
            Some(l)
        }
        _ => {
            let mut total = 0;
            for child in expr.children() {
                total += count_exact_step_writes(child, target, predicate)?;
            }
            Some(total)
        }
    }
}

fn expr_always_exits_loop(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Break | TypedExprKind::Return(_) => true,
        TypedExprKind::Block { bindings, result } => {
            bindings.iter().any(|(_, e)| expr_always_exits_loop(e))
                || expr_always_exits_loop(result)
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => expr_always_exits_loop(then_branch) && expr_always_exits_loop(else_branch),
        TypedExprKind::Match(m) => {
            !m.arms.is_empty() && m.arms.iter().all(|a| expr_always_exits_loop(&a.body))
        }
        _ => false,
    }
}

fn expr_contains_loop_continue(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Continue => true,
        TypedExprKind::While { .. } | TypedExprKind::ForEach(_) | TypedExprKind::ForRange(_) => {
            false
        }
        _ => expr.children().into_iter().any(expr_contains_loop_continue),
    }
}

fn collect_loop_local_decls(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            for (l, init) in bindings {
                out.insert(l.id);
                collect_loop_local_decls(init, out);
            }
            collect_loop_local_decls(result, out);
        }
        TypedExprKind::ForEach(fe) => {
            out.insert(fe.owner.id);
            out.insert(fe.local.id);
            collect_loop_local_decls(&fe.source, out);
            collect_loop_local_decls(&fe.body, out);
        }
        TypedExprKind::ForRange(fr) => {
            out.insert(fr.local.id);
            collect_loop_local_decls(&fr.start, out);
            collect_loop_local_decls(&fr.finish, out);
            collect_loop_local_decls(&fr.step, out);
            collect_loop_local_decls(&fr.body, out);
        }
        TypedExprKind::Match(m) => {
            out.insert(m.local.id);
            collect_loop_local_decls(&m.value, out);
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    for step in &alt.steps {
                        match step {
                            PatternStep::Bind(l, v) => {
                                out.insert(l.id);
                                collect_loop_local_decls(v, out);
                            }
                            PatternStep::Test(v) => collect_loop_local_decls(v, out),
                        }
                    }
                    for (b, p) in &alt.bindings {
                        out.insert(b.id);
                        collect_loop_local_decls(p, out);
                    }
                }
                if let Some(g) = &arm.guard {
                    collect_loop_local_decls(g, out);
                }
                collect_loop_local_decls(&arm.body, out);
            }
        }
        _ => {
            for child in expr.children() {
                collect_loop_local_decls(child, out);
            }
        }
    }
}

fn expr_mentions_any_local(expr: &TypedExpr, locals: &BTreeSet<usize>) -> bool {
    if let TypedExprKind::Local(id) = expr.kind
        && locals.contains(&id)
    {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| expr_mentions_any_local(c, locals))
}

/// Resolves peeled loop-local alias chains (such as `let finish = lim`) back to their outer
/// expression, rejecting any result that still references a local declared inside the loop.
fn resolve_hoisted_expr(
    expr: &TypedExpr,
    alias_exprs: &BTreeMap<usize, TypedExpr>,
    forbidden_locals: &BTreeSet<usize>,
) -> Option<TypedExpr> {
    let mut cur = unwrap_empty_block(expr);
    for _ in 0..8 {
        if let TypedExprKind::Local(id) = cur.kind
            && let Some(target) = alias_exprs.get(&id)
        {
            cur = unwrap_empty_block(target);
            continue;
        }
        break;
    }
    (!expr_mentions_any_local(cur, forbidden_locals)).then(|| cur.clone())
}

struct LoopBound {
    expr: TypedExpr,
    /// True when `expr` is unconditionally an exact upper bound (never falls back to 0 on overflow).
    exact_safe: bool,
    /// Places read by `expr` (for checking disjointness across serial loops).
    reads: Vec<(usize, Vec<usize>)>,
}

fn collect_place_reads(expr: &TypedExpr, out: &mut Vec<(usize, Vec<usize>)>) {
    if let Some(p) = place_key(expr) {
        out.push(p);
        return;
    }
    for child in expr.children() {
        collect_place_reads(child, out);
    }
}

/// Extracts exact trip-count upper bounds from a `while true` collect loop body whose non-break
/// paths each push once to `out_id`.
fn extract_collect_loop_bound(
    body: &TypedExpr,
    out_id: usize,
    module: &CheckedModule,
    span: Span,
) -> Option<LoopBound> {
    if expr_contains_loop_continue(body) {
        return None;
    }
    let mut loop_decls = BTreeSet::new();
    collect_loop_local_decls(body, &mut loop_decls);
    #[allow(clippy::too_many_arguments)]
    fn walk_spine(
        expr: &TypedExpr,
        loop_body: &TypedExpr,
        loop_decls: &BTreeSet<usize>,
        out_id: usize,
        module: &CheckedModule,
        aliases: &mut BTreeMap<usize, FieldPath>,
        alias_exprs: &mut BTreeMap<usize, TypedExpr>,
        place_exprs: &mut BTreeMap<FieldPath, TypedExpr>,
        bounds: &mut Vec<LoopBound>,
        span: Span,
    ) {
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                for (l, init) in bindings {
                    if !l.mutable
                        && let Some(p) = place_key(init)
                    {
                        aliases.insert(l.id, p.clone());
                        alias_exprs.insert(l.id, init.clone());
                        place_exprs.entry(p).or_insert_with(|| init.clone());
                    }
                    if matches!(
                        count_loop_pushes(init, out_id, module),
                        Some(PushCount::ExactOne)
                    ) {
                        walk_spine(
                            init,
                            loop_body,
                            loop_decls,
                            out_id,
                            module,
                            aliases,
                            alias_exprs,
                            place_exprs,
                            bounds,
                            span,
                        );
                    }
                }
                if matches!(
                    count_loop_pushes(result, out_id, module),
                    Some(PushCount::ExactOne)
                ) {
                    walk_spine(
                        result,
                        loop_body,
                        loop_decls,
                        out_id,
                        module,
                        aliases,
                        alias_exprs,
                        place_exprs,
                        bounds,
                        span,
                    );
                }
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let then_c = count_loop_pushes(then_branch, out_id, module);
                let else_c = count_loop_pushes(else_branch, out_id, module);
                let (cont, exit_on_then) = match (then_c, else_c) {
                    (Some(PushCount::ExactOne), Some(PushCount::AlwaysBreak)) => {
                        (then_branch.as_ref(), false)
                    }
                    (Some(PushCount::AlwaysBreak), Some(PushCount::ExactOne)) => {
                        (else_branch.as_ref(), true)
                    }
                    _ => return,
                };
                let limit_unmutated = |lim: &TypedExpr| -> bool {
                    let mut lim_reads = Vec::new();
                    collect_place_reads(lim, &mut lim_reads);
                    lim_reads.iter().all(|p| !expr_mutates_place(loop_body, p))
                };
                // Case 1: `i >= 0 && i < limit` or `i < limit` (continue on then), or `i >= limit` (exit on then).
                if !exit_on_then
                    && let Some(InRangeCond {
                        idx_place: idx_p,
                        limit,
                        has_nonneg,
                        ..
                    }) = match_in_range_cond(condition, module, aliases)
                    && let Some(limit) = resolve_hoisted_expr(&limit, alias_exprs, loop_decls)
                    && is_loop_invariant_limit(&limit, module, std::slice::from_ref(&idx_p))
                    && limit_unmutated(&limit)
                    && !expr_mutates_place(cont, &idx_p)
                        .then(|| {
                            count_exact_step_writes(cont, &idx_p, &|e| {
                                match_inc_one(e, &idx_p, aliases).is_some()
                            })
                        })
                        .flatten()
                        .is_none_or(|n| n != 1)
                {
                    let idx_e = place_exprs
                        .get(&idx_p)
                        .cloned()
                        .or_else(|| find_step_place_expr(cont, &idx_p))
                        .and_then(|e| resolve_hoisted_expr(&e, alias_exprs, loop_decls));
                    if let Some(idx_e) = idx_e {
                        let mut reads = Vec::new();
                        collect_place_reads(&idx_e, &mut reads);
                        collect_place_reads(&limit, &mut reads);
                        let bound_expr = if has_nonneg {
                            make_if(
                                make_bin(
                                    BinaryOp::And,
                                    make_bin(
                                        BinaryOp::GreaterEqual,
                                        idx_e.clone(),
                                        make_i64(0, span),
                                        Type::Bool,
                                        span,
                                    ),
                                    make_bin(
                                        BinaryOp::Less,
                                        idx_e.clone(),
                                        limit.clone(),
                                        Type::Bool,
                                        span,
                                    ),
                                    Type::Bool,
                                    span,
                                ),
                                make_bin(BinaryOp::Subtract, limit, idx_e, Type::I64, span),
                                make_i64(0, span),
                                Type::I64,
                                span,
                            )
                        } else {
                            make_safe_range_diff(idx_e, limit, span)
                        };
                        bounds.push(LoopBound {
                            expr: bound_expr,
                            exact_safe: has_nonneg,
                            reads,
                        });
                    }
                } else if exit_on_then
                    && let Some((idx_p, _, limit)) = match_ge_exit_cond(condition, aliases)
                    && let Some(limit) = resolve_hoisted_expr(&limit, alias_exprs, loop_decls)
                    && is_loop_invariant_limit(&limit, module, std::slice::from_ref(&idx_p))
                    && limit_unmutated(&limit)
                {
                    let mut cont_aliases = aliases.clone();
                    let mut scan_e = unwrap_empty_block(cont);
                    while let TypedExprKind::Block { bindings, result } = &scan_e.kind {
                        for (l, init) in bindings {
                            if !l.mutable
                                && let Some(p) = place_key(init)
                                && p == idx_p
                            {
                                cont_aliases.insert(l.id, p);
                            }
                        }
                        scan_e = unwrap_empty_block(result);
                    }
                    if count_exact_step_writes(cont, &idx_p, &|e| {
                        match_inc_one(e, &idx_p, &cont_aliases).is_some()
                    }) == Some(1)
                    {
                        let idx_e = place_exprs
                            .get(&idx_p)
                            .cloned()
                            .or_else(|| find_step_place_expr(cont, &idx_p))
                            .and_then(|e| resolve_hoisted_expr(&e, alias_exprs, loop_decls));
                        if let Some(idx_e) = idx_e {
                            let mut reads = Vec::new();
                            collect_place_reads(&idx_e, &mut reads);
                            collect_place_reads(&limit, &mut reads);
                            bounds.push(LoopBound {
                                expr: make_safe_range_diff(idx_e, limit, span),
                                exact_safe: false,
                                reads,
                            });
                        }
                    }
                }
                // Case 2: `rem <= 0` (exit on then) or `rem > 0` (continue on then) with `rem -= 1`.
                let rem_match = if exit_on_then {
                    match &unwrap_empty_block(condition).kind {
                        TypedExprKind::Binary(BinaryOp::LessEqual, lhs, rhs)
                            if matches!(rhs.kind, TypedExprKind::Int(0)) && lhs.ty == Type::I64 =>
                        {
                            place_key(lhs).map(|p| ((**lhs).clone(), p))
                        }
                        _ => None,
                    }
                } else {
                    match_pos_counter_cond(condition)
                };
                if let Some((rem_e, rem_p)) = rem_match
                    && count_exact_step_writes(cont, &rem_p, &|e| {
                        match_dec_one(e, &rem_p).is_some()
                    }) == Some(1)
                {
                    let mut reads = Vec::new();
                    collect_place_reads(&rem_e, &mut reads);
                    bounds.push(LoopBound {
                        expr: make_if(
                            make_bin(
                                BinaryOp::Greater,
                                rem_e.clone(),
                                make_i64(0, span),
                                Type::Bool,
                                span,
                            ),
                            rem_e,
                            make_i64(0, span),
                            Type::I64,
                            span,
                        ),
                        exact_safe: true,
                        reads,
                    });
                }
                // Case 3: `if done then break else { done = true; ... }` (OnceIter).
                if exit_on_then
                    && condition.ty == Type::Bool
                    && let Some(done_p) = place_key(condition)
                    && count_exact_step_writes(cont, &done_p, &|e| {
                        matches!(
                            &e.kind,
                            TypedExprKind::Assign(p, v)
                                if place_key(p).as_ref() == Some(&done_p)
                                    && matches!(v.kind, TypedExprKind::Bool(true))
                        )
                    }) == Some(1)
                {
                    let mut reads = Vec::new();
                    collect_place_reads(condition, &mut reads);
                    bounds.push(LoopBound {
                        expr: make_if(
                            condition.as_ref().clone(),
                            make_i64(0, span),
                            make_i64(1, span),
                            Type::I64,
                            span,
                        ),
                        exact_safe: true,
                        reads,
                    });
                }
                walk_spine(
                    cont,
                    loop_body,
                    loop_decls,
                    out_id,
                    module,
                    aliases,
                    alias_exprs,
                    place_exprs,
                    bounds,
                    span,
                );
            }
            _ => {}
        }
    }

    let mut aliases = BTreeMap::new();
    let mut alias_exprs = BTreeMap::new();
    let mut place_exprs = BTreeMap::new();
    let mut bounds = Vec::new();
    walk_spine(
        body,
        body,
        &loop_decls,
        out_id,
        module,
        &mut aliases,
        &mut alias_exprs,
        &mut place_exprs,
        &mut bounds,
        span,
    );
    if bounds.is_empty() {
        return None;
    }
    let mut iter = bounds.into_iter();
    let mut acc = iter.next().unwrap();
    for b in iter {
        acc.reads.extend(b.reads);
        acc.exact_safe = acc.exact_safe && b.exact_safe;
        acc.expr = make_min_i64(acc.expr, b.expr, span);
    }
    Some(acc)
}

fn find_step_place_expr(expr: &TypedExpr, target: &(usize, Vec<usize>)) -> Option<TypedExpr> {
    if let TypedExprKind::Assign(place, _) = &expr.kind
        && place_key(place).as_ref() == Some(target)
    {
        return Some((**place).clone());
    }
    for child in expr.children() {
        if let Some(found) = find_step_place_expr(child, target) {
            return Some(found);
        }
    }
    None
}

/// Computes `if cur < lim then (if cur >= 0 || lim <= 0 then lim - cur else if lim <= i64::MAX + cur then lim - cur else 0) else 0`,
/// never overflowing signed `i64` even under `--overflow`.
fn make_safe_range_diff(cur: TypedExpr, lim: TypedExpr, span: Span) -> TypedExpr {
    let same_sign_or_safe = make_bin(
        BinaryOp::Or,
        make_bin(
            BinaryOp::GreaterEqual,
            cur.clone(),
            make_i64(0, span),
            Type::Bool,
            span,
        ),
        make_bin(
            BinaryOp::LessEqual,
            lim.clone(),
            make_i64(0, span),
            Type::Bool,
            span,
        ),
        Type::Bool,
        span,
    );
    let diff = make_bin(
        BinaryOp::Subtract,
        lim.clone(),
        cur.clone(),
        Type::I64,
        span,
    );
    let cross_zero_fits = make_bin(
        BinaryOp::LessEqual,
        lim.clone(),
        make_bin(
            BinaryOp::Add,
            make_i64(i64::MAX, span),
            cur.clone(),
            Type::I64,
            span,
        ),
        Type::Bool,
        span,
    );
    let cross_zero_diff = make_if(
        cross_zero_fits,
        diff.clone(),
        make_i64(0, span),
        Type::I64,
        span,
    );
    let inner = make_if(same_sign_or_safe, diff, cross_zero_diff, Type::I64, span);
    make_if(
        make_bin(BinaryOp::Less, cur, lim, Type::Bool, span),
        inner,
        make_i64(0, span),
        Type::I64,
        span,
    )
}

fn make_min_i64(a: TypedExpr, b: TypedExpr, span: Span) -> TypedExpr {
    make_if(
        make_bin(BinaryOp::Less, a.clone(), b.clone(), Type::Bool, span),
        a,
        b,
        Type::I64,
        span,
    )
}

fn upgrade_vec_push_within(expr: &mut TypedExpr, out_id: usize, module: &CheckedModule) {
    if let Some((builtin, types, _)) = match_builtin_call(expr, module)
        && matches!(builtin, Builtin::VecPushMut | Builtin::VecPushMutStd)
        && vec_push_target(expr, module) == Some(out_id)
    {
        let owned_types = types.to_vec();
        fn replace_callee(expr: &mut TypedExpr, owned_types: Vec<Type>) {
            match &mut expr.kind {
                TypedExprKind::Block { bindings, result } if bindings.is_empty() => {
                    replace_callee(result, owned_types);
                }
                TypedExprKind::Call(callee, _) => {
                    callee.kind = TypedExprKind::Function(FunctionRef::Builtin(BuiltinInstance {
                        builtin: Builtin::VecPushWithinStd,
                        types: owned_types,
                    }));
                }
                _ => {}
            }
        }
        replace_callee(expr, owned_types);
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        upgrade_vec_push_within(child, out_id, module);
        Ok(())
    });
}

/// Checks if `expr` is `Vec.empty()` returning `Vec<elem_ty>`, returning `elem_ty`.
fn vec_empty_elem_ty(expr: &TypedExpr, module: &CheckedModule) -> Option<Type> {
    let (builtin, types, args) = match_builtin_call(expr, module)?;
    (builtin == Builtin::VecEmpty && args.is_empty())
        .then(|| types.first().cloned())
        .flatten()
}

/// Checks whether a `TypedMatch` on `ref mut opt_place` (a 2-variant option-like union) matches
/// the `FlatMap` state-machine shape (`Some cur -> inner_body`, `None -> outer_body`).
#[allow(clippy::type_complexity)]
fn match_option_state_machine(
    body: &TypedExpr,
    module: &CheckedModule,
) -> Option<(
    (usize, Vec<usize>),
    usize,
    usize,
    usize,
    Local,
    TypedExpr,
    TypedExpr,
)> {
    let TypedExprKind::Match(m) = &unwrap_empty_block(body).kind else {
        return None;
    };
    let TypedExprKind::Borrow(opt_place, true) = &m.value.kind else {
        return None;
    };
    let opt_key = place_key(opt_place)?;
    let Type::Union(union_id, _) = opt_place.ty else {
        return None;
    };
    if module
        .unions
        .get(union_id)
        .is_none_or(|u| u.cases.len() != 2)
    {
        return None;
    }
    if m.arms.len() != 2
        || m.arms
            .iter()
            .any(|a| a.guard.is_some() || a.alternatives.len() != 1)
    {
        return None;
    }
    let mut some_arm: Option<(usize, Local, TypedExpr)> = None;
    let mut none_arm: Option<(Option<usize>, TypedExpr)> = None;
    for arm in &m.arms {
        let alt = &arm.alternatives[0];
        let step_case = match alt.steps.as_slice() {
            [step] => Some(union_tag_test_case(step, m.local.id)?),
            [] => None,
            _ => return None,
        };
        if alt.bindings.is_empty() {
            if none_arm.replace((step_case, arm.body.clone())).is_some() {
                return None;
            }
        } else if alt.bindings.len() == 1 {
            let case_id = step_case?;
            let (cur_local, proj) = &alt.bindings[0];
            if cur_local.mutable || !matches!(cur_local.ty, Type::Reference(_, true)) {
                return None;
            }
            let valid_proj = matches!(
                &proj.kind,
                TypedExprKind::Borrow(inner, true)
                    if matches!(
                        &inner.kind,
                        TypedExprKind::UnionPayload { case_id: pc, .. } if *pc == case_id
                    )
            );
            if !valid_proj {
                return None;
            }
            if some_arm
                .replace((case_id, cur_local.clone(), arm.body.clone()))
                .is_some()
            {
                return None;
            }
        } else {
            return None;
        }
    }
    let (some_case, cur_local, inner_body) = some_arm?;
    let (none_case_opt, outer_body) = none_arm?;
    if some_case >= 2 {
        return None;
    }
    let none_case = none_case_opt.unwrap_or(1 - some_case);
    Some((
        opt_key, union_id, some_case, none_case, cur_local, inner_body, outer_body,
    ))
}

fn count_tail_ctor_writes(
    expr: &TypedExpr,
    target: &(usize, Vec<usize>),
    union_id: usize,
    case_id: usize,
    expect_payload: bool,
) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Assign(place, value) if place_key(place).as_ref() == Some(target) => {
            match &unwrap_empty_block(value).kind {
                TypedExprKind::Construct {
                    union_id: u,
                    case_id: c,
                    payload,
                } if *u == union_id
                    && *c == case_id
                    && payload.is_some() == expect_payload
                    && payload
                        .as_deref()
                        .is_none_or(|p| !expr_touches_place(p, target)) =>
                {
                    Some(1)
                }
                _ => None,
            }
        }
        TypedExprKind::Block { bindings, result }
            if matches!(result.kind, TypedExprKind::Unit) && !bindings.is_empty() =>
        {
            for (_, init) in &bindings[..bindings.len() - 1] {
                if expr_touches_place(init, target) {
                    return None;
                }
            }
            count_tail_ctor_writes(
                &bindings.last().unwrap().1,
                target,
                union_id,
                case_id,
                expect_payload,
            )
        }
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings {
                if expr_touches_place(init, target) {
                    return None;
                }
            }
            count_tail_ctor_writes(result, target, union_id, case_id, expect_payload)
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if expr_touches_place(condition, target) {
                return None;
            }
            Some(
                count_tail_ctor_writes(then_branch, target, union_id, case_id, expect_payload)?
                    + count_tail_ctor_writes(
                        else_branch,
                        target,
                        union_id,
                        case_id,
                        expect_payload,
                    )?,
            )
        }
        TypedExprKind::Match(m) => {
            if expr_touches_place(&m.value, target) {
                return None;
            }
            let mut total = 0;
            for arm in &m.arms {
                if arm
                    .guard
                    .as_ref()
                    .is_some_and(|g| expr_touches_place(g, target))
                {
                    return None;
                }
                total +=
                    count_tail_ctor_writes(&arm.body, target, union_id, case_id, expect_payload)?;
            }
            Some(total)
        }
        TypedExprKind::While { .. }
        | TypedExprKind::ForEach(_)
        | TypedExprKind::ForRange(_)
        | TypedExprKind::Closure(..) => (!expr_touches_place(expr, target)).then_some(0),
        _ => (!expr_touches_place(expr, target)).then_some(0),
    }
}

fn rewrite_none_transitions_to_break(
    expr: TypedExpr,
    target: &(usize, Vec<usize>),
    union_id: usize,
    none_case: usize,
) -> TypedExpr {
    let span = expr.span;
    let ty = expr.ty.clone();
    match expr.kind {
        TypedExprKind::Assign(place, value)
            if place_key(&place).as_ref() == Some(target)
                && matches!(
                    unwrap_empty_block(&value).kind,
                    TypedExprKind::Construct {
                        union_id: u,
                        case_id: c,
                        payload: None
                    } if u == union_id && c == none_case
                ) =>
        {
            make_break(span)
        }
        TypedExprKind::Block {
            mut bindings,
            result,
        } => {
            if matches!(result.kind, TypedExprKind::Unit)
                && bindings
                    .last()
                    .is_some_and(|(_, last_init)| expr_touches_place(last_init, target))
            {
                let (last_local, last_init) = bindings.pop().unwrap();
                let rewritten =
                    rewrite_none_transitions_to_break(last_init, target, union_id, none_case);
                if matches!(
                    rewritten.kind,
                    TypedExprKind::Break | TypedExprKind::Block { .. }
                ) {
                    return TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings,
                            result: Box::new(rewritten),
                        },
                        ty,
                        span,
                    };
                }
                bindings.push((last_local, rewritten));
                return TypedExpr {
                    kind: TypedExprKind::Block { bindings, result },
                    ty,
                    span,
                };
            }
            let new_res = rewrite_none_transitions_to_break(*result, target, union_id, none_case);
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings,
                    result: Box::new(new_res),
                },
                ty,
                span,
            }
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => TypedExpr {
            kind: TypedExprKind::If {
                condition,
                then_branch: Box::new(rewrite_none_transitions_to_break(
                    *then_branch,
                    target,
                    union_id,
                    none_case,
                )),
                else_branch: Box::new(rewrite_none_transitions_to_break(
                    *else_branch,
                    target,
                    union_id,
                    none_case,
                )),
            },
            ty,
            span,
        },
        TypedExprKind::Match(mut m) => {
            for arm in &mut m.arms {
                let placeholder = make_unit(arm.body.span);
                let body = std::mem::replace(&mut arm.body, placeholder);
                arm.body = rewrite_none_transitions_to_break(body, target, union_id, none_case);
            }
            TypedExpr {
                kind: TypedExprKind::Match(m),
                ty,
                span,
            }
        }
        other => TypedExpr {
            kind: other,
            ty,
            span,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn rewrite_some_transitions_to_inner_loop(
    expr: TypedExpr,
    target: &(usize, Vec<usize>),
    union_id: usize,
    some_case: usize,
    none_case: usize,
    cur_local: &Local,
    inner_body_template: &TypedExpr,
    inner_has_outer_break: bool,
    next_local: &mut usize,
    mutated: &mut BTreeSet<usize>,
) -> TypedExpr {
    let span = expr.span;
    let ty = expr.ty.clone();
    match expr.kind {
        TypedExprKind::Assign(place, value) if place_key(&place).as_ref() == Some(target) => {
            if let TypedExprKind::Construct {
                union_id: u,
                case_id: c,
                payload: Some(init_expr),
            } = unwrap_empty_block(&value).kind.clone()
                && u == union_id
                && c == some_case
            {
                let inner_id = *next_local;
                *next_local = next_local.saturating_add(1);
                mutated.insert(inner_id);
                let inner_ty = init_expr.ty.clone();
                let inner_local = Local {
                    id: inner_id,
                    ty: inner_ty.clone(),
                    name: format!("$flat_inner_{inner_id}"),
                    mutable: true,
                    span,
                    provenance: Provenance::Generated,
                };
                let mut cloned_body = inner_body_template.clone();
                let mut remap = BTreeMap::new();
                ce_inline::remap_expr(&mut cloned_body, &mut remap, next_local, mutated);
                let cur_id = *next_local;
                *next_local = next_local.saturating_add(1);
                let cur_bind = Local {
                    id: cur_id,
                    ty: cur_local.ty.clone(),
                    name: cur_local.name.clone(),
                    mutable: false,
                    span,
                    provenance: Provenance::Generated,
                };
                let mut sub = BTreeMap::new();
                sub.insert(
                    cur_local.id,
                    TypedExpr {
                        kind: TypedExprKind::Local(cur_id),
                        ty: cur_local.ty.clone(),
                        span,
                    },
                );
                cloned_body = apply_subst_only(cloned_body, &sub);
                let mut bindings = vec![(inner_local, *init_expr)];
                if inner_has_outer_break {
                    let break_id = *next_local;
                    *next_local = next_local.saturating_add(1);
                    mutated.insert(break_id);
                    bindings.push((
                        Local {
                            id: break_id,
                            ty: Type::Bool,
                            name: format!("$flat_break_{break_id}"),
                            mutable: true,
                            span,
                            provenance: Provenance::Generated,
                        },
                        make_bool(false, span),
                    ));
                    cloned_body = instrument_top_breaks(cloned_body, break_id, next_local);
                    cloned_body =
                        rewrite_none_transitions_to_break(cloned_body, target, union_id, none_case);
                    let cur_borrow = TypedExpr {
                        kind: TypedExprKind::Borrow(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(inner_id),
                                ty: inner_ty,
                                span,
                            }),
                            true,
                        ),
                        ty: cur_local.ty.clone(),
                        span,
                    };
                    let loop_body = TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings: vec![(cur_bind, cur_borrow)],
                            result: Box::new(cloned_body),
                        },
                        ty: Type::Unit,
                        span,
                    };
                    let loop_stmt_id = *next_local;
                    *next_local = next_local.saturating_add(1);
                    bindings.push((
                        unit_local(loop_stmt_id, span),
                        TypedExpr {
                            kind: TypedExprKind::While {
                                condition: Box::new(make_bool(true, span)),
                                body: Box::new(loop_body),
                            },
                            ty: Type::Unit,
                            span,
                        },
                    ));
                    let break_check = make_if(
                        TypedExpr {
                            kind: TypedExprKind::Local(break_id),
                            ty: Type::Bool,
                            span,
                        },
                        make_break(span),
                        make_unit(span),
                        Type::Unit,
                        span,
                    );
                    return TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings,
                            result: Box::new(break_check),
                        },
                        ty: Type::Unit,
                        span,
                    };
                }
                cloned_body =
                    rewrite_none_transitions_to_break(cloned_body, target, union_id, none_case);
                let cur_borrow = TypedExpr {
                    kind: TypedExprKind::Borrow(
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(inner_id),
                            ty: inner_ty,
                            span,
                        }),
                        true,
                    ),
                    ty: cur_local.ty.clone(),
                    span,
                };
                let loop_body = TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: vec![(cur_bind, cur_borrow)],
                        result: Box::new(cloned_body),
                    },
                    ty: Type::Unit,
                    span,
                };
                return TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings,
                        result: Box::new(TypedExpr {
                            kind: TypedExprKind::While {
                                condition: Box::new(make_bool(true, span)),
                                body: Box::new(loop_body),
                            },
                            ty: Type::Unit,
                            span,
                        }),
                    },
                    ty: Type::Unit,
                    span,
                };
            }
            TypedExpr {
                kind: TypedExprKind::Assign(place, value),
                ty,
                span,
            }
        }
        TypedExprKind::Block {
            mut bindings,
            result,
        } => {
            if matches!(result.kind, TypedExprKind::Unit)
                && bindings
                    .last()
                    .is_some_and(|(_, last_init)| expr_touches_place(last_init, target))
            {
                let (last_local, last_init) = bindings.pop().unwrap();
                let rewritten = rewrite_some_transitions_to_inner_loop(
                    last_init,
                    target,
                    union_id,
                    some_case,
                    none_case,
                    cur_local,
                    inner_body_template,
                    inner_has_outer_break,
                    next_local,
                    mutated,
                );
                bindings.push((last_local, rewritten));
                return TypedExpr {
                    kind: TypedExprKind::Block { bindings, result },
                    ty,
                    span,
                };
            }
            let new_res = rewrite_some_transitions_to_inner_loop(
                *result,
                target,
                union_id,
                some_case,
                none_case,
                cur_local,
                inner_body_template,
                inner_has_outer_break,
                next_local,
                mutated,
            );
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings,
                    result: Box::new(new_res),
                },
                ty,
                span,
            }
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => TypedExpr {
            kind: TypedExprKind::If {
                condition,
                then_branch: Box::new(rewrite_some_transitions_to_inner_loop(
                    *then_branch,
                    target,
                    union_id,
                    some_case,
                    none_case,
                    cur_local,
                    inner_body_template,
                    inner_has_outer_break,
                    next_local,
                    mutated,
                )),
                else_branch: Box::new(rewrite_some_transitions_to_inner_loop(
                    *else_branch,
                    target,
                    union_id,
                    some_case,
                    none_case,
                    cur_local,
                    inner_body_template,
                    inner_has_outer_break,
                    next_local,
                    mutated,
                )),
            },
            ty,
            span,
        },
        TypedExprKind::Match(mut m) => {
            for arm in &mut m.arms {
                let placeholder = make_unit(arm.body.span);
                let body = std::mem::replace(&mut arm.body, placeholder);
                arm.body = rewrite_some_transitions_to_inner_loop(
                    body,
                    target,
                    union_id,
                    some_case,
                    none_case,
                    cur_local,
                    inner_body_template,
                    inner_has_outer_break,
                    next_local,
                    mutated,
                );
            }
            TypedExpr {
                kind: TypedExprKind::Match(m),
                ty,
                span,
            }
        }
        other => TypedExpr {
            kind: other,
            ty,
            span,
        },
    }
}

/// Unwraps an outer loop exit guard (`if guard then break else inner`, or `if guard then inner
/// else break`) when present, returning `(Option<exit_cond>, inner_expr)` where `exit_cond` is
/// the condition that breaks out of the loop.
fn peel_outer_break_guard(expr: &TypedExpr) -> (Option<TypedExpr>, &TypedExpr) {
    let inner = unwrap_empty_block(expr);
    if let TypedExprKind::If {
        condition,
        then_branch,
        else_branch,
    } = &inner.kind
    {
        if matches!(unwrap_empty_block(then_branch).kind, TypedExprKind::Break) {
            return (Some((**condition).clone()), else_branch.as_ref());
        }
        if matches!(unwrap_empty_block(else_branch).kind, TypedExprKind::Break) {
            return (
                Some(make_not((**condition).clone(), condition.span)),
                then_branch.as_ref(),
            );
        }
    }
    (None, inner)
}

fn wrap_outer_break_guard(guard: Option<TypedExpr>, body: TypedExpr, span: Span) -> TypedExpr {
    match guard {
        Some(exit_cond) => make_if(exit_cond, make_break(span), body, Type::Unit, span),
        None => body,
    }
}

impl<'a, 'g> Simplifier<'a, 'g> {
    /// PS10 (FP-G08, FP-G10, FP-G11, FP-G12): optimizes inlined state-machine loops after Rules
    /// A-H have eliminated closures and union tags:
    /// 1. Splits monotonic 2-phase bool-flag loops (`Chain`) into 2 serial vectorizable loops.
    /// 2. Splits monotonic positive-counter loops (`Skip`) and collapses pure trap-free counting
    ///    skip loops into overflow-free `O(1)` arithmetic.
    /// 3. Nests 2-state option loops (`FlatMap`) into inner/outer loops without per-element tags.
    /// 4. Pre-reserves `Vec.empty()` with exact trip-count capacity for exact-push collect loops.
    fn optimize_state_machine_loops(&mut self, expr: TypedExpr, state: &mut FnState) -> TypedExpr {
        let empty_bools = BTreeMap::new();
        let empty_ctors = BTreeMap::new();
        self.optimize_state_machine_loops_with(expr, &empty_bools, &empty_ctors, state)
    }

    fn optimize_state_machine_loops_with(
        &mut self,
        expr: TypedExpr,
        outer_bools: &BTreeMap<FieldPath, bool>,
        outer_ctors: &BTreeMap<FieldPath, (usize, usize)>,
        state: &mut FnState,
    ) -> TypedExpr {
        match expr.kind {
            TypedExprKind::Block {
                mut bindings,
                result,
            } => {
                let mut cur_bools = outer_bools.clone();
                let mut cur_ctors = outer_ctors.clone();
                for (local, init) in &mut bindings {
                    if let TypedExprKind::While { condition, body } = &mut init.kind {
                        let c_ph = make_bool(false, condition.span);
                        let b_ph = make_unit(body.span);
                        let old_c = std::mem::replace(condition.as_mut(), c_ph);
                        let old_b = std::mem::replace(body.as_mut(), b_ph);
                        let empty_b = BTreeMap::new();
                        let empty_c = BTreeMap::new();
                        *condition.as_mut() = self
                            .optimize_state_machine_loops_with(old_c, &empty_b, &empty_c, state);
                        *body.as_mut() = self
                            .optimize_state_machine_loops_with(old_b, &empty_b, &empty_c, state);
                    } else {
                        let placeholder = make_unit(init.span);
                        let taken = std::mem::replace(init, placeholder);
                        *init = self.optimize_state_machine_loops_with(
                            taken, &cur_bools, &cur_ctors, state,
                        );
                    }
                    invalidate_facts(init, &mut cur_bools, &mut cur_ctors);
                    record_init_facts(local.id, init, &mut cur_bools, &mut cur_ctors);
                }
                let mut res = if let TypedExprKind::While { condition, body } = result.kind {
                    let span = result.span;
                    let empty_b = BTreeMap::new();
                    let empty_c = BTreeMap::new();
                    TypedExpr {
                        kind: TypedExprKind::While {
                            condition: Box::new(self.optimize_state_machine_loops_with(
                                *condition, &empty_b, &empty_c, state,
                            )),
                            body: Box::new(self.optimize_state_machine_loops_with(
                                *body, &empty_b, &empty_c, state,
                            )),
                        },
                        ty: result.ty,
                        span,
                    }
                } else {
                    self.optimize_state_machine_loops_with(*result, &cur_bools, &cur_ctors, state)
                };
                for _ in 0..8 {
                    let mut pass_changed = false;
                    let mut init_bools = outer_bools.clone();
                    let mut init_ctors = outer_ctors.clone();
                    let mut next_bindings: Vec<(Local, TypedExpr)> =
                        Vec::with_capacity(bindings.len());
                    let total = bindings.len();
                    for idx in 0..total {
                        super::fusion_law::count_binding_visit(1);
                        let (local, init) = bindings[idx].clone();
                        let remaining_uses_root = |root: usize| {
                            bindings[idx + 1..]
                                .iter()
                                .any(|(_, e)| expr_mentions_local(e, root))
                                || expr_mentions_local(&res, root)
                        };
                        if let Some(replacement) = self.try_optimize_loop_stmt(
                            &init,
                            &init_bools,
                            &init_ctors,
                            &remaining_uses_root,
                            state,
                        ) {
                            pass_changed = true;
                            state.changed = true;
                            for (rl, ri) in replacement {
                                invalidate_facts(&ri, &mut init_bools, &mut init_ctors);
                                next_bindings.push((rl, ri));
                            }
                        } else if let Some(collapsed_guard) =
                            self.try_optimize_guarded_skip_stmt(&init)
                        {
                            pass_changed = true;
                            state.changed = true;
                            invalidate_facts(&collapsed_guard, &mut init_bools, &mut init_ctors);
                            next_bindings.push((local, collapsed_guard));
                        } else {
                            invalidate_facts(&init, &mut init_bools, &mut init_ctors);
                            record_init_facts(local.id, &init, &mut init_bools, &mut init_ctors);
                            next_bindings.push((local, init));
                        }
                    }
                    bindings = next_bindings;
                    if res.ty == Type::Unit
                        && let Some(mut replacement) = self.try_optimize_loop_stmt(
                            &res,
                            &init_bools,
                            &init_ctors,
                            &|_| false,
                            state,
                        )
                    {
                        pass_changed = true;
                        state.changed = true;
                        let (_, last_expr) = replacement.pop().unwrap();
                        bindings.extend(replacement);
                        res = last_expr;
                    }
                    if !pass_changed {
                        break;
                    }
                }
                if self.try_prereserve_vec_empty(&mut bindings, &res, state) {
                    state.changed = true;
                }
                TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings,
                        result: Box::new(res),
                    },
                    ty: expr.ty,
                    span: expr.span,
                }
            }
            TypedExprKind::While { .. } => {
                let empty_bools = BTreeMap::new();
                let empty_ctors = BTreeMap::new();
                let mut rebuilt = TypedExpr {
                    kind: expr.kind,
                    ty: expr.ty,
                    span: expr.span,
                };
                if let TypedExprKind::While { condition, body } = rebuilt.kind {
                    let new_cond = self.optimize_state_machine_loops_with(
                        *condition,
                        &empty_bools,
                        &empty_ctors,
                        state,
                    );
                    let new_body = self.optimize_state_machine_loops_with(
                        *body,
                        &empty_bools,
                        &empty_ctors,
                        state,
                    );
                    rebuilt.kind = TypedExprKind::While {
                        condition: Box::new(new_cond),
                        body: Box::new(new_body),
                    };
                }
                if let Some(mut stmts) = self.try_optimize_loop_stmt(
                    &rebuilt,
                    &empty_bools,
                    &empty_ctors,
                    &|_| true,
                    state,
                ) {
                    state.changed = true;
                    let (_, last) = stmts.pop().unwrap();
                    if stmts.is_empty() {
                        return last;
                    }
                    return TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings: stmts,
                            result: Box::new(last),
                        },
                        ty: Type::Unit,
                        span: rebuilt.span,
                    };
                }
                rebuilt
            }
            other => {
                let mut rebuilt = TypedExpr {
                    kind: other,
                    ty: expr.ty,
                    span: expr.span,
                };
                let _ = rebuilt.try_for_each_child_mut(&mut |child| {
                    let placeholder = make_unit(child.span);
                    let taken = std::mem::replace(child, placeholder);
                    *child = self.optimize_state_machine_loops_with(
                        taken,
                        outer_bools,
                        outer_ctors,
                        state,
                    );
                    Ok(())
                });
                rebuilt
            }
        }
    }

    fn try_optimize_loop_stmt(
        &mut self,
        expr: &TypedExpr,
        init_bools: &BTreeMap<(usize, Vec<usize>), bool>,
        init_ctors: &BTreeMap<(usize, Vec<usize>), (usize, usize)>,
        root_live_after: &impl Fn(usize) -> bool,
        state: &mut FnState,
    ) -> Option<Vec<(Local, TypedExpr)>> {
        let TypedExprKind::While { condition, body } = &unwrap_empty_block(expr).kind else {
            return None;
        };
        let span = expr.span;
        if matches!(condition.kind, TypedExprKind::Bool(true)) {
            if let Some(stmts) = self.try_split_flag_loop(body, init_bools, span) {
                return Some(stmts);
            }
            if let Some(stmts) = self.try_split_counter_loop(body, span, state) {
                return Some(stmts);
            }
            if let Some(stmts) =
                self.try_nest_option_loop(body, init_ctors, root_live_after, span, state)
            {
                return Some(stmts);
            }
            return None;
        }
        if let Some((rem_expr, rem_place)) = match_pos_counter_cond(condition)
            && let Some(collapsed) =
                self.try_collapse_pure_skip_loop(&rem_expr, &rem_place, body, span)
        {
            let id = self.fresh_local_id();
            return Some(vec![(unit_local(id, span), collapsed)]);
        }
        None
    }

    fn try_optimize_guarded_skip_stmt(&mut self, expr: &TypedExpr) -> Option<TypedExpr> {
        let TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &unwrap_empty_block(expr).kind
        else {
            return None;
        };
        if !matches!(unwrap_empty_block(else_branch).kind, TypedExprKind::Unit) {
            return None;
        }
        let TypedExprKind::While {
            condition: wc,
            body,
        } = &unwrap_empty_block(then_branch).kind
        else {
            return None;
        };
        let (rem_expr, rem_place) = match_pos_counter_cond(wc)?;
        let collapsed =
            self.try_collapse_pure_skip_loop(&rem_expr, &rem_place, body, then_branch.span)?;
        Some(make_if(
            (**condition).clone(),
            collapsed,
            make_unit(expr.span),
            Type::Unit,
            expr.span,
        ))
    }

    /// FP-G10: splits `while true do [if exit then break else] if !flag then phase1 else phase2`
    /// into two serial loops.
    fn try_split_flag_loop(
        &mut self,
        body: &TypedExpr,
        init_bools: &BTreeMap<(usize, Vec<usize>), bool>,
        span: Span,
    ) -> Option<Vec<(Local, TypedExpr)>> {
        let (outer_exit, inner_body) = peel_outer_break_guard(body);
        let TypedExprKind::If {
            condition,
            then_branch: phase1,
            else_branch: phase2,
        } = &unwrap_empty_block(inner_body).kind
        else {
            return None;
        };
        let TypedExprKind::Unary(UnaryOp::Not, flag_expr) = &unwrap_empty_block(condition).kind
        else {
            return None;
        };
        if flag_expr.ty != Type::Bool {
            return None;
        }
        let flag_place = place_key(flag_expr)?;
        if outer_exit
            .as_ref()
            .is_some_and(|g| expr_touches_place(g, &flag_place))
        {
            return None;
        }
        if expr_touches_place(phase2, &flag_place) {
            return None;
        }
        let transitions = count_tail_bool_transitions_with_unit(phase1, &flag_place)?;
        if transitions == 0 {
            return None;
        }
        let phase1_has_other_break = outer_exit.is_some() || expr_contains_loop_break(phase1);
        let rewritten_phase1 =
            rewrite_tail_bool_transitions((**phase1).clone(), &flag_place, &mut self.next_local);
        let loop1_body = wrap_outer_break_guard(outer_exit.clone(), rewritten_phase1, span);
        let loop1 = TypedExpr {
            kind: TypedExprKind::While {
                condition: Box::new(make_bool(true, span)),
                body: Box::new(loop1_body),
            },
            ty: Type::Unit,
            span,
        };
        let known_false = init_bools.get(&flag_place) == Some(&false);
        let stmt1 = if known_false {
            loop1
        } else {
            make_if(
                make_not((**flag_expr).clone(), span),
                loop1,
                make_unit(span),
                Type::Unit,
                span,
            )
        };
        let loop2_body = wrap_outer_break_guard(outer_exit, (**phase2).clone(), span);
        let loop2 = TypedExpr {
            kind: TypedExprKind::While {
                condition: Box::new(make_bool(true, span)),
                body: Box::new(loop2_body),
            },
            ty: Type::Unit,
            span,
        };
        let stmt2 = if phase1_has_other_break {
            make_if(
                (**flag_expr).clone(),
                loop2,
                make_unit(span),
                Type::Unit,
                span,
            )
        } else {
            loop2
        };
        let id1 = self.fresh_local_id();
        let id2 = self.fresh_local_id();
        Some(vec![
            (unit_local(id1, span), stmt1),
            (unit_local(id2, span), stmt2),
        ])
    }

    /// FP-G11a: splits `while true do [if exit then break else] if rem > 0 then phase1 else
    /// phase2` into a `while rem > 0` skip loop followed by `while true do phase2`.
    fn try_split_counter_loop(
        &mut self,
        body: &TypedExpr,
        span: Span,
        state: &mut FnState,
    ) -> Option<Vec<(Local, TypedExpr)>> {
        let (outer_exit, inner_body) = peel_outer_break_guard(body);
        let TypedExprKind::If {
            condition,
            then_branch: phase1,
            else_branch: phase2,
        } = &unwrap_empty_block(inner_body).kind
        else {
            return None;
        };
        let (rem_expr, rem_place) = match_pos_counter_cond(condition)?;
        if expr_touches_place(phase2, &rem_place) {
            return None;
        }
        if !phase1_counter_writes_safe(phase1, &rem_place) {
            return None;
        }
        if let Some(exit_cond) = &outer_exit {
            if expr_touches_place(exit_cond, &rem_place)
                || !is_pure_trap_free_expr(
                    exit_cond,
                    self.module,
                    &self.module.types(),
                    self.options.overflow,
                    &[],
                    &BTreeMap::new(),
                )
            {
                return None;
            }
            let mut guard_reads = Vec::new();
            collect_place_reads(exit_cond, &mut guard_reads);
            if guard_reads.iter().any(|p| expr_mutates_place(phase1, p)) {
                return None;
            }
        }
        let cond_expr = make_bin(
            BinaryOp::Greater,
            rem_expr,
            make_i64(0, span),
            Type::Bool,
            span,
        );
        let loop2_body = wrap_outer_break_guard(outer_exit.clone(), (**phase2).clone(), span);
        let loop2 = TypedExpr {
            kind: TypedExprKind::While {
                condition: Box::new(make_bool(true, span)),
                body: Box::new(loop2_body),
            },
            ty: Type::Unit,
            span,
        };
        let outer_continue = outer_exit.map(|g| make_not(g, span));
        if expr_contains_loop_break(phase1) {
            let flag_id = self.fresh_local_id();
            state.mutated.insert(flag_id);
            let flag_local = Local {
                id: flag_id,
                ty: Type::Bool,
                name: format!("$skip_done_{flag_id}"),
                mutable: true,
                span,
                provenance: Provenance::Generated,
            };
            let instrumented =
                instrument_top_breaks((**phase1).clone(), flag_id, &mut self.next_local);
            let raw_loop1 = TypedExpr {
                kind: TypedExprKind::While {
                    condition: Box::new(cond_expr),
                    body: Box::new(instrumented),
                },
                ty: Type::Unit,
                span,
            };
            let stmt1 = match &outer_continue {
                Some(cont) => make_if(cont.clone(), raw_loop1, make_unit(span), Type::Unit, span),
                None => raw_loop1,
            };
            let not_done = make_not(
                TypedExpr {
                    kind: TypedExprKind::Local(flag_id),
                    ty: Type::Bool,
                    span,
                },
                span,
            );
            let loop2_guard = match outer_continue {
                Some(cont) => make_bin(BinaryOp::And, cont, not_done, Type::Bool, span),
                None => not_done,
            };
            let guarded_loop2 = make_if(loop2_guard, loop2, make_unit(span), Type::Unit, span);
            let id1 = self.fresh_local_id();
            let id2 = self.fresh_local_id();
            Some(vec![
                (flag_local, make_bool(false, span)),
                (unit_local(id1, span), stmt1),
                (unit_local(id2, span), guarded_loop2),
            ])
        } else {
            let raw_loop1 = TypedExpr {
                kind: TypedExprKind::While {
                    condition: Box::new(cond_expr),
                    body: phase1.clone(),
                },
                ty: Type::Unit,
                span,
            };
            let stmt1 = match &outer_continue {
                Some(cont) => make_if(cont.clone(), raw_loop1, make_unit(span), Type::Unit, span),
                None => raw_loop1,
            };
            let stmt2 = match outer_continue {
                Some(cont) => make_if(cont, loop2, make_unit(span), Type::Unit, span),
                None => loop2,
            };
            let id1 = self.fresh_local_id();
            let id2 = self.fresh_local_id();
            Some(vec![
                (unit_local(id1, span), stmt1),
                (unit_local(id2, span), stmt2),
            ])
        }
    }

    /// FP-G11b: collapses a pure trap-free counting skip loop `while rem > 0 do ...` into
    /// overflow-free `O(1)` arithmetic while leaving side-effecting or trapping prefixes intact.
    fn try_collapse_pure_skip_loop(
        &mut self,
        rem_expr: &TypedExpr,
        rem_place: &(usize, Vec<usize>),
        body: &TypedExpr,
        span: Span,
    ) -> Option<TypedExpr> {
        let types = self.module.types();
        let overflow = self.options.overflow;
        // Peel optional immutable alias bindings (e.g. `let i = self.index`) preceding the `If`.
        let mut idx_aliases: BTreeMap<usize, (usize, Vec<usize>)> = BTreeMap::new();
        let mut alias_exprs: BTreeMap<usize, TypedExpr> = BTreeMap::new();
        let mut peeled_locals: BTreeSet<usize> = BTreeSet::new();
        let mut cur = unwrap_empty_block(body);
        while let TypedExprKind::Block { bindings, result } = &cur.kind {
            let mut ok = true;
            for (l, init) in bindings {
                if !l.mutable
                    && !l.ty.needs_drop(&types)
                    && let Some(p) = place_key(init)
                {
                    idx_aliases.insert(l.id, p);
                    alias_exprs.insert(l.id, init.clone());
                    peeled_locals.insert(l.id);
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                return None;
            }
            cur = unwrap_empty_block(result);
        }
        let TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &cur.kind
        else {
            return None;
        };

        // Pattern A1: `if i >= 0 && i < limit` or `if i < limit` then `<step>` else `<exit>`.
        if let Some(InRangeCond {
            idx_place: idx_p,
            limit,
            has_nonneg,
            base_place: base_p,
        }) = match_in_range_cond(condition, self.module, &idx_aliases)
            && let Some(limit) = resolve_hoisted_expr(&limit, &alias_exprs, &peeled_locals)
            && let Some((zeroes_rem, done_flag)) = parse_skip_exit_arm(else_branch, rem_place)
            && is_loop_invariant_limit(&limit, self.module, &[idx_p.clone(), rem_place.clone()])
        {
            let mut guarded = Vec::new();
            if has_nonneg && let Some(bp) = base_p {
                guarded.push((bp, idx_p.clone()));
            }
            if let Some(idx_place_expr) = parse_skip_step_arm(
                then_branch,
                &idx_p,
                true,
                rem_place,
                self.module,
                &types,
                overflow,
                &guarded,
                &idx_aliases,
            ) {
                return Some(self.build_o1_inc_skip(
                    rem_expr,
                    &idx_place_expr,
                    &limit,
                    has_nonneg,
                    zeroes_rem,
                    done_flag,
                    span,
                ));
            }
        }

        // Pattern A2: `if cur >= limit` then `<exit>` else `<step>` (`RangeIter`).
        if let Some((idx_p, _, limit)) = match_ge_exit_cond(condition, &idx_aliases)
            && let Some(limit) = resolve_hoisted_expr(&limit, &alias_exprs, &peeled_locals)
            && let Some((zeroes_rem, done_flag)) = parse_skip_exit_arm(then_branch, rem_place)
            && is_loop_invariant_limit(&limit, self.module, &[idx_p.clone(), rem_place.clone()])
            && let Some(idx_place_expr) = parse_skip_step_arm(
                else_branch,
                &idx_p,
                true,
                rem_place,
                self.module,
                &types,
                overflow,
                &[],
                &idx_aliases,
            )
        {
            return Some(self.build_o1_inc_skip(
                rem_expr,
                &idx_place_expr,
                &limit,
                false,
                zeroes_rem,
                done_flag,
                span,
            ));
        }

        // Pattern B: `if inner_rem <= 0` then `<exit>` else `<step>` (`RepeatN`, `Take`).
        if let TypedExprKind::Binary(BinaryOp::LessEqual, lhs, rhs) =
            &unwrap_empty_block(condition).kind
            && matches!(rhs.kind, TypedExprKind::Int(0))
            && lhs.ty == Type::I64
            && let Some(cur_p) = place_key(lhs)
            && cur_p != *rem_place
            && let Some((zeroes_rem, done_flag)) = parse_skip_exit_arm(then_branch, rem_place)
            && let Some(cur_place_expr) = parse_skip_step_arm(
                else_branch,
                &cur_p,
                false,
                rem_place,
                self.module,
                &types,
                overflow,
                &[],
                &idx_aliases,
            )
        {
            return Some(self.build_o1_dec_skip(
                rem_expr,
                &cur_place_expr,
                zeroes_rem,
                done_flag,
                span,
            ));
        }

        None
    }

    #[allow(clippy::too_many_arguments)]
    fn build_o1_inc_skip(
        &mut self,
        rem_expr: &TypedExpr,
        idx_expr: &TypedExpr,
        limit_expr: &TypedExpr,
        has_nonneg: bool,
        zeroes_rem: bool,
        done_flag: Option<usize>,
        span: Span,
    ) -> TypedExpr {
        let lim_id = self.fresh_local_id();
        let cur_id = self.fresh_local_id();
        let lim_ref = TypedExpr {
            kind: TypedExprKind::Local(lim_id),
            ty: Type::I64,
            span,
        };
        let cur_ref = TypedExpr {
            kind: TypedExprKind::Local(cur_id),
            ty: Type::I64,
            span,
        };
        let make_exit_block = |s: &mut Self| -> TypedExpr {
            let mut b = Vec::new();
            if zeroes_rem {
                let id = s.fresh_local_id();
                b.push((
                    unit_local(id, span),
                    make_assign(rem_expr.clone(), make_i64(0, span), span),
                ));
            }
            if let Some(flag_id) = done_flag {
                let id = s.fresh_local_id();
                b.push((
                    unit_local(id, span),
                    make_assign(
                        TypedExpr {
                            kind: TypedExprKind::Local(flag_id),
                            ty: Type::Bool,
                            span,
                        },
                        make_bool(true, span),
                        span,
                    ),
                ));
            }
            wrap_bindings(b, make_unit(span), span)
        };
        let make_exhaust_block = |s: &mut Self, rem_after: TypedExpr| -> TypedExpr {
            let mut b = Vec::new();
            let id_idx = s.fresh_local_id();
            b.push((
                unit_local(id_idx, span),
                make_assign(idx_expr.clone(), lim_ref.clone(), span),
            ));
            let id_rem = s.fresh_local_id();
            b.push((
                unit_local(id_rem, span),
                make_assign(
                    rem_expr.clone(),
                    if zeroes_rem {
                        make_i64(0, span)
                    } else {
                        rem_after
                    },
                    span,
                ),
            ));
            if let Some(flag_id) = done_flag {
                let id = s.fresh_local_id();
                b.push((
                    unit_local(id, span),
                    make_assign(
                        TypedExpr {
                            kind: TypedExprKind::Local(flag_id),
                            ty: Type::Bool,
                            span,
                        },
                        make_bool(true, span),
                        span,
                    ),
                ));
            }
            wrap_bindings(b, make_unit(span), span)
        };
        let make_advance_within = |s: &mut Self, target_idx: TypedExpr| -> TypedExpr {
            let id1 = s.fresh_local_id();
            let id2 = s.fresh_local_id();
            wrap_bindings(
                vec![
                    (
                        unit_local(id1, span),
                        make_assign(idx_expr.clone(), target_idx, span),
                    ),
                    (
                        unit_local(id2, span),
                        make_assign(rem_expr.clone(), make_i64(0, span), span),
                    ),
                ],
                make_unit(span),
                span,
            )
        };

        let same_sign_advance = {
            let avail_id = self.fresh_local_id();
            let avail_ref = TypedExpr {
                kind: TypedExprKind::Local(avail_id),
                ty: Type::I64,
                span,
            };
            let within = make_advance_within(
                self,
                make_bin(
                    BinaryOp::Add,
                    cur_ref.clone(),
                    rem_expr.clone(),
                    Type::I64,
                    span,
                ),
            );
            let exhaust = make_exhaust_block(
                self,
                make_bin(
                    BinaryOp::Subtract,
                    rem_expr.clone(),
                    avail_ref.clone(),
                    Type::I64,
                    span,
                ),
            );
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(
                        Local {
                            id: avail_id,
                            ty: Type::I64,
                            name: format!("$skip_avail_{avail_id}"),
                            mutable: false,
                            span,
                            provenance: Provenance::Generated,
                        },
                        make_bin(
                            BinaryOp::Subtract,
                            lim_ref.clone(),
                            cur_ref.clone(),
                            Type::I64,
                            span,
                        ),
                    )],
                    result: Box::new(make_if(
                        make_bin(
                            BinaryOp::LessEqual,
                            rem_expr.clone(),
                            avail_ref,
                            Type::Bool,
                            span,
                        ),
                        within,
                        exhaust,
                        Type::Unit,
                        span,
                    )),
                },
                ty: Type::Unit,
                span,
            }
        };

        let in_range_body = if has_nonneg {
            same_sign_advance
        } else {
            // Overflow-free cross-zero branch (`cur < 0 && lim > 0`): `cur + rem` cannot overflow
            // `i64` because `cur < 0` and `rem > 0`, and when `pos > lim > 0`, `pos - lim` equals
            // the exact residual `rem - (lim - cur)` without overflow.
            let pos_id = self.fresh_local_id();
            let pos_ref = TypedExpr {
                kind: TypedExprKind::Local(pos_id),
                ty: Type::I64,
                span,
            };
            let within_pos = make_advance_within(self, pos_ref.clone());
            let exhaust_pos = make_exhaust_block(
                self,
                make_bin(
                    BinaryOp::Subtract,
                    pos_ref.clone(),
                    lim_ref.clone(),
                    Type::I64,
                    span,
                ),
            );
            let cross_zero = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(
                        Local {
                            id: pos_id,
                            ty: Type::I64,
                            name: format!("$skip_pos_{pos_id}"),
                            mutable: false,
                            span,
                            provenance: Provenance::Generated,
                        },
                        make_bin(
                            BinaryOp::Add,
                            cur_ref.clone(),
                            rem_expr.clone(),
                            Type::I64,
                            span,
                        ),
                    )],
                    result: Box::new(make_if(
                        make_bin(
                            BinaryOp::LessEqual,
                            pos_ref,
                            lim_ref.clone(),
                            Type::Bool,
                            span,
                        ),
                        within_pos,
                        exhaust_pos,
                        Type::Unit,
                        span,
                    )),
                },
                ty: Type::Unit,
                span,
            };
            let same_sign_cond = make_bin(
                BinaryOp::Or,
                make_bin(
                    BinaryOp::GreaterEqual,
                    cur_ref.clone(),
                    make_i64(0, span),
                    Type::Bool,
                    span,
                ),
                make_bin(
                    BinaryOp::LessEqual,
                    lim_ref.clone(),
                    make_i64(0, span),
                    Type::Bool,
                    span,
                ),
                Type::Bool,
                span,
            );
            make_if(
                same_sign_cond,
                same_sign_advance,
                cross_zero,
                Type::Unit,
                span,
            )
        };

        let in_range_cond = if has_nonneg {
            make_bin(
                BinaryOp::And,
                make_bin(
                    BinaryOp::GreaterEqual,
                    cur_ref.clone(),
                    make_i64(0, span),
                    Type::Bool,
                    span,
                ),
                make_bin(
                    BinaryOp::Less,
                    cur_ref.clone(),
                    lim_ref.clone(),
                    Type::Bool,
                    span,
                ),
                Type::Bool,
                span,
            )
        } else {
            make_bin(
                BinaryOp::Less,
                cur_ref.clone(),
                lim_ref.clone(),
                Type::Bool,
                span,
            )
        };
        let out_of_range_body = make_exit_block(self);
        let body_block = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![
                    (
                        Local {
                            id: lim_id,
                            ty: Type::I64,
                            name: format!("$skip_lim_{lim_id}"),
                            mutable: false,
                            span,
                            provenance: Provenance::Generated,
                        },
                        limit_expr.clone(),
                    ),
                    (
                        Local {
                            id: cur_id,
                            ty: Type::I64,
                            name: format!("$skip_cur_{cur_id}"),
                            mutable: false,
                            span,
                            provenance: Provenance::Generated,
                        },
                        idx_expr.clone(),
                    ),
                ],
                result: Box::new(make_if(
                    in_range_cond,
                    in_range_body,
                    out_of_range_body,
                    Type::Unit,
                    span,
                )),
            },
            ty: Type::Unit,
            span,
        };
        make_if(
            make_bin(
                BinaryOp::Greater,
                rem_expr.clone(),
                make_i64(0, span),
                Type::Bool,
                span,
            ),
            body_block,
            make_unit(span),
            Type::Unit,
            span,
        )
    }

    fn build_o1_dec_skip(
        &mut self,
        rem_expr: &TypedExpr,
        cur_expr: &TypedExpr,
        zeroes_rem: bool,
        done_flag: Option<usize>,
        span: Span,
    ) -> TypedExpr {
        // When `cur <= 0`, the original loop exits immediately without modifying `cur` (preserving
        // negative values like `-2`) or decrementing `rem`.
        let mut out_of_range_bindings = Vec::new();
        if zeroes_rem {
            out_of_range_bindings.push((
                unit_local(self.fresh_local_id(), span),
                make_assign(rem_expr.clone(), make_i64(0, span), span),
            ));
        }
        if let Some(flag_id) = done_flag {
            out_of_range_bindings.push((
                unit_local(self.fresh_local_id(), span),
                make_assign(
                    TypedExpr {
                        kind: TypedExprKind::Local(flag_id),
                        ty: Type::Bool,
                        span,
                    },
                    make_bool(true, span),
                    span,
                ),
            ));
        }
        // When `cur > 0 && rem > cur`, the loop consumes `cur` elements (`rem -= cur`, `cur = 0`)
        // before running the exit arm.
        let mut exhaust_bindings = vec![
            (
                unit_local(self.fresh_local_id(), span),
                make_assign(
                    rem_expr.clone(),
                    if zeroes_rem {
                        make_i64(0, span)
                    } else {
                        make_bin(
                            BinaryOp::Subtract,
                            rem_expr.clone(),
                            cur_expr.clone(),
                            Type::I64,
                            span,
                        )
                    },
                    span,
                ),
            ),
            (
                unit_local(self.fresh_local_id(), span),
                make_assign(cur_expr.clone(), make_i64(0, span), span),
            ),
        ];
        if let Some(flag_id) = done_flag {
            exhaust_bindings.push((
                unit_local(self.fresh_local_id(), span),
                make_assign(
                    TypedExpr {
                        kind: TypedExprKind::Local(flag_id),
                        ty: Type::Bool,
                        span,
                    },
                    make_bool(true, span),
                    span,
                ),
            ));
        }
        let within = wrap_bindings(
            vec![
                (
                    unit_local(self.fresh_local_id(), span),
                    make_assign(
                        cur_expr.clone(),
                        make_bin(
                            BinaryOp::Subtract,
                            cur_expr.clone(),
                            rem_expr.clone(),
                            Type::I64,
                            span,
                        ),
                        span,
                    ),
                ),
                (
                    unit_local(self.fresh_local_id(), span),
                    make_assign(rem_expr.clone(), make_i64(0, span), span),
                ),
            ],
            make_unit(span),
            span,
        );
        let out_of_range = wrap_bindings(out_of_range_bindings, make_unit(span), span);
        let exhaust = wrap_bindings(exhaust_bindings, make_unit(span), span);
        let check_inner = make_if(
            make_bin(
                BinaryOp::LessEqual,
                cur_expr.clone(),
                make_i64(0, span),
                Type::Bool,
                span,
            ),
            out_of_range,
            make_if(
                make_bin(
                    BinaryOp::LessEqual,
                    rem_expr.clone(),
                    cur_expr.clone(),
                    Type::Bool,
                    span,
                ),
                within,
                exhaust,
                Type::Unit,
                span,
            ),
            Type::Unit,
            span,
        );
        make_if(
            make_bin(
                BinaryOp::Greater,
                rem_expr.clone(),
                make_i64(0, span),
                Type::Bool,
                span,
            ),
            check_inner,
            make_unit(span),
            Type::Unit,
            span,
        )
    }

    /// FP-G12: lowers a 2-state option state machine (`FlatMap`) starting in `None` with dead
    /// post-loop state into a direct nested loop without per-element option tag checks.
    fn try_nest_option_loop(
        &mut self,
        body: &TypedExpr,
        init_ctors: &BTreeMap<(usize, Vec<usize>), (usize, usize)>,
        root_live_after: &impl Fn(usize) -> bool,
        span: Span,
        state: &mut FnState,
    ) -> Option<Vec<(Local, TypedExpr)>> {
        let (opt_key, union_id, some_case, none_case, cur_local, inner_body, outer_body) =
            match_option_state_machine(body, self.module)?;
        if init_ctors.get(&opt_key) != Some(&(union_id, none_case)) {
            return None;
        }
        if root_live_after(opt_key.0) {
            return None;
        }
        let none_writes =
            count_tail_ctor_writes(&inner_body, &opt_key, union_id, none_case, false)?;
        let some_writes = count_tail_ctor_writes(&outer_body, &opt_key, union_id, some_case, true)?;
        if none_writes == 0 || some_writes == 0 {
            return None;
        }
        let inner_has_outer_break = expr_contains_loop_break(&inner_body);
        let outer_loop_body = rewrite_some_transitions_to_inner_loop(
            outer_body,
            &opt_key,
            union_id,
            some_case,
            none_case,
            &cur_local,
            &inner_body,
            inner_has_outer_break,
            &mut self.next_local,
            &mut state.mutated,
        );
        let id = self.fresh_local_id();
        Some(vec![(
            unit_local(id, span),
            TypedExpr {
                kind: TypedExprKind::While {
                    condition: Box::new(make_bool(true, span)),
                    body: Box::new(outer_loop_body),
                },
                ty: Type::Unit,
                span,
            },
        )])
    }

    /// FP-G08: replaces `let mut out = Vec.empty()` followed by exact-push collect loop(s) with
    /// `let mut out = Vec.with_cap $cap` computed right before the first collect loop (after any
    /// `O(1)` skip prelude), eliminating doubling `realloc`s.
    fn try_prereserve_vec_empty(
        &mut self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &TypedExpr,
        _state: &mut FnState,
    ) -> bool {
        let mut changed = false;
        let mut idx = 0;
        while idx < bindings.len() {
            let Some(elem_ty) = (bindings[idx].0.mutable)
                .then(|| vec_empty_elem_ty(&bindings[idx].1, self.module))
                .flatten()
            else {
                idx += 1;
                continue;
            };
            let out_id = bindings[idx].0.id;
            let span = bindings[idx].1.span;

            // Find the first subsequent binding that touches `out_id` (allowing skip preludes
            // that do not return or touch `out_id` to execute first).
            let mut first_loop = idx + 1;
            let mut prefix_ok = true;
            while first_loop < bindings.len()
                && !expr_mentions_local(&bindings[first_loop].1, out_id)
            {
                if ce_inline::expr_contains_return(&bindings[first_loop].1) {
                    prefix_ok = false;
                    break;
                }
                first_loop += 1;
            }
            if !prefix_ok || first_loop >= bindings.len() {
                idx += 1;
                continue;
            }

            // Collect one or more consecutive exact-push collect loops.
            let mut loop_indices = Vec::new();
            let mut loop_bounds: Vec<LoopBound> = Vec::new();
            let mut scan = first_loop;
            while scan < bindings.len() {
                let stmt = &bindings[scan].1;
                let (guard_opt, loop_body) = match &unwrap_empty_block(stmt).kind {
                    TypedExprKind::While { condition, body }
                        if matches!(condition.kind, TypedExprKind::Bool(true)) =>
                    {
                        (None, body.as_ref())
                    }
                    TypedExprKind::If {
                        condition,
                        then_branch,
                        else_branch,
                    } if matches!(unwrap_empty_block(else_branch).kind, TypedExprKind::Unit) => {
                        match &unwrap_empty_block(then_branch).kind {
                            TypedExprKind::While {
                                condition: wc,
                                body,
                            } if matches!(wc.kind, TypedExprKind::Bool(true)) => {
                                (Some(condition.as_ref()), body.as_ref())
                            }
                            _ => break,
                        }
                    }
                    _ => break,
                };
                if guard_opt.is_some_and(|g| {
                    expr_mentions_local(g, out_id)
                        || !is_pure_trap_free_expr(
                            g,
                            self.module,
                            &self.module.types(),
                            self.options.overflow,
                            &[],
                            &BTreeMap::new(),
                        )
                }) {
                    break;
                }
                if count_loop_pushes(loop_body, out_id, self.module) != Some(PushCount::ExactOne) {
                    break;
                }
                let Some(mut bound) =
                    extract_collect_loop_bound(loop_body, out_id, self.module, span)
                else {
                    break;
                };
                if let Some(guard) = guard_opt {
                    collect_place_reads(guard, &mut bound.reads);
                    bound.expr = make_if(
                        guard.clone(),
                        bound.expr,
                        make_i64(0, span),
                        Type::I64,
                        span,
                    );
                }
                // Ensure no earlier collected loop mutates any place read by this bound.
                let disjoint = loop_indices.iter().all(|&prev_idx: &usize| {
                    bound
                        .reads
                        .iter()
                        .all(|p| !expr_mutates_place(&bindings[prev_idx].1, p))
                });
                if !disjoint {
                    break;
                }
                loop_indices.push(scan);
                loop_bounds.push(bound);
                scan += 1;
            }

            if loop_indices.is_empty() {
                idx += 1;
                continue;
            }

            // Combine bounds across collected loops (sum for serial `Chain` loops).
            let single_exact_safe = loop_bounds.len() == 1 && loop_bounds[0].exact_safe;
            let no_later_pushes = bindings[scan..]
                .iter()
                .all(|(_, e)| !expr_mutates_place(e, &(out_id, Vec::new())))
                && !expr_mutates_place(result, &(out_id, Vec::new()));

            let mut bound_iter = loop_bounds.into_iter();
            let mut total_cap = bound_iter.next().unwrap().expr;
            for next_b in bound_iter {
                // Overflow-safe sum for serial loops: if adding could overflow `i64`, keep first.
                let fits = make_bin(
                    BinaryOp::LessEqual,
                    total_cap.clone(),
                    make_bin(
                        BinaryOp::Subtract,
                        make_i64(i64::MAX, span),
                        next_b.expr.clone(),
                        Type::I64,
                        span,
                    ),
                    Type::Bool,
                    span,
                );
                total_cap = make_if(
                    fits,
                    make_bin(
                        BinaryOp::Add,
                        total_cap.clone(),
                        next_b.expr,
                        Type::I64,
                        span,
                    ),
                    total_cap,
                    Type::I64,
                    span,
                );
            }

            let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
            let with_cap = fusion_law::make_builtin_call(
                Builtin::VecWithCapacity,
                vec![elem_ty],
                vec![Type::I64],
                vec_ty,
                vec![total_cap],
                span,
            );
            let mut out_binding = bindings.remove(idx);
            out_binding.1 = with_cap;
            let insert_pos = first_loop - 1;
            bindings.insert(insert_pos, out_binding);

            if single_exact_safe && no_later_pushes {
                let loop_pos = loop_indices[0];
                upgrade_vec_push_within(&mut bindings[loop_pos].1, out_id, self.module);
            }

            changed = true;
            idx = scan;
        }
        changed
    }

    /// PS20 (FP-G01): statically devirtualizes non-escaping `Seq.__state` / `Seq.__state_mut`
    /// pipelines into stack-allocated state variables with direct step calls, eliminating heap
    /// Runs `devirtualize_seq_pipelines` and `rewrite` in a bounded fixpoint loop so multi-stage
    /// `Seq` pipelines (4+ stages) collapse within a single simplification round without adding
    /// passes to functions that contain no `Seq` pipelines.
    fn run_seq_devirt_fixpoint(&mut self, mut body: TypedExpr, state: &mut FnState) -> TypedExpr {
        const MAX_SEQ_DEVIRT_PASSES: usize = 8;
        for _ in 0..MAX_SEQ_DEVIRT_PASSES {
            let prev_changed = state.changed;
            state.changed = false;
            body = self.devirtualize_seq_pipelines(body, state);
            if !state.changed {
                state.changed = prev_changed;
                break;
            }
            state.changed = true;
            if state.budget_exhausted {
                break;
            }
            let remaining = state.max_added_nodes.saturating_sub(state.added_nodes);
            let mut sub = FnState::new(state.mutated.clone(), remaining, true);
            body = self.rewrite(body, &mut sub);
            state.added_nodes = state.added_nodes.saturating_add(sub.added_nodes);
            state.budget_exhausted |= sub.budget_exhausted;
        }
        body
    }

    /// Rewrites non-escaping `Seq.__state_mut` / `Seq.__state` (Copy state) pipelines into stack
    /// variables with direct step calls, eliminating heap boxes and indirect closure dispatch.
    fn devirtualize_seq_pipelines(
        &mut self,
        mut expr: TypedExpr,
        state: &mut FnState,
    ) -> TypedExpr {
        self.devirtualize_seq_in_place(&mut expr, state);
        expr
    }

    fn devirtualize_seq_in_place(&mut self, expr: &mut TypedExpr, state: &mut FnState) {
        if let TypedExprKind::Block { bindings, result } = &mut expr.kind {
            let taken = std::mem::take(bindings);
            let mut flat: Vec<(Local, TypedExpr)> = Vec::with_capacity(taken.len());
            for (local, mut init) in taken {
                self.devirtualize_seq_in_place(&mut init, state);
                self.push_flattened_seq_binding(&mut flat, local, init, state);
            }
            self.devirtualize_seq_in_place(result, state);
            // Flatten a tail `Block` result into the enclosing `Block` when `flat` contains
            // `Seq` producers or the tail block produces a `Seq`. Evaluation order and LIFO drop
            // order are identical for `{ a; { b; r } }` and `{ a; b; r }`.
            if flat
                .iter()
                .any(|(_, e)| seq_state_call_kind(e, self.module).is_some())
                || (matches!(result.kind, TypedExprKind::Block { .. })
                    && block_tail_is_seq_state(result, self.module))
            {
                while let TypedExprKind::Block { .. } = &result.kind {
                    let r_span = result.span;
                    let TypedExprKind::Block {
                        bindings: tail_bindings,
                        result: tail_result,
                    } = std::mem::replace(
                        result.as_mut(),
                        TypedExpr {
                            kind: TypedExprKind::Unit,
                            ty: Type::Unit,
                            span: r_span,
                        },
                    )
                    .kind
                    else {
                        unreachable!();
                    };
                    for (local, init) in tail_bindings {
                        self.push_flattened_seq_binding(&mut flat, local, init, state);
                    }
                    **result = *tail_result;
                    state.changed = true;
                }
            }
            self.sink_seq_producers_into_consumer_blocks(&mut flat, result, state);
            self.merge_seq_aliases(&mut flat, result, state);
            self.scalar_replace_plain_records(&mut flat, result, state);
            self.devirtualize_seq_bindings(&mut flat, result, state);
            *bindings = flat;
            return;
        }
        visit_expr_children_mut(expr, &mut |child| {
            self.devirtualize_seq_in_place(child, state);
        });
    }

    /// Sinks `Seq` producer bindings (and their pure hint/setup bindings) into a following
    /// consumer statement `Block` (such as a `for v in seq do ...` loop) when the `Seq` is only
    /// used inside that block and intervening bindings are pure. This preserves the exact drop
    /// point (end of the consumer block) while making the producer and loop siblings.
    fn sink_seq_producers_into_consumer_blocks(
        &mut self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &TypedExpr,
        state: &mut FnState,
    ) {
        let mut j = 0;
        while j < bindings.len() {
            if !matches!(bindings[j].1.kind, TypedExprKind::Block { .. }) {
                j += 1;
                continue;
            }
            let mut target_has_seq = matches!(
                &bindings[j].1.kind,
                TypedExprKind::Block { bindings: inner_bs, .. }
                    if inner_bs.iter().any(|(_, e)| seq_state_call_kind(e, self.module).is_some())
            );
            let mut sunk_any = false;
            let mut k = j;
            while k > 0 {
                k -= 1;
                let (ref cand_local, ref cand_init) = bindings[k];
                if cand_local.mutable {
                    continue;
                }
                let is_seq_producer = seq_state_call_kind(cand_init, self.module).is_some();
                let is_sinkable =
                    is_seq_producer || (target_has_seq && is_pure_seq_setup_expr(cand_init, state));
                if !is_sinkable {
                    continue;
                }
                let types = self.module.types();
                if cand_local.ty.needs_drop(&types) {
                    if bindings[j].0.ty.carries_loans(&types) {
                        continue;
                    }
                    if cand_local.ty.drops_some(&types, |p| {
                        p.has_user_drop(&types) || matches!(p, Type::Shared(..))
                    }) && (j + 1 < bindings.len() || !matches!(result.kind, TypedExprKind::Unit))
                    {
                        continue;
                    }
                }
                let cand_id = cand_local.id;
                let used_in_target = expr_mentions_local(&bindings[j].1, cand_id);
                if !used_in_target {
                    continue;
                }
                let used_elsewhere = bindings[k + 1..j]
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, cand_id))
                    || bindings[j + 1..]
                        .iter()
                        .any(|(_, e)| expr_mentions_local(e, cand_id))
                    || expr_mentions_local(result, cand_id);
                if used_elsewhere {
                    continue;
                }
                // Every intervening binding between `k` and `j` must be pure and drop-free so
                // moving `k` past it cannot reorder effects or drops.
                let intervening_safe = bindings[k + 1..j].iter().all(|(l, e)| {
                    !l.ty.drop_runs_code(&types) && self.is_pure_binding_init(e, state)
                });
                if !intervening_safe {
                    continue;
                }
                let item = bindings.remove(k);
                j -= 1;
                let TypedExprKind::Block {
                    bindings: inner_bs, ..
                } = &mut bindings[j].1.kind
                else {
                    unreachable!();
                };
                inner_bs.insert(0, item);
                if is_seq_producer {
                    target_has_seq = true;
                }
                state.changed = true;
                sunk_any = true;
            }
            if sunk_any {
                self.devirtualize_seq_in_place(&mut bindings[j].1, state);
            }
            j += 1;
        }
    }

    fn push_flattened_seq_binding(
        &self,
        out: &mut Vec<(Local, TypedExpr)>,
        local: Local,
        init: TypedExpr,
        state: &mut FnState,
    ) {
        let types = self.types();
        if let TypedExprKind::Block { bindings, result } = init.kind {
            let is_seq_tail = seq_state_call_kind(&result, self.module).is_some()
                || matches!(result.kind, TypedExprKind::Record(_));
            if is_seq_tail && !bindings.is_empty() {
                let safe = bindings.iter().enumerate().all(|(idx, (b_local, b_init))| {
                    if !b_local.ty.needs_drop(&types) {
                        return true;
                    }
                    let used_later = bindings[idx + 1..]
                        .iter()
                        .any(|(_, e)| expr_mentions_local(e, b_local.id))
                        || expr_mentions_local(&result, b_local.id);
                    used_later
                        && !b_local.mutable
                        && (seq_state_call_kind(b_init, self.module).is_some()
                            || matches!(
                                b_init.kind,
                                TypedExprKind::Closure(..)
                                    | TypedExprKind::Function(_)
                                    | TypedExprKind::Record(_)
                            ))
                });
                if safe {
                    state.changed = true;
                    for (b_local, b_init) in bindings {
                        self.push_flattened_seq_binding(out, b_local, b_init, state);
                    }
                    out.push((local, *result));
                    return;
                }
            }
            out.push((
                local,
                TypedExpr {
                    kind: TypedExprKind::Block { bindings, result },
                    ty: init.ty,
                    span: init.span,
                },
            ));
            return;
        }
        out.push((local, init));
    }

    /// Merges single-move `Seq` aliases (`let s = Seq.__state[_mut](...); ... s.hint ...; let mut cur = s`)
    /// so `s` is used directly by the consuming loop without losing `.hint` reads.
    fn merge_seq_aliases(
        &mut self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &mut TypedExpr,
        state: &mut FnState,
    ) {
        let mut i = 0;
        while i < bindings.len() {
            if seq_state_call_kind(&bindings[i].1, self.module).is_none() {
                i += 1;
                continue;
            }
            let s_id = bindings[i].0.id;
            let mut move_pos: Option<usize> = None;
            let mut ok = true;
            let mut has_hint_read = false;
            for (j, (_, init)) in bindings.iter().enumerate().skip(i + 1) {
                if matches!(init.kind, TypedExprKind::Local(id) if id == s_id) {
                    if move_pos.is_some() {
                        ok = false;
                        break;
                    }
                    move_pos = Some(j);
                } else if move_pos.is_none() {
                    if expr_mentions_local(init, s_id) {
                        if !only_field_reads_of_local(init, s_id, 2) {
                            ok = false;
                            break;
                        }
                        has_hint_read = true;
                    }
                } else if expr_mentions_local(init, s_id) {
                    ok = false;
                    break;
                }
            }
            if ok && expr_mentions_local(result, s_id) {
                ok = false;
            }
            let Some(j) = move_pos.filter(|_| ok) else {
                i += 1;
                continue;
            };
            let dst_local = bindings[j].0.clone();
            let dst_id = dst_local.id;
            if dst_local.mutable {
                bindings[i].0.mutable = true;
                state.mutated.insert(s_id);
            }
            if has_hint_read {
                let TypedExprKind::Call(_, args) =
                    &mut unwrap_empty_block_mut(&mut bindings[i].1).kind
                else {
                    unreachable!();
                };
                if !is_pure_seq_setup_expr(&args[3], state) {
                    i += 1;
                    continue;
                }
                let hint_span = args[3].span;
                let hint_id = self.fresh_local_id();
                let hint_local = Local {
                    id: hint_id,
                    name: format!("$seq_hint_{hint_id}"),
                    ty: Type::I64,
                    mutable: false,
                    span: hint_span,
                    provenance: Provenance::Generated,
                };
                let hint_ref = TypedExpr {
                    kind: TypedExprKind::Local(hint_id),
                    ty: Type::I64,
                    span: hint_span,
                };
                let orig_hint = std::mem::replace(&mut args[3], hint_ref);
                for (_, init) in &mut bindings[i + 1..j] {
                    replace_local_field_with_local(init, s_id, 2, hint_id);
                }
                bindings.insert(i, (hint_local, orig_hint));
                let s_new_pos = i + 1;
                let j_new = j + 1;
                bindings.remove(j_new);
                for (_, init) in &mut bindings[j_new..] {
                    rename_local_in_expr(init, dst_id, s_id);
                }
                rename_local_in_expr(result, dst_id, s_id);
                state.changed = true;
                i = s_new_pos;
                continue;
            }
            bindings.remove(j);
            for (_, init) in &mut bindings[j..] {
                rename_local_in_expr(init, dst_id, s_id);
            }
            rename_local_in_expr(result, dst_id, s_id);
            state.changed = true;
        }
    }

    /// Scalar-replaces non-escaping plain records (such as `Seq.TakeState`) whose fields are only
    /// accessed individually, exposing nested `Seq` fields for devirtualization.
    fn scalar_replace_plain_records(
        &mut self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &mut TypedExpr,
        state: &mut FnState,
    ) {
        let mut seq_locals: BTreeSet<usize> = BTreeSet::new();
        let mut i = 0;
        while i < bindings.len() {
            if seq_state_call_kind(&bindings[i].1, self.module).is_some() {
                seq_locals.insert(bindings[i].0.id);
                i += 1;
                continue;
            }
            let rec_id = bindings[i].0.id;
            let rec_mut = bindings[i].0.mutable;
            let rec_ty = bindings[i].0.ty.clone();
            let eligible = {
                let types = self.module.types();
                !rec_ty.has_user_drop(&types)
                    && matches!(
                        &bindings[i].1.kind,
                        TypedExprKind::Record(fields)
                            if !fields.is_empty()
                                && fields.len() <= 4
                                && fields.iter().filter(|(_, e)| e.ty.needs_drop(&types)).count() <= 1
                                && fields.iter().any(|(_, e)| {
                                    matches!(e.kind, TypedExprKind::Local(id) if seq_locals.contains(&id))
                                        || seq_state_call_kind(e, self.module).is_some()
                                })
                    )
                    && bindings[i + 1..]
                        .iter()
                        .all(|(_, e)| only_any_field_access_of_local(e, rec_id))
                    && only_any_field_access_of_local(result, rec_id)
            };
            if !eligible {
                i += 1;
                continue;
            }
            let (_, init) = bindings.remove(i);
            let TypedExprKind::Record(fields) = init.kind else {
                unreachable!();
            };
            let mut field_locals: BTreeMap<usize, usize> = BTreeMap::new();
            let mut inserted = Vec::with_capacity(fields.len());
            for (field_idx, field_expr) in fields {
                let fid = self.fresh_local_id();
                field_locals.insert(field_idx, fid);
                if rec_mut {
                    state.mutated.insert(fid);
                }
                let flocal = Local {
                    id: fid,
                    name: format!("$srf_{fid}"),
                    ty: field_expr.ty.clone(),
                    mutable: rec_mut,
                    span: field_expr.span,
                    provenance: Provenance::Generated,
                };
                inserted.push((flocal, field_expr));
            }
            for (_, e) in &mut bindings[i..] {
                replace_record_fields_with_locals(e, rec_id, &field_locals);
            }
            replace_record_fields_with_locals(result, rec_id, &field_locals);
            let count = inserted.len();
            for (offset, item) in inserted.into_iter().enumerate() {
                bindings.insert(i + offset, item);
            }
            state.changed = true;
            i += count;
        }
    }

    /// Rewrites non-escaping `Seq.__state_mut` / `Seq.__state` (Copy state) locals into stack
    /// variables with direct step calls.
    fn devirtualize_seq_bindings(
        &mut self,
        bindings: &mut Vec<(Local, TypedExpr)>,
        result: &mut TypedExpr,
        state: &mut FnState,
    ) {
        let mut i = 0;
        while i < bindings.len() {
            let Some(in_place) = seq_state_call_kind(&bindings[i].1, self.module) else {
                i += 1;
                continue;
            };
            let s_id = bindings[i].0.id;
            let state_is_copy = {
                let types = self.module.types();
                match &unwrap_empty_block(&bindings[i].1).kind {
                    TypedExprKind::Call(_, args) if args.len() == 4 => args[2].ty.is_copy(&types),
                    _ => false,
                }
            };
            if !in_place && !state_is_copy {
                i += 1;
                continue;
            }
            let mut usage = SeqUsage::default();
            for (_, init) in &bindings[i + 1..] {
                check_seq_uses(init, s_id, self.module, &mut usage);
            }
            check_seq_uses(result, s_id, self.module, &mut usage);
            if usage.escaped || usage.step_calls == 0 || usage.hint_after_step {
                i += 1;
                continue;
            }
            let (_, mut init) = bindings.remove(i);
            let span = init.span;
            while let TypedExprKind::Block {
                bindings: inner_bs,
                result: inner_res,
            } = init.kind
            {
                if inner_bs.is_empty() {
                    init = *inner_res;
                } else {
                    init = TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings: inner_bs,
                            result: inner_res,
                        },
                        ty: init.ty,
                        span: init.span,
                    };
                    break;
                }
            }
            let TypedExprKind::Call(_, mut args) = init.kind else {
                unreachable!();
            };
            let hint_expr = args.pop().unwrap();
            let st_expr = args.pop().unwrap();
            let env_expr = args.pop().unwrap();
            let step_expr = args.pop().unwrap();

            let step_id = self.fresh_local_id();
            let env_id = self.fresh_local_id();
            let st_id = self.fresh_local_id();
            let hint_id = self.fresh_local_id();

            let step_ty = step_expr.ty.clone();
            let env_ty = env_expr.ty.clone();
            let st_ty = st_expr.ty.clone();

            let step_local = Local {
                id: step_id,
                name: format!("$seq_step_{step_id}"),
                ty: step_ty.clone(),
                mutable: false,
                span: step_expr.span,
                provenance: Provenance::Generated,
            };
            let env_local = Local {
                id: env_id,
                name: format!("$seq_env_{env_id}"),
                ty: env_ty.clone(),
                mutable: false,
                span: env_expr.span,
                provenance: Provenance::Generated,
            };
            let st_local = Local {
                id: st_id,
                name: format!("$seq_st_{st_id}"),
                ty: st_ty.clone(),
                mutable: true,
                span: st_expr.span,
                provenance: Provenance::Generated,
            };
            let hint_local = Local {
                id: hint_id,
                name: format!("$seq_hint_{hint_id}"),
                ty: Type::I64,
                mutable: false,
                span: hint_expr.span,
                provenance: Provenance::Generated,
            };

            let spec = SeqDevirtSpec {
                s_id,
                in_place,
                step_id,
                step_ty,
                env_id,
                env_ty,
                st_id,
                st_ty,
                hint_id,
                span,
            };
            for (_, e) in &mut bindings[i..] {
                self.rewrite_devirt_seq_expr(e, &spec);
            }
            self.rewrite_devirt_seq_expr(result, &spec);

            bindings.insert(i, (step_local, step_expr));
            bindings.insert(i + 1, (env_local, env_expr));
            bindings.insert(i + 2, (st_local, st_expr));
            bindings.insert(i + 3, (hint_local, hint_expr));
            state.mutated.insert(st_id);
            state.changed = true;
            i += 4;
        }
    }

    fn build_devirt_step_expr(&mut self, spec: &SeqDevirtSpec, maybe_item_ty: &Type) -> TypedExpr {
        let span = spec.span;
        let step_ref = TypedExpr {
            kind: TypedExprKind::Local(spec.step_id),
            ty: spec.step_ty.clone(),
            span,
        };
        let env_ref = TypedExpr {
            kind: TypedExprKind::Borrow(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Local(spec.env_id),
                    ty: spec.env_ty.clone(),
                    span,
                }),
                false,
            ),
            ty: Type::Reference(Box::new(spec.env_ty.clone()), false),
            span,
        };
        if spec.in_place {
            let st_mut = TypedExpr {
                kind: TypedExprKind::Borrow(
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Local(spec.st_id),
                        ty: spec.st_ty.clone(),
                        span,
                    }),
                    true,
                ),
                ty: Type::Reference(Box::new(spec.st_ty.clone()), true),
                span,
            };
            return TypedExpr {
                kind: TypedExprKind::Call(Box::new(step_ref), vec![env_ref, st_mut]),
                ty: maybe_item_ty.clone(),
                span,
            };
        }
        // Copy-state `Seq.__state`: call `step (&env) state -> Maybe<(item, next_state)>`, update
        // `st_id = next_state` on `Some`, and return `Maybe<item>`.
        let st_val = TypedExpr {
            kind: TypedExprKind::Local(spec.st_id),
            ty: spec.st_ty.clone(),
            span,
        };
        let step_ret_ty = spec.step_ty.after_arguments(2);
        let call_expr = TypedExpr {
            kind: TypedExprKind::Call(Box::new(step_ref), vec![env_ref, st_val]),
            ty: step_ret_ty.clone(),
            span,
        };
        let Type::Union(maybe_union_id, maybe_args) = maybe_item_ty else {
            unreachable!("Seq step returns Maybe");
        };
        let item_ty = maybe_args[0].clone();
        let pair_ty = Type::Tuple(vec![item_ty.clone(), spec.st_ty.clone()]);
        let m_id = self.fresh_local_id();
        let m_local = Local {
            id: m_id,
            name: format!("$seq_step_res_{m_id}"),
            ty: step_ret_ty.clone(),
            mutable: false,
            span,
            provenance: Provenance::Generated,
        };
        let m_expr = TypedExpr {
            kind: TypedExprKind::Local(m_id),
            ty: step_ret_ty.clone(),
            span,
        };
        let pair_id = self.fresh_local_id();
        let pair_local = Local {
            id: pair_id,
            name: format!("$seq_pair_{pair_id}"),
            ty: pair_ty.clone(),
            mutable: false,
            span,
            provenance: Provenance::Generated,
        };
        let pair_expr = TypedExpr {
            kind: TypedExprKind::Local(pair_id),
            ty: pair_ty.clone(),
            span,
        };
        let assign_id = self.fresh_local_id();
        let assign_local = Local {
            id: assign_id,
            name: format!("$seq_upd_{assign_id}"),
            ty: Type::Unit,
            mutable: false,
            span,
            provenance: Provenance::Generated,
        };
        let update_st = TypedExpr {
            kind: TypedExprKind::Assign(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Local(spec.st_id),
                    ty: spec.st_ty.clone(),
                    span,
                }),
                Box::new(TypedExpr {
                    kind: TypedExprKind::Field(Box::new(pair_expr.clone()), 1),
                    ty: spec.st_ty.clone(),
                    span,
                }),
            ),
            ty: Type::Unit,
            span,
        };
        let some_item = TypedExpr {
            kind: TypedExprKind::Construct {
                union_id: *maybe_union_id,
                case_id: 1,
                payload: Some(Box::new(TypedExpr {
                    kind: TypedExprKind::Field(Box::new(pair_expr), 0),
                    ty: item_ty,
                    span,
                })),
            },
            ty: maybe_item_ty.clone(),
            span,
        };
        let make_tag_test = |target: TypedExpr, tag: u128| TypedExpr {
            kind: TypedExprKind::Binary(
                BinaryOp::Equal,
                Box::new(TypedExpr {
                    kind: TypedExprKind::UnionTag(Box::new(target)),
                    ty: Type::I32,
                    span,
                }),
                Box::new(TypedExpr {
                    kind: TypedExprKind::Int(tag),
                    ty: Type::I32,
                    span,
                }),
            ),
            ty: Type::Bool,
            span,
        };
        let some_arm = TypedMatchArm {
            alternatives: vec![crate::check::PatternAlternative {
                steps: vec![PatternStep::Test(make_tag_test(m_expr.clone(), 1))],
                bindings: vec![(
                    pair_local,
                    TypedExpr {
                        kind: TypedExprKind::UnionPayload {
                            value: Box::new(m_expr.clone()),
                            case_id: 1,
                        },
                        ty: pair_ty,
                        span,
                    },
                )],
                consumes_subject: false,
            }],
            guard: None,
            body: TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(assign_local, update_st)],
                    result: Box::new(some_item),
                },
                ty: maybe_item_ty.clone(),
                span,
            },
            borrowed: BTreeSet::new(),
        };
        let none_arm = TypedMatchArm {
            alternatives: vec![crate::check::PatternAlternative {
                steps: vec![PatternStep::Test(make_tag_test(m_expr, 0))],
                bindings: Vec::new(),
                consumes_subject: false,
            }],
            guard: None,
            body: TypedExpr {
                kind: TypedExprKind::Construct {
                    union_id: *maybe_union_id,
                    case_id: 0,
                    payload: None,
                },
                ty: maybe_item_ty.clone(),
                span,
            },
            borrowed: BTreeSet::new(),
        };
        TypedExpr {
            kind: TypedExprKind::Match(Box::new(TypedMatch {
                local: m_local,
                value: Box::new(call_expr),
                arms: vec![some_arm, none_arm],
                from_let: false,
            })),
            ty: maybe_item_ty.clone(),
            span,
        }
    }

    fn rewrite_devirt_seq_expr(&mut self, expr: &mut TypedExpr, spec: &SeqDevirtSpec) {
        if let TypedExprKind::Field(base, 2) = &expr.kind
            && matches!(base.kind, TypedExprKind::Local(id) if id == spec.s_id)
        {
            expr.kind = TypedExprKind::Local(spec.hint_id);
            return;
        }
        if is_seq_next_mut_call(expr, spec.s_id, self.module) {
            let maybe_ty = expr.ty.clone();
            *expr = self.build_devirt_step_expr(spec, &maybe_ty);
            return;
        }
        if let TypedExprKind::Match(m) = &mut expr.kind
            && let Some(next_ids) = match_seq_next_shape(m, spec.s_id, self.module)
        {
            let Type::Tuple(tuple_elems) = &m.local.ty else {
                unreachable!();
            };
            let maybe_ty = tuple_elems[1].clone();
            let m_id = m.local.id;
            m.local.ty = maybe_ty.clone();
            *m.value = self.build_devirt_step_expr(spec, &maybe_ty);
            for (arm, next_id) in m.arms.iter_mut().zip(next_ids) {
                arm.borrowed.remove(&next_id);
                for alt in &mut arm.alternatives {
                    alt.bindings.retain(|(b, _)| b.id != next_id);
                    for step in &mut alt.steps {
                        replace_tuple_elem1_with_local(step.expression_mut(), m_id, &maybe_ty);
                    }
                    for (_, b_expr) in &mut alt.bindings {
                        replace_tuple_elem1_with_local(b_expr, m_id, &maybe_ty);
                    }
                }
                strip_seq_advance_assign(&mut arm.body, spec.s_id, next_id);
                if let Some(guard) = &mut arm.guard {
                    self.rewrite_devirt_seq_expr(guard, spec);
                }
                self.rewrite_devirt_seq_expr(&mut arm.body, spec);
            }
            return;
        }
        visit_expr_children_mut(expr, &mut |child| {
            self.rewrite_devirt_seq_expr(child, spec);
        });
    }
}

struct SeqDevirtSpec {
    s_id: usize,
    in_place: bool,
    step_id: usize,
    step_ty: Type,
    env_id: usize,
    env_ty: Type,
    st_id: usize,
    st_ty: Type,
    hint_id: usize,
    span: Span,
}

#[derive(Default)]
struct SeqUsage {
    step_calls: usize,
    hint_after_step: bool,
    escaped: bool,
}

fn unwrap_empty_block_mut(mut expr: &mut TypedExpr) -> &mut TypedExpr {
    loop {
        let is_empty_block = matches!(
            &expr.kind,
            TypedExprKind::Block { bindings, .. } if bindings.is_empty()
        );
        if !is_empty_block {
            return expr;
        }
        let TypedExprKind::Block { result, .. } = &mut expr.kind else {
            unreachable!();
        };
        expr = result;
    }
}

fn block_tail_is_seq_state(expr: &TypedExpr, module: &CheckedModule) -> bool {
    let mut cur = unwrap_empty_block(expr);
    while let TypedExprKind::Block { result, .. } = &cur.kind {
        cur = unwrap_empty_block(result);
    }
    seq_state_call_kind(cur, module).is_some()
}

fn is_pure_seq_setup_expr(expr: &TypedExpr, state: &FnState) -> bool {
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::Function(_) => true,
        TypedExprKind::Local(id) => !state.mutated.contains(id),
        TypedExprKind::Closure(_, caps) => caps.iter().all(|c| is_pure_seq_setup_expr(c, state)),
        TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Length(inner)
        | TypedExprKind::Cast(inner) => is_pure_seq_setup_expr(inner, state),
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            is_pure_seq_setup_expr(condition, state)
                && is_pure_seq_setup_expr(then_branch, state)
                && is_pure_seq_setup_expr(else_branch, state)
        }
        TypedExprKind::Binary(
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual
            | BinaryOp::And
            | BinaryOp::Or,
            lhs,
            rhs,
        ) => is_pure_seq_setup_expr(lhs, state) && is_pure_seq_setup_expr(rhs, state),
        TypedExprKind::Unary(UnaryOp::Not, inner) => is_pure_seq_setup_expr(inner, state),
        _ => false,
    }
}

fn seq_state_call_kind(expr: &TypedExpr, module: &CheckedModule) -> Option<bool> {
    let (builtin, _, args) = match_builtin_call(expr, module)?;
    if args.len() != 4 {
        return None;
    }
    match builtin {
        Builtin::SeqState => Some(false),
        Builtin::SeqStateMut => Some(true),
        _ => None,
    }
}

fn is_seq_next_mut_call(expr: &TypedExpr, s_id: usize, module: &CheckedModule) -> bool {
    let Some((Builtin::SeqNextMut, _, args)) = match_builtin_call(expr, module) else {
        return false;
    };
    args.len() == 1
        && (matches!(&args[0].kind, TypedExprKind::Local(id) if *id == s_id)
            || matches!(
                &args[0].kind,
                TypedExprKind::Borrow(inner, true)
                    | TypedExprKind::BorrowOperand(inner)
                    | TypedExprKind::ReferenceOperand(inner)
                    if matches!(inner.kind, TypedExprKind::Local(id) if id == s_id)
            ))
}

/// Checks if `m` is `match Seq.next s with | (next, Some ..) -> { let _ = (s = next); ... } | (next, None) -> { let _ = (s = next); ... }`.
fn match_seq_next_shape(m: &TypedMatch, s_id: usize, module: &CheckedModule) -> Option<Vec<usize>> {
    let (Builtin::SeqNext, _, args) = match_builtin_call(&m.value, module)? else {
        return None;
    };
    if args.len() != 1 || !matches!(args[0].kind, TypedExprKind::Local(id) if id == s_id) {
        return None;
    }
    if m.arms.len() != 2 {
        return None;
    }
    let m_id = m.local.id;
    let mut next_ids = Vec::with_capacity(2);
    for arm in &m.arms {
        if arm.guard.is_some() || arm.alternatives.len() != 1 {
            return None;
        }
        let alt = &arm.alternatives[0];
        let mut found_next: Option<usize> = None;
        for (binding, b_expr) in &alt.bindings {
            if let TypedExprKind::Field(base, 0) = &b_expr.kind
                && matches!(base.kind, TypedExprKind::Local(id) if id == m_id)
            {
                if found_next.is_some() {
                    return None;
                }
                found_next = Some(binding.id);
            }
        }
        let next_id = found_next?;
        if !body_starts_with_seq_advance(&arm.body, s_id, next_id) {
            return None;
        }
        next_ids.push(next_id);
    }
    Some(next_ids)
}

fn body_starts_with_seq_advance(body: &TypedExpr, s_id: usize, next_id: usize) -> bool {
    let TypedExprKind::Block { bindings, result } = &body.kind else {
        return false;
    };
    let Some((_, first_init)) = bindings.first() else {
        return false;
    };
    let is_assign = matches!(
        &first_init.kind,
        TypedExprKind::Assign(place, value)
            if matches!(place.kind, TypedExprKind::Local(id) if id == s_id)
                && matches!(value.kind, TypedExprKind::Local(id) if id == next_id)
    );
    if !is_assign {
        return false;
    }
    let rest_uses_next = bindings[1..]
        .iter()
        .any(|(_, e)| expr_mentions_local(e, next_id))
        || expr_mentions_local(result, next_id);
    !rest_uses_next
}

fn strip_seq_advance_assign(body: &mut TypedExpr, s_id: usize, next_id: usize) {
    if let TypedExprKind::Block { bindings, .. } = &mut body.kind
        && let Some((_, first_init)) = bindings.first()
        && matches!(
            &first_init.kind,
            TypedExprKind::Assign(place, value)
                if matches!(place.kind, TypedExprKind::Local(id) if id == s_id)
                    && matches!(value.kind, TypedExprKind::Local(id) if id == next_id)
        )
    {
        bindings.remove(0);
    }
}

fn replace_tuple_elem1_with_local(expr: &mut TypedExpr, m_id: usize, maybe_ty: &Type) {
    if let TypedExprKind::Field(base, 1) = &expr.kind
        && matches!(base.kind, TypedExprKind::Local(id) if id == m_id)
    {
        expr.kind = TypedExprKind::Local(m_id);
        expr.ty = maybe_ty.clone();
        return;
    }
    visit_expr_children_mut(expr, &mut |child| {
        replace_tuple_elem1_with_local(child, m_id, maybe_ty);
    });
}

fn check_seq_uses(expr: &TypedExpr, s_id: usize, module: &CheckedModule, usage: &mut SeqUsage) {
    if usage.escaped {
        return;
    }
    if let TypedExprKind::Field(base, 2) = &expr.kind
        && matches!(base.kind, TypedExprKind::Local(id) if id == s_id)
    {
        if usage.step_calls > 0 {
            usage.hint_after_step = true;
        }
        return;
    }
    if is_seq_next_mut_call(expr, s_id, module) {
        usage.step_calls += 1;
        return;
    }
    if let TypedExprKind::Match(m) = &expr.kind
        && let Some(next_ids) = match_seq_next_shape(m, s_id, module)
    {
        usage.step_calls += 1;
        for (arm, next_id) in m.arms.iter().zip(next_ids) {
            if let TypedExprKind::Block { bindings, result } = &arm.body.kind {
                let start = usize::from(bindings.first().is_some_and(|(_, e)| {
                    matches!(
                        &e.kind,
                        TypedExprKind::Assign(p, v)
                            if matches!(p.kind, TypedExprKind::Local(id) if id == s_id)
                                && matches!(v.kind, TypedExprKind::Local(id) if id == next_id)
                    )
                }));
                for (_, init) in &bindings[start..] {
                    check_seq_uses(init, s_id, module, usage);
                }
                check_seq_uses(result, s_id, module, usage);
            }
        }
        return;
    }
    if matches!(expr.kind, TypedExprKind::Local(id) if id == s_id) {
        usage.escaped = true;
        return;
    }
    if let TypedExprKind::Lambda(lam) = &expr.kind
        && lam.captures.iter().any(|c| c.id == s_id)
    {
        usage.escaped = true;
        return;
    }
    if let TypedExprKind::While { condition, body } = &expr.kind {
        let before = usage.step_calls;
        check_seq_uses(condition, s_id, module, usage);
        check_seq_uses(body, s_id, module, usage);
        if usage.step_calls > before && expr_reads_local_field(body, s_id, 2) {
            usage.hint_after_step = true;
        }
        return;
    }
    for child in expr.children() {
        check_seq_uses(child, s_id, module, usage);
    }
}

fn expr_reads_local_field(expr: &TypedExpr, target: usize, field_idx: usize) -> bool {
    if let TypedExprKind::Field(base, idx) = &expr.kind
        && *idx == field_idx
        && matches!(base.kind, TypedExprKind::Local(id) if id == target)
    {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| expr_reads_local_field(c, target, field_idx))
}

fn only_field_reads_of_local(expr: &TypedExpr, target: usize, field_idx: usize) -> bool {
    if let TypedExprKind::Field(base, idx) = &expr.kind
        && *idx == field_idx
        && matches!(base.kind, TypedExprKind::Local(id) if id == target)
    {
        return true;
    }
    if matches!(expr.kind, TypedExprKind::Local(id) if id == target) {
        return false;
    }
    if let TypedExprKind::Lambda(lam) = &expr.kind
        && lam.captures.iter().any(|c| c.id == target)
    {
        return false;
    }
    expr.children()
        .into_iter()
        .all(|c| only_field_reads_of_local(c, target, field_idx))
}

fn only_any_field_access_of_local(expr: &TypedExpr, target: usize) -> bool {
    if let TypedExprKind::Field(base, _) = &expr.kind
        && matches!(base.kind, TypedExprKind::Local(id) if id == target)
    {
        return true;
    }
    if matches!(expr.kind, TypedExprKind::Local(id) if id == target) {
        return false;
    }
    if let TypedExprKind::Lambda(lam) = &expr.kind
        && lam.captures.iter().any(|c| c.id == target)
    {
        return false;
    }
    expr.children()
        .into_iter()
        .all(|c| only_any_field_access_of_local(c, target))
}

fn replace_local_field_with_local(
    expr: &mut TypedExpr,
    target: usize,
    field_idx: usize,
    replacement: usize,
) {
    if let TypedExprKind::Field(base, idx) = &expr.kind
        && *idx == field_idx
        && matches!(base.kind, TypedExprKind::Local(id) if id == target)
    {
        expr.kind = TypedExprKind::Local(replacement);
        return;
    }
    visit_expr_children_mut(expr, &mut |child| {
        replace_local_field_with_local(child, target, field_idx, replacement);
    });
}

fn replace_record_fields_with_locals(
    expr: &mut TypedExpr,
    target: usize,
    field_locals: &BTreeMap<usize, usize>,
) {
    if let TypedExprKind::Field(base, idx) = &expr.kind
        && matches!(base.kind, TypedExprKind::Local(id) if id == target)
        && let Some(&replacement) = field_locals.get(idx)
    {
        expr.kind = TypedExprKind::Local(replacement);
        return;
    }
    visit_expr_children_mut(expr, &mut |child| {
        replace_record_fields_with_locals(child, target, field_locals);
    });
}

fn rename_local_in_expr(expr: &mut TypedExpr, from: usize, to: usize) {
    if let TypedExprKind::Local(id) = &mut expr.kind
        && *id == from
    {
        *id = to;
        return;
    }
    if let TypedExprKind::Lambda(lam) = &mut expr.kind {
        for cap in &mut lam.captures {
            if cap.id == from {
                cap.id = to;
            }
        }
    }
    visit_expr_children_mut(expr, &mut |child| {
        rename_local_in_expr(child, from, to);
    });
}

fn visit_expr_children_mut(expr: &mut TypedExpr, f: &mut impl FnMut(&mut TypedExpr)) {
    match &mut expr.kind {
        TypedExprKind::Block { bindings, result } => {
            for (_, init) in bindings {
                f(init);
            }
            f(result);
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            f(condition);
            f(then_branch);
            f(else_branch);
        }
        TypedExprKind::While { condition, body } => {
            f(condition);
            f(body);
        }
        TypedExprKind::ForRange(fr) => {
            f(&mut fr.start);
            f(&mut fr.step);
            f(&mut fr.finish);
            f(&mut fr.body);
        }
        TypedExprKind::ForEach(fe) => {
            f(&mut fe.source);
            f(&mut fe.body);
        }
        TypedExprKind::Match(m) => {
            f(&mut m.value);
            for arm in &mut m.arms {
                for alt in &mut arm.alternatives {
                    for step in &mut alt.steps {
                        f(step.expression_mut());
                    }
                    for (_, b_expr) in &mut alt.bindings {
                        f(b_expr);
                    }
                }
                if let Some(guard) = &mut arm.guard {
                    f(guard);
                }
                f(&mut arm.body);
            }
        }
        TypedExprKind::Call(callee, args) => {
            f(callee);
            for arg in args {
                f(arg);
            }
        }
        TypedExprKind::HostCall(_, args)
        | TypedExprKind::Closure(_, args)
        | TypedExprKind::Parallel(_, args)
        | TypedExprKind::StructuralCompare(_, args)
        | TypedExprKind::StructuralHash(args)
        | TypedExprKind::StructuralDisplay(args)
        | TypedExprKind::Tuple(args)
        | TypedExprKind::Array(args)
        | TypedExprKind::List(args) => {
            for arg in args {
                f(arg);
            }
        }
        TypedExprKind::Assign(place, value)
        | TypedExprKind::Binary(_, place, value)
        | TypedExprKind::Index(place, value)
        | TypedExprKind::NewArray(place, value)
        | TypedExprKind::NewList(place, value) => {
            f(place);
            f(value);
        }
        TypedExprKind::Unary(_, inner)
        | TypedExprKind::Borrow(inner, _)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Cast(inner)
        | TypedExprKind::Length(inner)
        | TypedExprKind::StringLength(inner)
        | TypedExprKind::SaturatingIndex(inner)
        | TypedExprKind::FromEnd { offset: inner, .. }
        | TypedExprKind::Return(inner)
        | TypedExprKind::RoutineGo(inner)
        | TypedExprKind::ListTail(inner, _)
        | TypedExprKind::NewLiteral(inner)
        | TypedExprKind::UnionTag(inner)
        | TypedExprKind::UnionPayload { value: inner, .. }
        | TypedExprKind::Checked(inner) => f(inner),
        TypedExprKind::Slice { value, start, end } => {
            f(value);
            if let Some(start) = start {
                f(start);
            }
            if let Some(end) = end {
                f(end);
            }
        }
        TypedExprKind::Record(fields) => {
            for (_, item) in fields {
                f(item);
            }
        }
        TypedExprKind::RecordUpdate { base, fields } => {
            f(base);
            for (_, item) in fields {
                f(item);
            }
        }
        TypedExprKind::Construct {
            payload: Some(payload),
            ..
        } => f(payload),
        TypedExprKind::Interpolated(interp) => {
            for hole in &mut interp.holes {
                f(&mut hole.operand);
            }
        }
        TypedExprKind::Try(tried) => {
            f(&mut tried.body);
            f(&mut tried.handler);
            if let Some(finally) = &mut tried.finally {
                f(finally);
            }
        }
        TypedExprKind::SelectWait(sw) => {
            for child in sw.children_mut() {
                f(child);
            }
        }
        TypedExprKind::Lambda(lam) => f(&mut lam.body),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simplify_source(source: &str, options: Options) -> (CheckedModule, Cow<'_, CheckedModule>) {
        let module = crate::analyze(source).expect("source must analyze");
        let groups = escape::tail_groups(&module);
        let simplified = run(&module, options, &groups);
        // Boxed/leaked not possible; return owned copy for inspection.
        let owned_sim = Cow::Owned(simplified.into_owned());
        (module, owned_sim)
    }

    #[test]
    fn mode_parses_on_and_off() {
        assert_eq!(SimplifyMode::parse("on"), Some(SimplifyMode::On));
        assert_eq!(SimplifyMode::parse("off"), Some(SimplifyMode::Off));
        assert_eq!(SimplifyMode::parse("light"), Some(SimplifyMode::Light));
        assert_eq!(SimplifyMode::parse("maybe"), None);
    }

    #[test]
    fn inlines_known_lambda_and_drops_unused_binding() {
        let source = "\
def run :: i64 -> i64 = \\x ->
    let f = \\a -> a + 1
    f x
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let f = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let has_closure = has_kind(&f.body, &|k| matches!(k, TypedExprKind::Closure(..)));
        assert!(
            !has_closure,
            "expected lambda closure to be eliminated: {:?}",
            f.body
        );
    }

    #[test]
    fn respects_inline_never() {
        let source = "\
@inline(never)
def apply_fn :: (i64 -> i64) -> i64 -> i64 = \\f x -> f x

def run :: i64 -> i64 = \\x -> apply_fn (\\a -> a + 1) x
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let f = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let calls_apply = has_kind(
            &f.body,
            &|k| matches!(k, TypedExprKind::Call(callee, _) if matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if sim.functions[id].name == "apply_fn")),
        );
        assert!(
            calls_apply,
            "@inline(never) function must not be inlined: {:?}",
            f.body
        );
    }

    #[test]
    fn skips_recursive_function_with_callback() {
        let source = "\
def rec walk :: i64 -> (i64 -> i64) -> i64 = \\n f ->
    if n <= 0 then 0 else walk (n - 1) f + f n

def run :: i64 -> i64 = \\x -> walk x (\\a -> a + 1)
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let f = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let calls_walk = has_kind(
            &f.body,
            &|k| matches!(k, TypedExprKind::Call(callee, _) if matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if sim.functions[id].name == "walk")),
        );
        assert!(
            calls_walk,
            "recursive function must not be inlined: {:?}",
            f.body
        );
    }

    #[test]
    fn skips_body_with_return() {
        let source = "\
def apply_ret :: (i64 -> i64) -> i64 -> i64 = \\f x ->
    if x < 0 then return 0
    f x

def run :: i64 -> i64 = \\x -> apply_ret (\\a -> a + 1) x
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let f = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let calls_apply = has_kind(
            &f.body,
            &|k| matches!(k, TypedExprKind::Call(callee, _) if matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if sim.functions[id].name == "apply_ret")),
        );
        assert!(
            calls_apply,
            "function containing return must not be inlined: {:?}",
            f.body
        );
    }

    fn spans(expr: &TypedExpr, out: &mut Vec<Span>) {
        out.push(expr.span);
        for child in expr.children() {
            spans(child, out);
        }
    }

    /// PB57: the copy of a standard function reports its traps at the call that it replaced, and
    /// the callback that the copy calls reports the place that it was written at.
    #[test]
    fn a_copy_of_a_standard_function_traps_at_its_call() {
        let source = "\
def run :: i64 -> i64 = \\x ->
    match Some x with
    | Some v -> Maybe.bind (\\a -> Some (a + 1)) (Some v) |> Maybe.or 0
    | None -> 0
";
        let (orig, sim) = simplify_source(source, Options::default());
        let run = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let calls_maybe_bind = has_kind(
            &run.body,
            &|k| matches!(k, TypedExprKind::Call(callee, _) if matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if sim.functions[id].module == "Maybe" && sim.functions[id].name.starts_with("bind"))),
        );
        assert!(!calls_maybe_bind, "Maybe.bind stays a call: {:?}", run.body);
        let written = orig.functions.iter().find(|f| f.name == "run").unwrap();
        let mut all = Vec::new();
        spans(&run.body, &mut all);
        let mut standard = 0;
        for span in all {
            let (position, _) = sim.inlined.trap_position(span);
            assert_eq!(position.source, written.body.span.source, "{span:?}");
            assert!(
                written.body.span.start <= position.start && position.end <= written.body.span.end,
                "{span:?} traps at {position:?}"
            );
            if let crate::inlined::Origin::Function(id) = sim.inlined.origin(span)
                && sim.functions[id].origin.module == ModuleOrigin::Std
            {
                standard += 1;
                let call = &source[position.start..position.end];
                assert!(call.contains("Maybe."), "{span:?} traps at `{call}`");
            }
        }
        assert!(
            standard > 0,
            "no node of a standard function: {:?}",
            run.body
        );
    }

    /// PB57 (FP-C25): two copies of one body are two instances, so an analysis that keys its
    /// results by span keeps them apart.
    #[test]
    fn two_copies_of_a_body_have_spans_of_their_own() {
        let source = "\
def apply_fn :: (i64 -> i64) -> i64 -> i64 = \\f x -> f (x * 2)

def run :: i64 -> i64 = \\x -> apply_fn (\\a -> a + 1) x + apply_fn (\\a -> a - 1) x
";
        let (orig, sim) = simplify_source(source, Options::default());
        let apply_fn = orig
            .functions
            .iter()
            .position(|f| f.name == "apply_fn")
            .unwrap();
        let run = sim.functions.iter().find(|f| f.name == "run").unwrap();
        let mut all = Vec::new();
        spans(&run.body, &mut all);
        // By the place in `apply_fn`: the sources of the nodes that are copies of it.
        let mut copies: BTreeMap<(usize, usize), BTreeSet<Option<usize>>> = BTreeMap::new();
        for span in all {
            if sim.inlined.origin(span) == crate::inlined::Origin::Function(apply_fn) {
                let written = sim.inlined.written(span);
                copies
                    .entry((written.start, written.end))
                    .or_default()
                    .insert(span.source);
            }
        }
        assert!(
            copies.values().any(|sources| sources.len() == 2),
            "{copies:?}"
        );
        assert!(
            copies.values().all(|sources| sources.len() <= 2),
            "{copies:?}"
        );
    }

    #[test]
    fn keeps_unused_record_and_tuple_with_user_drop() {
        let source = "\
record Guard { id: i64 }
instance Drop<Guard> { fn drop _g = () }

def make_guard :: i64 -> i64 = \\x ->
    let _g = Guard { id: x }
    let _p = (x, Guard { id: x })
    x + 1
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let f = sim
            .functions
            .iter()
            .find(|f| f.name == "make_guard")
            .unwrap();
        let mut records = 0;
        let mut tuples = 0;
        fn count(expr: &TypedExpr, records: &mut usize, tuples: &mut usize) {
            match &expr.kind {
                TypedExprKind::Record(_) => *records += 1,
                TypedExprKind::Tuple(_) => *tuples += 1,
                _ => {}
            }
            for child in expr.children() {
                count(child, records, tuples);
            }
        }
        count(&f.body, &mut records, &mut tuples);
        assert_eq!(
            records, 2,
            "must preserve Guard record literals: {:?}",
            f.body
        );
        assert_eq!(tuples, 1, "must preserve tuple holding Guard: {:?}", f.body);
    }

    #[test]
    fn embeds_known_captures_and_is_deterministic() {
        let source = "\
def triple :: i64 -> i64 = \\x -> x * 3
def inc :: i64 -> i64 = \\x -> x + 1
def mk :: unit -> (i64 -> i64) = \\() -> triple >> inc
";
        let (orig, sim1) = simplify_source(source, Options::default());
        let sim2 = run(&orig, Options::default(), &escape::tail_groups(&orig));
        let mk1 = sim1.functions.iter().find(|f| f.name == "mk").unwrap();
        let mk2 = sim2.functions.iter().find(|f| f.name == "mk").unwrap();
        assert_eq!(format!("{:?}", mk1.body), format!("{:?}", mk2.body));
    }

    #[test]
    fn rule_g_eliminates_known_constructor_match() {
        let source = "\
union Opt<'a> = ONone | OSome of 'a

def some_case :: i64 -> i64 = \\x ->
    match OSome (x + 1) with
    | OSome v -> v * 2
    | ONone -> 0

def none_case :: i64 -> i64 = \\_x ->
    match ONone with
    | OSome v -> v * 2
    | ONone -> 7

def local_ctor_narrows :: i64 -> i64 = \\x ->
    let v = OSome x
    let first = match v with
        | OSome n -> n
        | ONone -> 0
    first + match v with
        | OSome n -> n + 1
        | ONone -> -1
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let some_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "some_case")
            .unwrap();
        assert!(
            !has_kind(&some_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "Rule G must remove match on Construct payload: {:?}",
            some_fn.body
        );
        let none_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "none_case")
            .unwrap();
        assert!(
            !has_kind(&none_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "Rule G must remove match on nullary Construct: {:?}",
            none_fn.body
        );
        let local_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "local_ctor_narrows")
            .unwrap();
        fn check_narrowed(expr: &TypedExpr) -> usize {
            let here = match &expr.kind {
                TypedExprKind::Match(m) => {
                    assert_eq!(m.arms.len(), 1, "Rule G must drop unselected arm");
                    1
                }
                _ => 0,
            };
            here + expr
                .children()
                .into_iter()
                .map(check_narrowed)
                .sum::<usize>()
        }
        assert_eq!(
            check_narrowed(&local_fn.body),
            2,
            "expected both matches over known ctor local to be narrowed: {:?}",
            local_fn.body
        );
    }

    #[test]
    fn rule_h_pushes_match_into_if_and_respects_drop_and_size_guards() {
        let source = "\
union Opt<'a> = ONone | OSome of 'a

def push_if :: i64 -> i64 = \\x ->
    match (if x > 0 then OSome (x * 2) else ONone) with
    | OSome v -> v + 5
    | ONone -> -1

def drop_inner_match :: i64 -> i64 = \\x ->
    let s = if x > 0 then OSome \"hi\" else ONone
    match (match s with | OSome t -> OSome t.length | ONone -> ONone) with
    | OSome n -> n + 1
    | ONone -> 0

def huge_arm_not_duplicated :: i64 -> i64 = \\x ->
    match (if x > 0 then OSome 1 elif x < 0 then OSome 2 else ONone) with
    | OSome v ->
        let a = v + 1
        let b = a + 2
        let c = b + 3
        let d = c + 4
        let e = d + 5
        let f = e + 6
        let g = f + 7
        a + b + c + d + e + f + g
    | ONone -> 0
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let push_fn = sim.functions.iter().find(|f| f.name == "push_if").unwrap();
        assert!(
            !has_kind(&push_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "Rule H + G must eliminate match over if returning constructors: {:?}",
            push_fn.body
        );
        let drop_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "drop_inner_match")
            .unwrap();
        assert!(
            has_kind(&drop_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "Rule H must keep outer match when inner match binds needs_drop local"
        );
        let huge_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "huge_arm_not_duplicated")
            .unwrap();
        let outer_is_match = matches!(huge_fn.body.kind, TypedExprKind::Match(_));
        assert!(
            outer_is_match,
            "Rule H must not duplicate arm exceeding DUPLICATE_ARM_NODES: {:?}",
            huge_fn.body
        );
    }

    /// A chain over a union of the program: `obind` receives a function, and `step1` and `oor`
    /// meet a `match` once they are inlined.
    const OPT_CHAIN: &str = "\
union Opt<'a> = ONone | OSome of 'a

def step1 :: i64 -> Opt<i64> = \\v -> if v > 0 then OSome (v * 2) else ONone
def step2 :: i64 -> Opt<i64> = \\v -> if v < 100 then OSome (v + 5) else ONone
def obind :: (i64 -> Opt<i64>) -> Opt<i64> -> Opt<i64> = \\f m ->
    match m with
    | OSome v -> f v
    | ONone -> ONone
def oor :: i64 -> Opt<i64> -> i64 = \\fallback m ->
    match m with
    | OSome v -> v
    | ONone -> fallback

def run :: i64 -> i64 = \\x ->
    step1 x |> obind step2 |> oor (-1)
";

    #[test]
    fn triggers_4_and_5_collapse_custom_union_chain() {
        let (_orig, sim) = simplify_source(OPT_CHAIN, Options::default());
        let run_fn = sim.functions.iter().find(|f| f.name == "run").unwrap();
        assert!(
            !has_kind(&run_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "triggers 4/5 + Rules G/H must collapse Opt chain: {:?}",
            run_fn.body
        );
        assert!(
            !has_kind(&run_fn.body, &|k| matches!(
                k,
                TypedExprKind::Construct { .. }
            )),
            "triggers 4/5 + Rules G/H must eliminate Opt constructors: {:?}",
            run_fn.body
        );
    }

    /// PB58: the size effort of `-Os` and `-Oz` bounds the growth of a body by its own size. Every
    /// effort runs every rule: the light one of `-O0` needs the ones that inline a function for the
    /// `match` around its call (triggers 4, 5), which take the `next` of an `Iter` adapter apart.
    #[test]
    fn the_effort_of_a_build_bounds_the_rules() {
        assert_eq!(Effort::Full.added_nodes(100), MIN_ADDED_NODES_BUDGET);
        assert_eq!(Effort::Full.added_nodes(1000), 4000);
        assert_eq!(Effort::Light.added_nodes(1000), 4000);
        assert_eq!(Effort::Size.added_nodes(100), MIN_ADDED_NODES_BUDGET / 4);
        assert_eq!(Effort::Size.added_nodes(1000), 1000);
        // Whether `run` keeps a `match`, a call of `obind`, and a call of `oor`.
        let run_of = |effort: Effort| {
            let options = Options {
                effort,
                ..Options::default()
            };
            let (_orig, sim) = simplify_source(OPT_CHAIN, options);
            let run_fn = sim.functions.iter().find(|f| f.name == "run").unwrap();
            let calls = |name: &str| {
                has_kind(
                    &run_fn.body,
                    &|k| matches!(k, TypedExprKind::Call(callee, _) if matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(id)) if sim.functions[id].name == name)),
                )
            };
            (
                has_kind(&run_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
                calls("obind"),
                calls("oor"),
            )
        };
        for effort in [Effort::Full, Effort::Size, Effort::Light] {
            assert_eq!(run_of(effort), (false, false, false), "{effort:?}");
        }
    }

    #[test]
    fn rule_g_preserves_user_drop_on_known_constructor() {
        let source = "\
union U = A | B
instance Drop<U> { fn drop _u = () }

def run :: unit -> i64 = \\() ->
    match A with
    | A -> 1
    | B -> 2
";
        let (_orig, sim) = simplify_source(source, Options::default());
        let run_fn = sim.functions.iter().find(|f| f.name == "run").unwrap();
        assert!(
            has_kind(&run_fn.body, &|k| matches!(k, TypedExprKind::Match(_))),
            "Rule G must preserve match when union has user Drop: {:?}",
            run_fn.body
        );
    }

    #[test]
    fn apply_subst_only_handles_unbound_params() {
        let source = "def f :: i64 -> i64 = \\x -> x + 1";
        let (orig, _) = simplify_source(source, Options::default());
        let f = orig.functions.iter().find(|f| f.name == "f").unwrap();
        let pid = f.parameters[0].id;
        let mut subst = BTreeMap::new();
        subst.insert(
            pid,
            TypedExpr {
                kind: TypedExprKind::Int(42),
                ty: Type::I64,
                span: Span::default(),
            },
        );
        let replaced = apply_subst_only(f.body.clone(), &subst);
        assert!(
            !has_kind(
                &replaced,
                &|k| matches!(k, TypedExprKind::Local(id) if *id == pid)
            ),
            "apply_subst_only must replace parameter even past limits: {:?}",
            replaced
        );
    }

    #[test]
    fn ga93_callback_through_wrappers_has_no_reference_typed_closure_or_function() {
        let source = "\
def scale :: (i64 -> i64) -> ref [i64] -> [i64] = \\f xs -> Array.map f xs
def total :: (i64 -> i64) -> ref [i64] -> i64 = \\f xs -> scale f xs |> Array.sum
def main_val :: unit -> i64 = \\() -> total (\\x -> x * 2) (ref [1, 2, 3])

def rec run_down :: (i64 -> i64) -> own i64 -> own i64 -> i64 = \\f n s -> if n == 0 then s else run_down f (n - 1) (s + f n)
@inline(never)
def keep :: (i64 -> i64) -> i64 -> i64 = \\f n -> f n + 1
def step :: (i64 -> i64) -> i64 -> i64 -> i64 = \\f s x -> s + f x
def double :: i64 -> i64 = \\x -> x * 2

def rec_inner :: (i64 -> i64) -> i64 -> i64 = \\f n -> run_down f n 0
def rec_outer :: (i64 -> i64) -> i64 -> i64 = \\f n -> rec_inner f n
def by_recursion :: i64 -> i64 = \\k -> rec_outer (\\x -> x * k) 3

def keep_inner :: (i64 -> i64) -> i64 -> i64 = \\f n -> keep f n
def keep_outer :: (i64 -> i64) -> i64 -> i64 = \\f n -> keep_inner f n
def by_never_inlined :: i64 -> i64 = \\k -> keep_outer (\\x -> x * k) 3

def fold_inner :: (i64 -> i64) -> ref [i64] -> i64 = \\f xs -> Array.fold (step f) 0 xs
def fold_outer :: (i64 -> i64) -> ref [i64] -> i64 = \\f xs -> xs |> fold_inner f
def by_partial :: i64 -> i64 = \\k -> fold_outer (\\x -> x * k) (ref [1i64, 2, 3])

def init_inner :: (i64 -> i64) -> i64 -> i64 = \\f n -> Array.init n f |> Array.sum
def init_middle :: (i64 -> i64) -> i64 -> i64 = \\f n -> init_inner f n
def init_outer :: ref (i64 -> i64) -> i64 -> i64 = \\f n -> init_middle f n
def by_three :: i64 -> i64 = \\n -> init_outer double n
";
        let (_orig, sim) = simplify_source(source, Options::default());
        for func in &sim.functions {
            assert!(
                !has_expr(&func.body, &|e| {
                    matches!(
                        e.kind,
                        TypedExprKind::Closure(..) | TypedExprKind::Function(_)
                    ) && matches!(e.ty, Type::Reference(..))
                }),
                "function {} contains reference-typed Closure/Function: {:?}",
                func.name,
                func.body
            );
        }
    }

    #[test]
    fn ga94_non_returning_let_else_arms_stay_inside_match() {
        let source = "\
def find :: i64 -> Maybe<i64> = \\id -> if id % 3 == 0 then None else Some (id * 15)
def price :: i64 -> Maybe<f64> = \\id -> if id % 3 == 0 then None else Some (id as f64 * 1.5)

def labels :: i64 -> i64 = \\n ->
    let mut text = \"\"
    for id in 1 ..= n do
        let label = { let Some p = find id else { break }; $\"<{p}\" }
        text = text + label
    text.length

def nested :: i64 -> i64 = \\n ->
    let mut sum = 0i64
    let mut skipped = 0i64
    for id in 1 ..= n do
        let cost = { let Some p = find id else { skipped = skipped + 1; if id > 5 then break else continue }; p * 2 }
        sum = sum + cost
    sum * 10 + skipped

def inside :: i64 -> f64 = \\n ->
    let mut sum = 0.0
    for id in 1 ..= n do
        let cost = match { let Some p = price id else { continue }; if p > 3.0 then Some p else None } with
            | Some v -> v
            | None -> 0.5
        sum = sum + cost
    sum

def after :: i64 -> f64 = \\n ->
    let mut sum = 0.0
    for id in 1 ..= n do
        let cost = { let Some p = price id else { continue; \"never\" }; p * 2.0 }
        sum = sum + cost
    sum
";
        fn assert_exits_guarded(expr: &TypedExpr, in_mismatched_arm: bool, fn_name: &str) {
            match &expr.kind {
                TypedExprKind::Break | TypedExprKind::Continue => {
                    assert!(
                        in_mismatched_arm,
                        "GA94: Break/Continue escaped mismatched match arm in {fn_name}: {expr:?}"
                    );
                }
                TypedExprKind::Match(m) => {
                    assert_exits_guarded(&m.value, in_mismatched_arm, fn_name);
                    for arm in &m.arms {
                        let mismatched = arm.body.ty != expr.ty;
                        if let Some(guard) = &arm.guard {
                            assert_exits_guarded(guard, in_mismatched_arm, fn_name);
                        }
                        assert_exits_guarded(&arm.body, in_mismatched_arm || mismatched, fn_name);
                    }
                }
                _ => {
                    for child in expr.children() {
                        assert_exits_guarded(child, in_mismatched_arm, fn_name);
                    }
                }
            }
        }
        let (_orig, sim) = simplify_source(source, Options::default());
        for name in ["labels", "nested", "inside", "after"] {
            let func = sim.functions.iter().find(|f| f.name == name).unwrap();
            assert_exits_guarded(&func.body, false, name);
        }
    }

    #[test]
    fn ga76_rule_h_kept_arm_and_rewrite_place_substitute_all_params() {
        let mut upd_chain = String::new();
        for i in 1..=30 {
            upd_chain.push_str(&format!("if n == {i} then {i} else "));
        }
        let rd_terms = std::iter::repeat_n("rd (ref q.x)", 30)
            .collect::<Vec<_>>()
            .join(" + ");
        let source = format!(
            "\
union U = A | B of i64 | C of (i64 * i64)
union Ud = UdA | UdB of i64 | UdC of (i64 * i64)
instance Drop<Ud> {{ fn drop _u = () }}
record P {{ x: i64, y: i64 }}

def r1a :: i64 -> Result<i64, i64> -> i64 = \\k u ->
    match u with
    | Result.Ok n ->
        match (if n > k then Result.Ok (n, k) else Result.Error n) with
        | Result.Ok (p, q) -> p - q + k
        | Result.Error e -> e
    | Result.Error _ -> k
def run1a :: unit -> i64 = \\() -> r1a 5 (Result.Ok 9) + r1a 5 (Result.Ok 2)

def r1e :: i64 -> i64 = \\n -> {{
    let g = \\k -> (match (if n > 0 then C (n, 1) else C (n, 2)) with | C (p, q) -> p + q + k | _ -> 0);
    g 5 + g 6
}}

def r1h :: i64 -> i64 = \\n -> {{
    let g = \\k -> (match (if n > 0 then UdB (n + 1) else UdB (n + 2)) with | UdB p -> p + k | _ -> 0);
    g 5 + g 6
}}

def rd :: ref i64 -> i64 = \\r -> deref r
def app2a :: (i64 -> i64) -> P -> i64 = \\g q -> g 1 + {rd_terms}
def run2a :: P -> i64 = \\p -> app2a (\\v -> v * 2) p

def upd2b :: (i64 -> i64) -> i64 -> ref mut P -> i64 = \\g n r ->
    {upd_chain} {{ r.x = g r.x; r.x }}
def run2b :: i64 -> i64 = \\n ->
    let mut p = P {{ x: n, y: 2 }}
    upd2b (\\v -> v + 1000) n (ref mut p)
"
        );
        let module = crate::analyze_current(&source).expect("ga76 source must analyze");
        let sim = run(&module, Options::default(), &escape::tail_groups(&module));
        assert!(sim.functions.iter().any(|f| f.name == "run1a"));
        assert!(sim.functions.iter().any(|f| f.name == "run2b"));
    }

    #[test]
    fn gb85_rule_h_skips_inner_match_whose_subject_lends_temporary() {
        let source = r#"
record Guard { id: i64 }
instance Drop<Guard> {
    fn drop _g = ()
}
def rec work :: ref mut i64 -> i64 -> i64 = \log v ->
    if v > 10 then work log (v - 1) else { deref log = deref log * 10 + v; 0 }
def look :: Maybe<ref Guard> -> i64 = \m ->
    match m with
    | Maybe.Some g -> g.id
    | Maybe.None -> 0
def run_case :: bool -> i64 -> i64 = \flag n ->
    let mut log = 0
    let log_ref = ref mut log
    let tag = {
        if flag then
            match Maybe.Some (ref (Guard { id: n })) with
            | Maybe.Some g -> if look (Maybe.Some g) >= 0 then Result.Ok 1 else Result.Error 1
            | Maybe.None -> Result.Error 0
        else
            Result.Error 0
    }
    let _ = match tag with
        | Result.Ok _ -> work log_ref 2
        | Result.Error _ -> 0
    log
"#;
        let module = crate::analyze_current(source).expect("gb85 match subject source");
        let sim = run(&module, Options::default(), &escape::tail_groups(&module));
        let run_fn = sim
            .functions
            .iter()
            .find(|f| f.name == "run_case")
            .expect("run_case");
        let types = module.types();
        assert!(
            has_kind(
                &run_fn.body,
                &|k| matches!(k, TypedExprKind::Match(m) if lends_temporary(&module, &m.value, &types))
            ),
            "expected inner match lending temporary Guard to remain in run_case"
        );
        assert!(
            !has_kind(
                &run_fn.body,
                &|k| matches!(k, TypedExprKind::Match(m) if lends_temporary(&module, &m.value, &types)
                && m.arms.iter().any(|arm| has_kind(&arm.body, &|inner| matches!(inner, TypedExprKind::Call(c, _) if matches!(&c.kind, TypedExprKind::Function(FunctionRef::User(id)) if module.functions[*id].name == "work")))))
            ),
            "Rule H moved work into a match whose subject lends a temporary"
        );
    }

    #[test]
    fn ps10_iter_six_stage_chain_skip_and_exact_to_array_simplify() {
        let source = r#"
def six_stage_fold :: ref [i64] -> i64 = \xs ->
    Iter.slice xs
        |> Iter.map (\v -> deref v + 1)
        |> Iter.filter (\v -> deref v % 2 == 0)
        |> Iter.map (\v -> v * 3)
        |> Iter.skip 2
        |> Iter.take 50
        |> Iter.enumerate
        |> Iter.fold (\acc (i, v) -> acc + i + v) 0

def chain_sum :: ref [i64] -> ref [i64] -> i64 = \a b ->
    Iter.chain (Iter.slice a) (Iter.slice b)
        |> Iter.fold (\acc x -> acc + deref x) 0

def skip_next :: ref [i64] -> i64 -> i64 = \xs k ->
    let mut it = Iter.slice xs |> Iter.skip k
    Iter.next it |> Maybe.map (\r -> deref r) |> Maybe.or (-1)

def skip_impure_map :: ref [i64] -> i64 -> i64 = \xs k ->
    let hits = Atomic.create 0
    let hits_ref = ref hits
    let mut it = Iter.slice xs
        |> Iter.map (\v -> { let _ = Atomic.fetch_add hits_ref 1; deref v * 2 })
        |> Iter.skip k
    let _ = Iter.next it
    Atomic.load hits

def skip_trapping_map :: ref [i64] -> i64 -> i64 = \xs k ->
    let mut it = Iter.slice xs
        |> Iter.map (\v -> 100 / deref v)
        |> Iter.skip k
    Iter.next it |> Maybe.or (-1)

def exact_to_array :: ref [i64] -> [i64] = \xs ->
    Iter.slice xs |> Iter.map (\v -> deref v * 2) |> Iter.to_array

def chain_to_array :: ref [i64] -> ref [i64] -> [i64] = \a b ->
    Iter.chain (Iter.slice a) (Iter.slice b)
        |> Iter.map (\v -> deref v + 1)
        |> Iter.to_array

def zip_fold :: ref [i64] -> ref [i64] -> i64 = \a b ->
    Iter.zip (Iter.slice a) (Iter.slice b |> Iter.map (\v -> deref v * 2))
        |> Iter.fold (\acc (x, y) -> acc + deref x + y) 0

def flat_map_fold :: ref [i64] -> i64 = \xs ->
    Iter.slice xs
        |> Iter.flat_map (\v -> Iter.range 0 (deref v))
        |> Iter.fold (\acc x -> acc + x) 0
"#;
        let (_orig, sim) = simplify_source(source, Options::default());
        let find_fn = |name: &str| {
            sim.functions
                .iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("missing function {name}"))
        };

        // FP-G07: 6-stage chain must inline completely with no remaining Step/Maybe union Match.
        fn is_union_match(k: &TypedExprKind) -> bool {
            matches!(k, TypedExprKind::Match(m) if matches!(m.value.ty, Type::Union(..)))
        }
        fn collect_calls(expr: &TypedExpr, module: &CheckedModule, out: &mut Vec<String>) {
            if let TypedExprKind::Function(FunctionRef::User(id)) = expr.kind {
                let f = &module.functions[id];
                out.push(format!(
                    "{}.{} (nodes={}, reg_src={}, reg_slots={}, contracts={})",
                    f.module,
                    f.name,
                    count_nodes(&f.body),
                    f.region_sources.is_some(),
                    f.region_slots.is_some(),
                    !f.contracts.is_empty()
                ));
            }
            for c in expr.children() {
                collect_calls(c, module, out);
            }
        }
        let six = find_fn("six_stage_fold");
        let mut six_calls = Vec::new();
        collect_calls(&six.body, &sim, &mut six_calls);
        let mut failures = Vec::new();
        if has_kind(&six.body, &is_union_match) {
            failures.push(format!(
                "six_stage_fold still has union Match; calls={six_calls:?}"
            ));
        }

        // FP-G10: Iter.chain fold must split into 2 serial While loops.
        fn count_whiles(expr: &TypedExpr) -> usize {
            let self_hit = usize::from(matches!(expr.kind, TypedExprKind::While { .. }));
            self_hit + expr.children().into_iter().map(count_whiles).sum::<usize>()
        }
        let chain = find_fn("chain_sum");
        let mut chain_calls = Vec::new();
        collect_calls(&chain.body, &sim, &mut chain_calls);
        if count_whiles(&chain.body) != 2 {
            failures.push(format!(
                "chain_sum whiles={} (want 2); calls={chain_calls:?}",
                count_whiles(&chain.body)
            ));
        }

        // FP-G11: pure skip_next must collapse the `while rem > 0` skip loop (no non-true While).
        let skip_fn = find_fn("skip_next");
        let mut skip_calls = Vec::new();
        collect_calls(&skip_fn.body, &sim, &mut skip_calls);
        if has_kind(&skip_fn.body, &|k| {
            matches!(
                k,
                TypedExprKind::While { condition, .. } if !matches!(condition.kind, TypedExprKind::Bool(true))
            )
        }) {
            failures.push(format!(
                "skip_next kept non-true While; calls={skip_calls:?}"
            ));
        }

        // FP-G11 safety: side-effecting and trapping map prefixes MUST keep their skip loops.
        let impure = find_fn("skip_impure_map");
        if !has_kind(&impure.body, &|k| {
            matches!(
                k,
                TypedExprKind::While { condition, .. } if !matches!(condition.kind, TypedExprKind::Bool(true))
            )
        }) {
            failures.push("skip_impure_map lost its skip loop".into());
        }
        let trapping = find_fn("skip_trapping_map");
        if !has_kind(&trapping.body, &|k| {
            matches!(
                k,
                TypedExprKind::While { condition, .. } if !matches!(condition.kind, TypedExprKind::Bool(true))
            )
        }) {
            failures.push("skip_trapping_map lost its skip loop".into());
        }

        // FP-G08: exact_to_array and chain_to_array must pre-reserve with VecWithCapacity.
        let has_with_cap = |expr: &TypedExpr| {
            has_kind(expr, &|k| {
                matches!(
                    k,
                    TypedExprKind::Function(FunctionRef::Builtin(BuiltinInstance {
                        builtin: Builtin::VecWithCapacity,
                        ..
                    }))
                )
            })
        };
        let exact = find_fn("exact_to_array");
        let mut exact_calls = Vec::new();
        collect_calls(&exact.body, &sim, &mut exact_calls);
        if !has_with_cap(&exact.body) {
            failures.push(format!(
                "exact_to_array missing VecWithCapacity; calls={exact_calls:?}"
            ));
        }
        let chain_arr = find_fn("chain_to_array");
        let mut chain_arr_calls = Vec::new();
        collect_calls(&chain_arr.body, &sim, &mut chain_arr_calls);
        if !has_with_cap(&chain_arr.body) {
            failures.push(format!(
                "chain_to_array missing VecWithCapacity; calls={chain_arr_calls:?}"
            ));
        }

        // FP-G09: zip_fold with right-hand Map must stay a single flat loop with 0 union Match nodes.
        let zip = find_fn("zip_fold");
        let mut zip_calls = Vec::new();
        collect_calls(&zip.body, &sim, &mut zip_calls);
        if count_whiles(&zip.body) != 1 || has_kind(&zip.body, &is_union_match) {
            failures.push(format!(
                "zip_fold whiles={}, union_match={}, calls={zip_calls:?}",
                count_whiles(&zip.body),
                has_kind(&zip.body, &is_union_match)
            ));
        }

        // FP-G12 (C27): flat_map_fold must nest into 2 While loops with 0 union/ref-union Matches.
        let fm = find_fn("flat_map_fold");
        let is_any_union_match = |k: &TypedExprKind| match k {
            TypedExprKind::Match(m) => match &m.value.ty {
                Type::Union(..) => true,
                Type::Reference(inner, _) => matches!(inner.as_ref(), Type::Union(..)),
                _ => false,
            },
            _ => false,
        };
        if count_whiles(&fm.body) != 2 || has_kind(&fm.body, &is_any_union_match) {
            failures.push(format!(
                "flat_map_fold whiles={}, union_match={}",
                count_whiles(&fm.body),
                has_kind(&fm.body, &is_any_union_match)
            ));
        }
        assert!(
            failures.is_empty(),
            "PS10 failures:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn ps20_seq_pipeline_devirtualizes_completely() {
        let source = r#"
def array_seq_fold :: ref [i64] -> i64 = \xs ->
    Array.to_seq xs
        |> Seq.filter (\x -> deref x % 2 == 0)
        |> Seq.map (\x -> x * 3 + 1)
        |> Seq.take 50
        |> Seq.fold (\acc x -> acc + x) 0

def unfold_seq_for :: i64 -> i64 = \n ->
    let seq =
        Seq.unfold (\i -> if i < n then Maybe.Some (i, i + 1) else Maybe.None) 0
            |> Seq.map (\x -> x * 2)
            |> Seq.filter (\x -> deref x % 4 == 0)
    let mut total = 0
    for v in seq do total = total + v
    total

def list_take_to_array :: ref [|i64|] -> [i64] = \xs ->
    List.to_seq xs |> Seq.take 3 |> Seq.to_array

let xs = [1, 2, 3, 4]
let ls = [|10, 20, 30, 40|]
let a = array_seq_fold xs
let b = unfold_seq_for 10
let c = list_take_to_array ls
a + b + c.length
"#;
        let (_, simplified) = simplify_source(source, Options::default());
        let sim = simplified.as_ref();
        let is_seq_builtin = |expr: &TypedExpr| {
            match_builtin_call(expr, sim).is_some_and(|(builtin, _, _)| {
                matches!(
                    builtin,
                    Builtin::SeqState
                        | Builtin::SeqStateMut
                        | Builtin::SeqNext
                        | Builtin::SeqNextMut
                )
            })
        };
        for name in ["array_seq_fold", "unfold_seq_for", "list_take_to_array"] {
            let func = sim
                .functions
                .iter()
                .find(|f| f.name == name || f.name.ends_with(&format!(".{name}")))
                .unwrap_or_else(|| panic!("missing function {name}"));
            assert!(
                !has_expr(&func.body, &is_seq_builtin),
                "{name} still contains Seq builtin calls after devirtualization:\n{:#?}",
                func.body
            );
        }
    }

    fn has_expr(expr: &TypedExpr, pred: &impl Fn(&TypedExpr) -> bool) -> bool {
        pred(expr) || expr.children().into_iter().any(|c| has_expr(c, pred))
    }

    fn has_kind(expr: &TypedExpr, pred: &impl Fn(&TypedExprKind) -> bool) -> bool {
        pred(&expr.kind) || expr.children().into_iter().any(|c| has_kind(c, pred))
    }
}
