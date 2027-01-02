use super::drop_plan::{Exit, Owned};
use super::forward::Storage;
use super::*;
use crate::check::{PatternStep, TypedMatchArm};

/// Maximum remaining byte span verified with inline unaligned 2/4/8-byte word loads
/// instead of a bulk byte comparison call (PR28).
const INLINE_SEQ_COMPARE_MAX: usize = 32;

/// Sequence representation of a `match` subject eligible for length-switch + word-trie lowering (PR28).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SeqKind {
    /// `string`: UTF-16 code units, or Latin-1 bytes when bit 62 is set in compact mode.
    Utf16,
    /// `utf8string`: contiguous UTF-8 bytes.
    Utf8,
    /// `[ubyte]`: contiguous unsigned bytes.
    Bytes,
}

/// Binding projection path allowed on an arm dispatched by a sequence trie.
#[derive(Clone, PartialEq, Eq)]
enum SeqBindingPath {
    Subject(usize),
    ByteIndex(usize, usize),
}

/// One constant literal extracted from a sequence-match alternative.
enum SeqLiteral {
    Utf16(Vec<u16>),
    Bytes(Vec<u8>),
}

/// Contiguous run `[start, end)` of pure literal arms dispatched via length `switch` + word trie.
struct SeqRun {
    end: usize,
    buckets: BTreeMap<u64, Vec<(Vec<u8>, usize)>>,
    latin1_buckets: BTreeMap<u64, Vec<(Vec<u8>, usize)>>,
}

/// Sequence-match dispatch plan for one `match` expression.
struct SeqDispatchPlan {
    kind: SeqKind,
    runs: BTreeMap<usize, SeqRun>,
    body_labels: BTreeMap<usize, String>,
}

/// PS22: per-function cache of locals ineligible for match-arm payload stealing and locals live
/// on entry to each match arm body, computed once in linear time.
pub(super) struct MatchArmDeadCache {
    ineligible: BTreeSet<usize>,
    live_at_match_arm: BTreeMap<(usize, usize), BTreeSet<usize>>,
    overflowed: bool,
}

impl MatchArmDeadCache {
    fn compute(function: &CheckedFunction, module: &CheckedModule) -> Self {
        let mut ineligible: BTreeSet<usize> = BTreeSet::new();
        if function.owned_captures {
            for param in &function.parameters[..function.capture_count] {
                ineligible.insert(param.id);
            }
        }
        let types = module.types();
        let mut approved_borrows: BTreeSet<usize> = BTreeSet::new();
        let mut stack = vec![&function.body];
        while let Some(expr) = stack.pop() {
            match &expr.kind {
                TypedExprKind::ForEach(fe) => {
                    ineligible.insert(fe.owner.id);
                    ineligible.insert(fe.local.id);
                    if let Some(root) = FunctionEmitter::place_root_local_id(&fe.source) {
                        ineligible.insert(root);
                    }
                }
                TypedExprKind::ForRange(fr) => {
                    ineligible.insert(fr.local.id);
                }
                TypedExprKind::Match(m) => {
                    ineligible.insert(m.local.id);
                    for arm in &m.arms {
                        for alt in &arm.alternatives {
                            for step in &alt.steps {
                                if let PatternStep::Bind(l, _) = step {
                                    ineligible.insert(l.id);
                                }
                            }
                            for (b, _) in &alt.bindings {
                                if arm.views(b, &types) {
                                    ineligible.insert(b.id);
                                }
                            }
                        }
                    }
                }
                TypedExprKind::Lambda(lam) => {
                    for l in &lam.captures {
                        ineligible.insert(l.id);
                    }
                }
                TypedExprKind::Call(_, args) if !expr.ty.carries_loans(&types) => {
                    for arg in args {
                        if matches!(
                            arg.kind,
                            TypedExprKind::Borrow(_, false)
                                | TypedExprKind::BorrowOperand(_)
                                | TypedExprKind::Slice { .. }
                        ) {
                            approved_borrows.insert(arg as *const TypedExpr as usize);
                        }
                    }
                }
                _ => {}
            }
            stack.extend(expr.children());
        }
        let mut check_borrows = vec![&function.body];
        while let Some(expr) = check_borrows.pop() {
            match &expr.kind {
                TypedExprKind::Borrow(inner, true) => {
                    if let Some(root) = FunctionEmitter::place_root_local_id(inner) {
                        ineligible.insert(root);
                    }
                }
                TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Slice { value: inner, .. }
                    if !approved_borrows.contains(&(expr as *const TypedExpr as usize)) =>
                {
                    if let Some(root) = FunctionEmitter::place_root_local_id(inner) {
                        ineligible.insert(root);
                    }
                }
                _ => {}
            }
            check_borrows.extend(expr.children());
        }

        struct LiveWalk {
            loops: Vec<(BTreeSet<usize>, BTreeSet<usize>)>,
            live_at_match_arm: BTreeMap<(usize, usize), BTreeSet<usize>>,
            overflowed: bool,
        }
        impl LiveWalk {
            fn collect_locals(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
                let mut stack = vec![expr];
                while let Some(node) = stack.pop() {
                    if let TypedExprKind::Local(id) = node.kind {
                        out.insert(id);
                    }
                    stack.extend(node.children());
                }
            }

            fn walk(
                &mut self,
                expr: &TypedExpr,
                mut live_out: BTreeSet<usize>,
                depth: usize,
            ) -> BTreeSet<usize> {
                if depth > crate::syntax::MAX_NESTING {
                    self.overflowed = true;
                    return live_out;
                }
                use TypedExprKind::*;
                match &expr.kind {
                    Local(id) => {
                        live_out.insert(*id);
                        live_out
                    }
                    Assign(lhs, rhs) => {
                        let after_rhs = if let Local(id) = lhs.kind {
                            live_out.remove(&id);
                            live_out
                        } else {
                            self.walk(lhs, live_out, depth + 1)
                        };
                        self.walk(rhs, after_rhs, depth + 1)
                    }
                    Block { bindings, result } => {
                        let mut live = self.walk(result, live_out, depth + 1);
                        for (local, init) in bindings.iter().rev() {
                            live.remove(&local.id);
                            live = self.walk(init, live, depth + 1);
                        }
                        live
                    }
                    If {
                        condition,
                        then_branch,
                        else_branch,
                    } => {
                        let mut t = self.walk(then_branch, live_out.clone(), depth + 1);
                        let e = self.walk(else_branch, live_out, depth + 1);
                        t.extend(e);
                        self.walk(condition, t, depth + 1)
                    }
                    While { condition, body } => {
                        let mut head = live_out.clone();
                        loop {
                            self.loops.push((live_out.clone(), head.clone()));
                            let mut b = self.walk(body, head.clone(), depth + 1);
                            self.loops.pop();
                            b.extend(live_out.iter().copied());
                            let next = self.walk(condition, b, depth + 1);
                            if next.is_subset(&head) {
                                break;
                            }
                            head.extend(next);
                        }
                        head
                    }
                    ForRange(fr) => {
                        let mut head = live_out.clone();
                        loop {
                            self.loops.push((live_out.clone(), head.clone()));
                            let b = self.walk(&fr.body, head.clone(), depth + 1);
                            self.loops.pop();
                            if b.is_subset(&head) {
                                break;
                            }
                            head.extend(b);
                        }
                        let l = self.walk(&fr.step, head, depth + 1);
                        let l = self.walk(&fr.finish, l, depth + 1);
                        self.walk(&fr.start, l, depth + 1)
                    }
                    ForEach(fe) => {
                        let mut head = live_out.clone();
                        loop {
                            self.loops.push((live_out.clone(), head.clone()));
                            let b = self.walk(&fe.body, head.clone(), depth + 1);
                            self.loops.pop();
                            if b.is_subset(&head) {
                                break;
                            }
                            head.extend(b);
                        }
                        self.walk(&fe.source, head, depth + 1)
                    }
                    Return(value) => self.walk(value, BTreeSet::new(), depth + 1),
                    Break => self.loops.last().map_or(live_out, |(exit, _)| exit.clone()),
                    Continue => self.loops.last().map_or(live_out, |(_, head)| head.clone()),
                    Try(t) => {
                        let after = match &t.finally {
                            Some(fin) => self.walk(fin, live_out, depth + 1),
                            None => live_out,
                        };
                        let mut h = self.walk(&t.handler, after.clone(), depth + 1);
                        h.extend(after);
                        self.walk(&t.body, h, depth + 1)
                    }
                    Match(m) => {
                        let mut bodies = Vec::with_capacity(m.arms.len());
                        for (i, arm) in m.arms.iter().enumerate() {
                            let body_live = self.walk(&arm.body, live_out.clone(), depth + 1);
                            self.live_at_match_arm
                                .entry((m.local.id, i))
                                .or_default()
                                .extend(body_live.iter().copied());
                            bodies.push(body_live);
                        }
                        let mut fall: BTreeSet<usize> = BTreeSet::new();
                        let mut entry: BTreeSet<usize>;
                        loop {
                            let mut next_entry = BTreeSet::new();
                            for (arm, body_live) in m.arms.iter().zip(&bodies) {
                                let mut arm_live = body_live.clone();
                                if let Some(guard) = &arm.guard {
                                    arm_live.extend(fall.iter().copied());
                                    arm_live = self.walk(guard, arm_live, depth + 1);
                                }
                                for alt in &arm.alternatives {
                                    let mut alt_live = arm_live.clone();
                                    for (_, proj) in alt.bindings.iter().rev() {
                                        alt_live = self.walk(proj, alt_live, depth + 1);
                                    }
                                    for step in alt.steps.iter().rev() {
                                        match step {
                                            PatternStep::Bind(_, val) => {
                                                alt_live = self.walk(val, alt_live, depth + 1);
                                            }
                                            PatternStep::Test(cond) => {
                                                alt_live.extend(fall.iter().copied());
                                                alt_live = self.walk(cond, alt_live, depth + 1);
                                            }
                                        }
                                    }
                                    next_entry.extend(alt_live);
                                }
                            }
                            entry = next_entry;
                            if entry.is_subset(&fall) {
                                break;
                            }
                            fall.extend(entry.iter().copied());
                        }
                        self.walk(&m.value, entry, depth + 1)
                    }
                    RecordUpdate { base, fields } => {
                        let mut base_locals = BTreeSet::new();
                        Self::collect_locals(base, &mut base_locals);
                        let mut live = live_out;
                        for (_, fexpr) in fields.iter().rev() {
                            live.extend(base_locals.iter().copied());
                            live = self.walk(fexpr, live, depth + 1);
                        }
                        self.walk(base, live, depth + 1)
                    }
                    _ => {
                        let mut live = live_out;
                        for child in expr.children().into_iter().rev() {
                            live = self.walk(child, live, depth + 1);
                        }
                        live
                    }
                }
            }
        }

        let mut walker = LiveWalk {
            loops: Vec::new(),
            live_at_match_arm: BTreeMap::new(),
            overflowed: false,
        };
        walker.walk(&function.body, BTreeSet::new(), 0);
        Self {
            ineligible,
            live_at_match_arm: walker.live_at_match_arm,
            overflowed: walker.overflowed,
        }
    }
}

/// A match whose arms select on constants, lowered to one `switch`.
struct SwitchPlan {
    /// The type of the switched value: the subject's, or `i32` for a union tag.
    selector: Type,
    /// Whether the selector is the union tag of the subject.
    tag: bool,
    /// The first arm for each constant.
    cases: BTreeMap<u128, usize>,
    default: Option<usize>,
    /// Whether some arm binds a union payload.
    payloads: bool,
}

/// Maximum decision-tree nodes constructed for a single `match` expression (PS22 / FP-E06).
const MAX_DT_NODES: usize = 192;

/// Maximum times a single guarded arm's guard or an alternative's remaining steps may be emitted
/// across distinct decision-tree leaves, preventing exponential duplication of nested `match`es.
const MAX_DT_TAIL_EMITS: usize = 1;

/// Maximum consecutive list `cons` heads extracted by the single-chunk fast path (PS22 / FP-E15).
const MAX_LIST_CONS_FAST_DEPTH: usize = 8;

/// Projection step inside a pattern binding or decision-tree path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DtPathStep {
    Deref,
    Field(usize),
    UnionPayload(usize),
}

/// Discriminant kind inspected by a decision-tree node (PS22 / FP-E06).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DtTestKind {
    UnionTag { union_id: usize },
    Scalar,
    Length,
}

/// Unique key identifying a pure runtime discriminant along a projection from the match subject.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DtTestKey {
    path: Vec<DtPathStep>,
    kind: DtTestKind,
}

/// One pure leading pattern test normalized for decision-tree compilation.
#[derive(Clone)]
struct DtPureTest {
    key: DtTestKey,
    expr: TypedExpr,
    /// `true` for `== value`, `false` for `>= value` (non-negative lengths only).
    exact: bool,
    value: u128,
}

/// Facts already proven for one `DtTestKey` on the current decision-tree path.
#[derive(Clone, Debug, Default)]
struct DtKnownFact {
    exact: Option<u128>,
    min: u128,
    max_excl: Option<u128>,
    excluded: BTreeSet<u128>,
}

impl DtKnownFact {
    fn check(&self, exact: bool, value: u128) -> DtTestStatus {
        if let Some(known) = self.exact {
            let ok = if exact {
                known == value
            } else {
                known >= value
            };
            return if ok {
                DtTestStatus::Satisfied
            } else {
                DtTestStatus::Impossible
            };
        }
        if exact {
            if self.excluded.contains(&value)
                || value < self.min
                || self.max_excl.is_some_and(|upper| value >= upper)
            {
                DtTestStatus::Impossible
            } else {
                DtTestStatus::Pending
            }
        } else if self.min >= value {
            DtTestStatus::Satisfied
        } else if self.max_excl.is_some_and(|upper| upper <= value) {
            DtTestStatus::Impossible
        } else {
            DtTestStatus::Pending
        }
    }

    fn note_excluded(&mut self, values: impl IntoIterator<Item = u128>, is_length: bool) {
        self.excluded.extend(values);
        if is_length {
            while self.excluded.contains(&self.min) {
                self.min += 1;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DtTestStatus {
    Satisfied,
    Impossible,
    Pending,
}

/// One candidate `(arm, alternative)` row inside a decision-tree node.
#[derive(Clone)]
struct DtRow {
    arm: usize,
    alt: usize,
    tests: Vec<DtPureTest>,
    remaining_step_start: usize,
}

/// Compiled Maranget-style decision tree node (PS22 / FP-E06).
enum DtNode {
    Fail,
    Leaf {
        arm: usize,
        alt: usize,
    },
    Switch {
        key: DtTestKey,
        expr: TypedExpr,
        cases: BTreeMap<u128, DtNode>,
        default: Option<Box<DtNode>>,
    },
    LengthGe {
        expr: TypedExpr,
        min: u128,
        yes: Box<DtNode>,
        no: Box<DtNode>,
    },
    TestTail {
        arm: usize,
        alt: usize,
        remaining_step_start: usize,
        on_step_fail: Option<Box<DtNode>>,
        on_guard_fail: Option<Box<DtNode>>,
    },
}

/// Pre-allocated per-arm slots used when decision-tree leaves jump into a shared arm body block.
struct DtArmSlots {
    pointers: BTreeMap<usize, String>,
    slice_slots: BTreeMap<usize, String>,
    temporaries: Vec<Owned>,
    temp_locals: Vec<(usize, String, Type)>,
    ref_bindings: BTreeSet<usize>,
    slice_bindings: BTreeSet<usize>,
}

/// Mutable tracking state while emitting a compiled decision tree.
struct DtEmitState<'a> {
    arms: &'a [TypedMatchArm],
    arm_labels: &'a [String],
    arm_slots: &'a [DtArmSlots],
    failure: &'a str,
    unreachable_label: &'a str,
    used_arms: BTreeSet<usize>,
    used_failure: bool,
    used_unreachable: bool,
    /// Per-arm queue of `TestTail` blocks deferred until the arm loop emits that arm, keeping
    /// guard checks in source arm order immediately ahead of their own arm body.
    deferred_tails: Vec<std::collections::VecDeque<(String, &'a DtNode)>>,
}

/// Typed projection path from a match subject through `Field` / `UnionPayload` steps.
type TypedProjPath = Vec<(DtPathStep, Type)>;

/// Column priority key for Maranget decision-tree splitting.
type DtColumnScore = (usize, bool, std::cmp::Reverse<usize>);

/// Target of a binding inside a multi-element list `cons` fast-path arm (PS22 / FP-E15).
enum ConsBindingTarget {
    Tail,
    Elem(usize, Vec<(DtPathStep, Type)>),
}

/// Plan for extracting `depth >= 2` consecutive list head elements (and optional tail view)
/// in a single chunk check (PS22 / FP-E15).
struct ListConsBindingPlan {
    element: Type,
    subject_derefs: usize,
    depth: usize,
    need_tail_view: bool,
    targets: Vec<(usize, ConsBindingTarget)>,
}

/// What becomes of the values of the arms of a `match`.
pub(super) enum Arms<'d> {
    /// Each arm returns its value from the body.
    Return,
    /// The values meet in a `phi`. The stack parts that they may have go to the list.
    Meet(Option<&'d mut Vec<Frame>>),
    /// Each arm writes its value to the storage (PR63).
    Store {
        storage: &'d mut Storage,
        framed: bool,
        frames: &'d mut Vec<Frame>,
    },
}

impl FunctionEmitter<'_, '_> {
    fn loop_body(&mut self, body: &TypedExpr, exit: &str, advance: &str) {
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

    pub(super) fn emit_loop_jump(&mut self, breaking: bool) {
        let target = self
            .loop_targets
            .last()
            .expect("loop context checked before lowering");
        let label = if breaking {
            &target.exit
        } else {
            &target.advance
        }
        .clone();
        let scope_base = target.scope_base;
        let temporary_base = target.temporary_base;
        self.drop_on_jump(
            temporary_base,
            scope_base,
            Some(Exit::Jump(last_use::key(self.current_span))),
        );
        self.jump(&label);
        let dead = self.label();
        self.begin(&dead);
    }

    pub(super) fn emit_return(&mut self, value_expr: &TypedExpr) {
        let base = self.temporaries.len();
        let value = self.with_temp_scope(|this| this.expression(value_expr));
        self.temporaries.truncate(base);
        let exit = Some(Exit::Jump(last_use::key(self.current_span)));
        if let Some(target) = self.ensures_target.clone() {
            self.drop_on_jump(target.temporary_base, target.scope_base, exit);
            self.instruction(format!(
                "store {} {value}, ptr {}",
                self.ty(&value_expr.ty),
                target.slot
            ));
            self.jump(&target.exit);
            let dead = self.label();
            self.begin(&dead);
            return;
        }
        self.drop_on_jump(0, 0, exit);
        self.instruction(format!("ret {} {value}", self.ty(&value_expr.ty)));
        self.note_union_return(value_expr);
        let dead = self.label();
        self.begin(&dead);
    }

    pub(super) fn while_loop(&mut self, condition: &TypedExpr, body: &TypedExpr) {
        let test = self.label();
        let work = self.label();
        let exit = self.label();
        self.jump(&test);
        self.begin(&test);
        let condition = self.with_temp_scope(|this| this.expression(condition));
        self.branch(&condition, &work, &exit);
        self.begin(&work);
        self.loop_body(body, &exit, &test);
        self.jump(&test);
        self.begin(&exit);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn range_loop(
        &mut self,
        local: &Local,
        start: &TypedExpr,
        step: &TypedExpr,
        finish: &TypedExpr,
        body: &TypedExpr,
        descending: bool,
        exclusive: bool,
        start_open: bool,
    ) {
        let first = self.with_temp_scope(|this| this.expression(start));
        let stride = self.with_temp_scope(|this| this.expression(step));
        // ranges.rs (R1, R2) relies on start, step and finish being evaluated once, before the loop.
        let last = self.with_temp_scope(|this| this.expression(finish));
        // A half-open or start-open range keeps the closed range's facts: its bounds are inside
        // `[start, finish]`.
        self.ranges
            .enter_counter(self.module, local, start, step, finish, descending);
        // PS09 (FP-D20): an ascending signed range starting at a non-negative literal (e.g.
        // `0 ..< n`, `1 ..< n`) stays non-negative throughout the loop, so `current + 1` cannot
        // wrap in either signed (`nsw`) or unsigned (`nuw`) arithmetic.
        let nonneg_start = match local.ty {
            Type::Integer(bits, true) if !descending => {
                let signed_max = (1u128 << (bits - 1)) - 1;
                matches!(start.kind, TypedExprKind::Int(v) if v <= signed_max)
            }
            _ => false,
        };
        if start_open {
            let Type::Integer(bits, signed) = local.ty else {
                unreachable!("integer range checked")
            };
            let ty = self.ty(&local.ty);
            let max_bits = if signed {
                (1u128 << (bits - 1)) - 1
            } else {
                u128::MAX >> (128 - bits)
            };
            let join = self.label();
            let after_start = self.label();
            let has_room = self.value(format!("icmp ne {ty} {first}, {max_bits}"));
            self.branch(&has_room, &after_start, &join);
            self.begin(&after_start);
            let first = self.value(format!("add {ty} {first}, 1"));
            if exclusive {
                let last = self.half_open_last(local, step, &first, &stride, &last, &join);
                self.closed_range_loop(
                    local,
                    step,
                    &first,
                    &stride,
                    &last,
                    body,
                    false,
                    nonneg_start,
                );
            } else {
                self.closed_range_loop(
                    local,
                    step,
                    &first,
                    &stride,
                    &last,
                    body,
                    descending,
                    nonneg_start,
                );
            }
            self.jump(&join);
            self.begin(&join);
            return;
        }
        if !exclusive {
            self.closed_range_loop(
                local,
                step,
                &first,
                &stride,
                &last,
                body,
                descending,
                nonneg_start,
            );
            return;
        }
        // A22 `start ..< finish`: an empty range skips the loop, and a non-empty one runs the closed
        // loop up to the value before `finish` in the direction of the step.
        let join = self.label();
        let last = self.half_open_last(local, step, &first, &stride, &last, &join);
        self.closed_range_loop(
            local,
            step,
            &first,
            &stride,
            &last,
            body,
            false,
            nonneg_start,
        );
        self.jump(&join);
        self.begin(&join);
    }

    /// The closed end of a non-empty half-open range, in a block that only a non-empty range
    /// reaches; an empty one branches to `join`. A zero step traps first, as a closed range's does.
    fn half_open_last(
        &mut self,
        local: &Local,
        step: &TypedExpr,
        first: &str,
        stride: &str,
        last: &str,
        join: &str,
    ) -> String {
        let Type::Integer(bits, signed) = local.ty else {
            unreachable!("integer range checked")
        };
        let ty = self.ty(&local.ty);
        let one = matches!(step.kind, TypedExprKind::Int(1));
        let minus_one =
            signed && matches!(step.kind, TypedExprKind::Int(n) if n == u128::MAX >> (128 - bits));
        let mut positive = None;
        let nonempty = if one {
            let order = if signed { "slt" } else { "ult" };
            self.value(format!("icmp {order} {ty} {first}, {last}"))
        } else if minus_one {
            self.value(format!("icmp sgt {ty} {first}, {last}"))
        } else {
            let nonzero = self.value(format!("icmp ne {ty} {stride}, 0"));
            self.guard(&nonzero, TrapKind::RangeStepZero);
            if signed {
                let up = self.value(format!("icmp sgt {ty} {stride}, 0"));
                let below = self.value(format!("icmp slt {ty} {first}, {last}"));
                let above = self.value(format!("icmp sgt {ty} {first}, {last}"));
                let nonempty = self.value(format!("select i1 {up}, i1 {below}, i1 {above}"));
                positive = Some(up);
                nonempty
            } else {
                self.value(format!("icmp ult {ty} {first}, {last}"))
            }
        };
        let prep = self.label();
        self.branch(&nonempty, &prep, join);
        self.begin(&prep);
        // No overflow flags: the non-empty branch keeps `last` away from the type's edge.
        if minus_one {
            return self.value(format!("add {ty} {last}, 1"));
        }
        let below = self.value(format!("sub {ty} {last}, 1"));
        match positive {
            Some(up) => {
                let above = self.value(format!("add {ty} {last}, 1"));
                self.value(format!("select i1 {up}, {ty} {below}, {ty} {above}"))
            }
            None => below,
        }
    }

    /// The loop of a closed range `first .. stride .. last` over `local`, with the three values
    /// already evaluated.
    #[allow(clippy::too_many_arguments)]
    fn closed_range_loop(
        &mut self,
        local: &Local,
        step: &TypedExpr,
        first: &str,
        stride: &str,
        last: &str,
        body: &TypedExpr,
        descending: bool,
        nonneg_start: bool,
    ) {
        let (first, stride, last) = (first.to_owned(), stride.to_owned(), last.to_owned());
        let Type::Integer(bits, signed) = local.ty else {
            unreachable!("integer range checked")
        };
        debug_assert!(
            !descending || matches!(step.kind, TypedExprKind::Int(1)),
            "downto steps by the literal 1"
        );
        let ty = self.ty(&local.ty);
        let one = !descending && matches!(step.kind, TypedExprKind::Int(1));
        // Counts down by one: `downto` in any integer type, or a signed range with the step `-1`.
        let minus_one = descending
            || signed
                && matches!(step.kind, TypedExprKind::Int(n) if n == u128::MAX >> (128 - bits));
        let test = self.label();
        let work = self.label();
        let advance = self.label();
        let exit = self.label();
        let current = self.fresh();
        let next = self.fresh();
        self.bind_local(local, &first);
        if bits < 64 && (one || minus_one) {
            self.narrow_range_loop(local, &first, &last, minus_one, body);
            return;
        }
        if one || minus_one {
            let latch = self.label();
            let step = self.increment_block(&advance);
            let order = match (signed, minus_one) {
                (true, false) => "sle",
                (true, true) => "sge",
                (false, false) => "ule",
                (false, true) => "uge",
            };
            let nonempty = self.value(format!("icmp {order} {ty} {first}, {last}"));
            let entry = self.block.clone();
            self.branch(&nonempty, &work, &exit);
            self.begin(&work);
            self.instruction(format!(
                "{current} = phi {ty} [ {first}, %{entry} ], [ {next}, %{step} ]"
            ));
            self.set_counter(local, &current);
            self.loop_body(body, &exit, &latch);
            self.jump(&latch);
            self.begin(&latch);
            // Test the inclusive endpoint before incrementing, including MIN/MAX.
            let done = self.value(format!("icmp eq {ty} {current}, {last}"));
            self.branch(&done, &exit, &advance);
            self.begin(&advance);
            // `first` is on the right side of `last` (`nonempty`) and `current` has not reached
            // `last`, so the step stays between them: the signed view cannot overflow, and an
            // unsigned counter cannot pass 0 or its maximum (R1).
            let flags = Flags {
                nsw: signed,
                nuw: !signed || (nonneg_start && one),
            };
            let (operation, stride) = match (signed, descending) {
                (false, true) => ("sub", "1"),
                (true, true) => ("add", "-1"),
                (_, false) => ("add", stride.as_str()),
            };
            self.audit_step(&step, operation, bits, &current, stride, flags);
            let words = self.flag_text(flags);
            self.instruction(format!(
                "{next} = {operation} {words}{ty} {current}, {stride}"
            ));
            self.jump(&work);
            if bits == 64 {
                self.hint_loop(body);
            }
        } else {
            let nonzero = self.value(format!("icmp ne {ty} {stride}, 0"));
            self.guard(&nonzero, TrapKind::RangeStepZero);
            let positive = if signed {
                self.value(format!("icmp sgt {ty} {stride}, 0"))
            } else {
                "true".into()
            };
            let entry = self.block.clone();
            self.jump(&test);
            self.begin(&test);
            self.instruction(format!(
                "{current} = phi {ty} [ {first}, %{entry} ], [ {next}, %{advance} ]"
            ));
            let low = self.value(format!(
                "icmp {} {ty} {current}, {last}",
                if signed { "sle" } else { "ule" }
            ));
            let within = if signed {
                let high = self.value(format!("icmp sge {ty} {current}, {last}"));
                self.value(format!("select i1 {positive}, i1 {low}, i1 {high}"))
            } else {
                low
            };
            self.branch(&within, &work, &exit);
            self.begin(&work);
            self.set_counter(local, &current);
            self.loop_body(body, &exit, &advance);
            self.jump(&advance);
            self.begin(&advance);
            let intrinsic = format!(
                "@llvm.{}add.with.overflow.i{bits}",
                if signed { "s" } else { "u" }
            );
            self.intrinsics
                .insert(format!("declare {{ {ty}, i1 }} {intrinsic}({ty}, {ty})"));
            let sum = self.value(format!(
                "call {{ {ty}, i1 }} {intrinsic}({ty} {current}, {ty} {stride})"
            ));
            self.instruction(format!("{next} = extractvalue {{ {ty}, i1 }} {sum}, 0"));
            let overflow = self.value(format!("extractvalue {{ {ty}, i1 }} {sum}, 1"));
            self.branch(&overflow, &exit, &test);
        }
        self.begin(&exit);
    }

    /// Gives the counter `local`, which `bind_local` has bound, its value for one iteration.
    fn set_counter(&mut self, local: &Local, value: &str) {
        match self.ssa_locals.get_mut(&local.id) {
            Some(held) => value.clone_into(held),
            None => self.instruction(format!(
                "store {} {value}, ptr {}",
                self.ty(&local.ty),
                self.locals[&local.id]
            )),
        }
    }

    fn narrow_range_loop(
        &mut self,
        local: &Local,
        first: &str,
        last: &str,
        descending: bool,
        body: &TypedExpr,
    ) {
        let Type::Integer(_, signed) = local.ty else {
            unreachable!()
        };
        let extension = if signed { "sext" } else { "zext" };
        let ty = self.ty(&local.ty);
        let first = self.value(format!("{extension} {ty} {first} to i64"));
        let last = self.value(format!("{extension} {ty} {last} to i64"));
        let entry = self.block.clone();
        let test = self.label();
        let work = self.label();
        let advance = self.label();
        let step = self.increment_block(&advance);
        let exit = self.label();
        let current = self.fresh();
        let next = self.fresh();
        self.jump(&test);
        self.begin(&test);
        self.instruction(format!(
            "{current} = phi i64 [ {first}, %{entry} ], [ {next}, %{step} ]"
        ));
        let valid = self.value(format!(
            "icmp {} i64 {current}, {last}",
            if descending { "sge" } else { "sle" }
        ));
        self.branch(&valid, &work, &exit);
        self.begin(&work);
        let narrowed = self.value(format!("trunc i64 {current} to {ty}"));
        self.set_counter(local, &narrowed);
        self.loop_body(body, &exit, &advance);
        self.jump(&advance);
        self.begin(&advance);
        // A narrow range's first out-of-range value still fits i64, including signed/unsigned extrema.
        // `current` is between the two extended endpoints, so the i64 step cannot overflow when read
        // as signed, and it cannot when read as unsigned either while an unsigned counter counts up;
        // counting down past 0 reaches -1, which wraps when read as unsigned (R2).
        let stride = if descending { "-1" } else { "1" };
        let flags = Flags {
            nsw: true,
            nuw: !signed && !descending,
        };
        self.audit_increment(&step, 64, &current, stride, flags);
        let words = self.flag_text(flags);
        self.instruction(format!("{next} = add {words}i64 {current}, {stride}"));
        self.jump(&test);
        self.begin(&exit);
    }

    pub(super) fn for_each(&mut self, local: &Local, source: &TypedExpr, body: &TypedExpr) {
        let (stable_string_slot, collection, frames) =
            if let Some((slot, loaded)) = self.stable_string_place_load(source) {
                (Some(slot), loaded, Vec::new())
            } else {
                let (v, f) = self.read_operand(source);
                (None, v, f)
            };
        // A temporary collection that a `return` or exception can escape must live in an outer
        // scope so body locals (which may borrow its elements for their `Drop`) drop before it
        // (GC59).
        let scoped_source = (stable_string_slot.is_none()
            && !self.is_place(source)
            && source.ty.needs_drop(&self.module.types())
            && (self.has_early_return || !self.try_targets.is_empty()))
        .then(|| {
            self.forget_temporary(&collection);
            let slot = self.spill(&source.ty, &collection);
            if !frames.is_empty() {
                self.frame_slots.insert(slot.clone(), frames.clone());
            }
            if self.is_unowned_ssa(&source.ty, &collection) && self.try_targets.is_empty() {
                self.unowned_slots.insert(slot.clone());
            }
            self.scopes.push(vec![Owned::temporary(&slot, &source.ty)]);
        });
        let word = self.string_word(&source.ty, &collection);
        let data = if let Some(slot) = &stable_string_slot {
            self.string_data_from_ptr(slot, &collection, &word)
        } else {
            self.string_data(&source.ty, &collection, &word)
        };
        let length = self.string_count(&source.ty, &word);
        self.borrowed_locals.insert(local.id);
        self.loop_items.insert(local.id);
        if let Type::List(element) = &source.ty {
            self.list_loop_control(
                element,
                &data,
                &length,
                |emitter, pointer, exit, advance| {
                    emitter.bind_storage(local.id, pointer.to_owned());
                    emitter.loop_body(body, exit, advance);
                },
            );
        } else if self.marks_length(&source.ty) {
            // A unit of a Latin-1 string is a byte: the loop variable points at a widened copy in one slot that
            // each iteration overwrites. That is sound because the checker ends a borrow of the variable with its
            // iteration (`ForEach` in ownership_control.rs).
            let latin1 = self.string_is_latin1(&word);
            let slot = self.slot(&local.ty);
            // PS11 (FP-K01): hoist the Latin-1 vs UTF-16 width-tag check outside the loop so
            // neither path tests the encoding tag per character and LLVM vectorizes the Latin-1
            // `i8` loop and UTF-16 `i16` loop directly.
            if !self.overflow_counted
                && self.debug_scope.is_none()
                && self.globals.coverage.is_none()
                && Self::expr_node_budget_ok(body, 128)
            {
                let l1_entry = self.label();
                let u16_entry = self.label();
                let done = self.label();
                self.branch(&latin1, &l1_entry, &u16_entry);

                let saved_moved = self.moved_slots.clone();
                let saved_locals = self.locals.clone();
                let saved_ssa = self.ssa_locals.clone();
                let saved_unowned = self.unowned_slots.clone();
                let saved_frames = self.frame_slots.clone();
                let saved_parts = self.part_slots.clone();
                let saved_closures = self.known_closures.clone();

                self.begin(&l1_entry);
                self.array_loop_control(&length, |emitter, index, exit, advance| {
                    let pointer = emitter.value(format!(
                        "getelementptr inbounds i8, ptr {data}, i64 {index}"
                    ));
                    let byte = emitter.value(format!("load i8, ptr {pointer}"));
                    let widened = emitter.value(format!("zext i8 {byte} to i16"));
                    emitter.instruction(format!("store i16 {widened}, ptr {slot}"));
                    emitter.bind_storage(local.id, slot.clone());
                    emitter.loop_body(body, exit, advance);
                });
                self.jump(&done);

                self.moved_slots = saved_moved.clone();
                self.locals = saved_locals.clone();
                self.ssa_locals = saved_ssa.clone();
                self.unowned_slots = saved_unowned.clone();
                self.frame_slots = saved_frames.clone();
                self.part_slots = saved_parts.clone();
                self.known_closures = saved_closures.clone();

                self.begin(&u16_entry);
                self.array_loop_control(&length, |emitter, index, exit, advance| {
                    let pointer = emitter.value(format!(
                        "getelementptr inbounds i16, ptr {data}, i64 {index}"
                    ));
                    emitter.bind_storage(local.id, pointer);
                    emitter.loop_body(body, exit, advance);
                });
                self.jump(&done);

                self.moved_slots = saved_moved;
                self.locals = saved_locals;
                self.ssa_locals = saved_ssa;
                self.unowned_slots = saved_unowned;
                self.frame_slots = saved_frames;
                self.part_slots = saved_parts;
                self.known_closures = saved_closures;
                self.begin(&done);
            } else {
                self.array_loop_control(&length, |emitter, index, exit, advance| {
                    let pointer = emitter.string_unit_pointer(&latin1, &data, index, &slot);
                    emitter.bind_storage(local.id, pointer);
                    emitter.loop_body(body, exit, advance);
                });
            }
        } else {
            self.array_loop_control(&length, |emitter, index, exit, advance| {
                let pointer = emitter.element_pointer(&local.ty, &data, index);
                emitter.bind_storage(local.id, pointer);
                emitter.loop_body(body, exit, advance);
            });
        }
        self.loop_items.remove(&local.id);
        self.borrowed_locals.remove(&local.id);
        if scoped_source.is_some() {
            let scope = self.scopes.pop().expect("for_each source scope");
            self.drop_scope(&scope);
        } else {
            self.release_operand(source, &collection, &frames);
        }
    }

    /// Recognizes arms that only compare the subject, or a union subject's tag, with constants.
    fn switch_plan(&self, local: &Local, arms: &[TypedMatchArm]) -> Option<SwitchPlan> {
        let tag = match local.ty {
            Type::Integer(..) | Type::Bool | Type::Unit | Type::Char | Type::Utf8Char => false,
            Type::Union(..) => true,
            _ => return None,
        };
        let subject =
            |value: &TypedExpr| matches!(value.kind, TypedExprKind::Local(id) if id == local.id);
        let mut cases = BTreeMap::new();
        let mut default = None;
        let mut payloads = false;
        for (index, arm) in arms.iter().enumerate() {
            if arm.guard.is_some() {
                return None;
            }
            // Switched arms bind storage at the same address in every alternative.
            let mut paths = BTreeMap::new();
            for alternative in &arm.alternatives {
                for (binding, value) in &alternative.bindings {
                    let path = Self::binding_path(value, local.id)?;
                    payloads |= !path.is_empty();
                    if paths.entry(binding.id).or_insert_with(|| path.clone()) != &path {
                        return None;
                    }
                }
                let condition = match alternative.steps.as_slice() {
                    [] => None,
                    [PatternStep::Test(condition)] => Some(&condition.kind),
                    _ => return None,
                };
                match condition {
                    None | Some(TypedExprKind::Bool(true)) => {
                        default.get_or_insert(index);
                    }
                    Some(TypedExprKind::Binary(BinaryOp::Equal, left, right))
                        if match &left.kind {
                            TypedExprKind::UnionTag(value) => tag && subject(value),
                            _ => !tag && subject(left),
                        } =>
                    {
                        let constant = match right.kind {
                            TypedExprKind::Int(n) => n,
                            TypedExprKind::Bool(b) => u128::from(b),
                            TypedExprKind::Unit => 0,
                            _ => return None,
                        };
                        if default.is_none() {
                            cases.entry(constant).or_insert(index);
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(SwitchPlan {
            selector: if tag {
                Type::Integer(32, true)
            } else {
                local.ty.clone()
            },
            tag,
            cases,
            default,
            payloads,
        })
    }

    /// The storage path of a pattern binding below the subject or its union payload storage,
    /// with the type that each step projects from.
    fn binding_path(value: &TypedExpr, subject: usize) -> Option<Vec<(Option<usize>, Type)>> {
        match &value.kind {
            TypedExprKind::Local(id) if *id == subject => Some(Vec::new()),
            TypedExprKind::UnionPayload { value: union, .. } if matches!(union.kind, TypedExprKind::Local(id) if id == subject) => {
                Some(vec![(None, union.ty.clone())])
            }
            TypedExprKind::Field(record, index) => {
                let mut path = Self::binding_path(record, subject)?;
                path.push((Some(*index), record.ty.clone()));
                Some(path)
            }
            _ => None,
        }
    }

    /// Whether a union tag `switch` covers every declared case without a default arm (PR67 D5).
    fn covers_all_cases(&self, plan: &SwitchPlan, ty: &Type) -> bool {
        plan.tag
            && plan.default.is_none()
            && matches!(ty, Type::Union(id, _) if plan.cases.len() == self.module.unions[*id].cases.len())
    }

    /// The switched value of `matched`: the value itself, or its union tag.
    fn selector(&mut self, plan: &SwitchPlan, matched: &TypedExpr) -> String {
        if plan.tag {
            self.union_tag(matched)
        } else {
            self.expression_mode(matched, false)
        }
    }

    fn constant_result(expression: &TypedExpr) -> Option<String> {
        match &expression.kind {
            TypedExprKind::Int(value) => Some(value.to_string()),
            TypedExprKind::Bool(value) => Some(u8::from(*value).to_string()),
            TypedExprKind::Unit => Some("0".into()),
            TypedExprKind::Block { bindings, result } if bindings.is_empty() => {
                Self::constant_result(result)
            }
            _ => None,
        }
    }

    fn lookup_match(
        &mut self,
        local: &Local,
        matched: &TypedExpr,
        arms: &[TypedMatchArm],
        result_type: &Type,
    ) -> Option<String> {
        // A table has no block per arm to count coverage in.
        if !matches!(result_type, Type::Integer(..) | Type::Bool | Type::Unit) || self.counted {
            return None;
        }
        let plan = self.switch_plan(local, arms)?;
        if plan.payloads {
            return None;
        }
        let default = Self::constant_result(&arms[plan.default?].body)?;
        let cases = &plan.cases;
        let first = *cases.keys().next()?;
        let last = *cases.keys().next_back()?;
        let width = last.checked_sub(first)?.checked_add(1)?;
        if !(4..=256).contains(&width) || width > (cases.len() as u128) * 2 {
            return None;
        }
        let width = (width as usize).next_power_of_two();
        let mut constants = vec![default.clone(); width];
        for (key, arm) in cases {
            constants[(key - first) as usize] = Self::constant_result(&arms[*arm].body)?;
        }
        let source = self.with_temp_scope(|this| this.selector(&plan, matched));
        let source_type = self.ty(&plan.selector);
        let offset = self.value(format!("sub {source_type} {source}, {first}"));
        let valid = self.value(format!("icmp ule {source_type} {offset}, {}", width - 1));
        let yes = self.label();
        let no = self.label();
        let merge = self.label();
        self.branch(&valid, &yes, &no);
        self.begin(&yes);
        let index = match plan.selector {
            Type::Integer(64, _) => offset,
            Type::Integer(128, _) => self.value(format!("trunc i128 {offset} to i64")),
            _ => self.value(format!("zext {source_type} {offset} to i64")),
        };
        let ty = self.ty(result_type);
        let rhs = format!(
            "private unnamed_addr constant [{width} x {ty}] [{}]",
            constants
                .into_iter()
                .map(|value| format!("{ty} {value}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let name = self.globals.define_numbered("@tz.match.table.", rhs);
        let (ity, idx) = self.static_index(&index);
        let pointer = self.value(format!(
            "getelementptr inbounds [{width} x {ty}], ptr {name}, {ity} 0, {ity} {idx}"
        ));
        let result = self.value(format!("load {ty}, ptr {pointer}"));
        let result_block = self.block.clone();
        self.jump(&merge);
        self.begin(&no);
        self.jump(&merge);
        self.begin(&merge);
        Some(self.value(format!(
            "phi {ty} [ {result}, %{result_block} ], [ {default}, %{no} ]"
        )))
    }

    /// Classifies a `match` subject type (after peeling any `ref` / `ref mut` layers) for
    /// PR28 length-switch + unaligned word-trie lowering.
    fn seq_subject(mut ty: &Type) -> Option<(SeqKind, usize)> {
        let mut derefs = 0;
        while let Type::Reference(inner, _) = ty {
            derefs += 1;
            ty = inner;
        }
        let kind = match ty {
            Type::String => SeqKind::Utf16,
            Type::Utf8String => SeqKind::Utf8,
            Type::Array(element) if **element == Type::Integer(8, false) => SeqKind::Bytes,
            _ => return None,
        };
        Some((kind, derefs))
    }

    fn subject_derefs(mut expr: &TypedExpr, subject: usize) -> Option<usize> {
        let mut derefs = 0;
        while let TypedExprKind::Dereference(inner) = &expr.kind {
            derefs += 1;
            expr = inner;
        }
        matches!(expr.kind, TypedExprKind::Local(id) if id == subject).then_some(derefs)
    }

    fn seq_binding_path(expr: &TypedExpr, subject: usize) -> Option<SeqBindingPath> {
        if let Some(derefs) = Self::subject_derefs(expr, subject) {
            return Some(SeqBindingPath::Subject(derefs));
        }
        if let TypedExprKind::Index(base, index) = &expr.kind
            && let Some(derefs) = Self::subject_derefs(base, subject)
            && let TypedExprKind::Int(i) = index.kind
            && let Ok(i) = usize::try_from(i)
        {
            return Some(SeqBindingPath::ByteIndex(derefs, i));
        }
        None
    }

    fn extract_seq_literal(
        alternative: &crate::check::PatternAlternative,
        subject: usize,
        kind: SeqKind,
        derefs: usize,
    ) -> Option<SeqLiteral> {
        match kind {
            SeqKind::Utf16 => {
                let [PatternStep::Test(condition)] = alternative.steps.as_slice() else {
                    return None;
                };
                let TypedExprKind::Binary(BinaryOp::Equal, left, right) = &condition.kind else {
                    return None;
                };
                if Self::subject_derefs(left, subject) != Some(derefs) {
                    return None;
                }
                let TypedExprKind::String(StringLiteral::Utf16(units)) = &right.kind else {
                    return None;
                };
                Some(SeqLiteral::Utf16(units.clone()))
            }
            SeqKind::Utf8 => {
                let [PatternStep::Test(condition)] = alternative.steps.as_slice() else {
                    return None;
                };
                let TypedExprKind::Binary(BinaryOp::Equal, left, right) = &condition.kind else {
                    return None;
                };
                if Self::subject_derefs(left, subject) != Some(derefs) {
                    return None;
                }
                let TypedExprKind::String(StringLiteral::Utf8(text)) = &right.kind else {
                    return None;
                };
                Some(SeqLiteral::Bytes(text.as_bytes().to_vec()))
            }
            SeqKind::Bytes => {
                if let [PatternStep::Test(condition)] = alternative.steps.as_slice()
                    && let TypedExprKind::Binary(BinaryOp::Equal, left, right) = &condition.kind
                    && Self::subject_derefs(left, subject) == Some(derefs)
                    && let TypedExprKind::ByteString(bytes) = &right.kind
                {
                    return Some(SeqLiteral::Bytes(bytes.to_vec()));
                }
                let (first, rest) = alternative.steps.split_first()?;
                let PatternStep::Test(len_cond) = first else {
                    return None;
                };
                let TypedExprKind::Binary(BinaryOp::Equal, len_lhs, len_rhs) = &len_cond.kind
                else {
                    return None;
                };
                let TypedExprKind::Length(target) = &len_lhs.kind else {
                    return None;
                };
                if Self::subject_derefs(target, subject) != Some(derefs) {
                    return None;
                }
                let TypedExprKind::Int(expected_len) = len_rhs.kind else {
                    return None;
                };
                let expected_len = usize::try_from(expected_len).ok()?;
                if rest.len() != expected_len {
                    return None;
                }
                let mut bytes = Vec::with_capacity(expected_len);
                for (expected_index, step) in rest.iter().enumerate() {
                    let PatternStep::Test(elem_cond) = step else {
                        return None;
                    };
                    let TypedExprKind::Binary(BinaryOp::Equal, elem_lhs, elem_rhs) =
                        &elem_cond.kind
                    else {
                        return None;
                    };
                    let TypedExprKind::Index(base, idx) = &elem_lhs.kind else {
                        return None;
                    };
                    if Self::subject_derefs(base, subject) != Some(derefs) {
                        return None;
                    }
                    if !matches!(idx.kind, TypedExprKind::Int(i) if i == expected_index as u128) {
                        return None;
                    }
                    let TypedExprKind::Int(byte) = elem_rhs.kind else {
                        return None;
                    };
                    bytes.push(u8::try_from(byte).ok()?);
                }
                Some(SeqLiteral::Bytes(bytes))
            }
        }
    }

    fn extract_seq_arm(
        arm: &TypedMatchArm,
        subject: usize,
        kind: SeqKind,
        derefs: usize,
    ) -> Option<Vec<SeqLiteral>> {
        if arm.alternatives.is_empty() {
            return None;
        }
        let mut paths = BTreeMap::new();
        let mut literals = Vec::with_capacity(arm.alternatives.len());
        for alternative in &arm.alternatives {
            for (binding, value) in &alternative.bindings {
                let path = Self::seq_binding_path(value, subject)?;
                if paths.entry(binding.id).or_insert_with(|| path.clone()) != &path {
                    return None;
                }
            }
            literals.push(Self::extract_seq_literal(
                alternative,
                subject,
                kind,
                derefs,
            )?);
        }
        Some(literals)
    }

    /// Plans length-switch + word-trie dispatch runs across pure literal arms of a `string`,
    /// `utf8string`, or `[ubyte]` match (PR28). Guarded literal arms form singleton runs so guard
    /// side effects and fallthrough order match sequential evaluation exactly.
    fn seq_dispatch_plan(
        &mut self,
        local: &Local,
        arms: &[TypedMatchArm],
    ) -> Option<SeqDispatchPlan> {
        let (kind, derefs) = Self::seq_subject(&local.ty)?;
        let compact =
            kind == SeqKind::Utf16 && self.globals.strings == strings::StringForm::Compact;
        let mut runs = BTreeMap::new();
        let mut body_labels = BTreeMap::new();
        let mut index = 0;
        while index < arms.len() {
            let Some(first_literals) = Self::extract_seq_arm(&arms[index], local.id, kind, derefs)
            else {
                index += 1;
                continue;
            };
            let start = index;
            let mut collected = vec![(index, first_literals)];
            index += 1;
            if arms[start].guard.is_none() {
                while index < arms.len() && arms[index].guard.is_none() {
                    let Some(literals) =
                        Self::extract_seq_arm(&arms[index], local.id, kind, derefs)
                    else {
                        break;
                    };
                    collected.push((index, literals));
                    index += 1;
                }
            }
            let end = index;
            let mut buckets: BTreeMap<u64, Vec<(Vec<u8>, usize)>> = BTreeMap::new();
            let mut latin1_buckets: BTreeMap<u64, Vec<(Vec<u8>, usize)>> = BTreeMap::new();
            let mut seen: BTreeSet<(u64, Vec<u8>)> = BTreeSet::new();
            let mut seen_latin1: BTreeSet<(u64, Vec<u8>)> = BTreeSet::new();
            for (arm_index, literals) in collected {
                for literal in literals {
                    match literal {
                        SeqLiteral::Bytes(bytes) => {
                            let key = bytes.len() as u64;
                            if seen.insert((key, bytes.clone())) {
                                buckets.entry(key).or_default().push((bytes, arm_index));
                            }
                        }
                        SeqLiteral::Utf16(units) => {
                            let len_key = units.len() as u64;
                            let mut utf16_bytes = Vec::with_capacity(units.len() * 2);
                            for unit in &units {
                                utf16_bytes.extend_from_slice(&unit.to_le_bytes());
                            }
                            if seen.insert((len_key, utf16_bytes.clone())) {
                                buckets
                                    .entry(len_key)
                                    .or_default()
                                    .push((utf16_bytes, arm_index));
                            }
                            // In compact mode a runtime non-empty `string` whose units are all <= 0xFF
                            // may be stored either as Latin-1 bytes or as UTF-16 code units.
                            // The empty string always carries word `0` (UTF-16 path).
                            if compact && !units.is_empty() && units.iter().all(|&u| u <= 0xFF) {
                                let latin1_bytes: Vec<u8> =
                                    units.iter().map(|&u| u as u8).collect();
                                if seen_latin1.insert((len_key, latin1_bytes.clone())) {
                                    latin1_buckets
                                        .entry(len_key)
                                        .or_default()
                                        .push((latin1_bytes, arm_index));
                                }
                            }
                        }
                    }
                }
            }
            for arm_index in start..end {
                body_labels.insert(arm_index, self.label());
            }
            runs.insert(
                start,
                SeqRun {
                    end,
                    buckets,
                    latin1_buckets,
                },
            );
        }
        (!runs.is_empty()).then_some(SeqDispatchPlan {
            kind,
            runs,
            body_labels,
        })
    }

    fn load_seq_header(&mut self, local: &Local, kind: SeqKind) -> (String, String) {
        let mut value = if let Some(held) = self.ssa_locals.get(&local.id) {
            held.clone()
        } else {
            self.value(format!(
                "load {}, ptr {}",
                self.ty(&local.ty),
                self.locals[&local.id]
            ))
        };
        let mut ty = &local.ty;
        while let Type::Reference(inner, _) = ty {
            // Shared slices `ref [T]` and borrowed `ref utf8string` are already passed as descriptors.
            if !ty.is_descriptor_ref() {
                value = self.value(format!("load {}, ptr {value}", self.ty(inner)));
            }
            ty = inner;
        }
        let aggregate = match kind {
            SeqKind::Utf16 => "%tz.string",
            SeqKind::Utf8 => "%tz.utf8string",
            SeqKind::Bytes => "%tz.array",
        };
        let word = self.value(format!("extractvalue {aggregate} {value}, 1"));
        let data = if kind == SeqKind::Utf16 {
            self.string_data(&Type::String, &value, &word)
        } else if kind == SeqKind::Utf8 && !local.ty.is_descriptor_ref() {
            self.string_data(&Type::Utf8String, &value, &word)
        } else {
            self.value(format!("extractvalue {aggregate} {value}, 0"))
        };
        (data, word)
    }

    fn le_word(bytes: &[u8], offset: usize, width: usize) -> u64 {
        let mut word = 0u64;
        for i in 0..width {
            word |= u64::from(bytes[offset + i]) << (i * 8);
        }
        word
    }

    fn load_unaligned_word(&mut self, data: &str, offset: usize, width: usize) -> String {
        let ptr = if offset == 0 {
            data.to_owned()
        } else {
            self.value(format!(
                "getelementptr inbounds i8, ptr {data}, i64 {offset}"
            ))
        };
        let ty = format!("i{}", width * 8);
        if width == 1 {
            self.value(format!("load i8, ptr {ptr}"))
        } else {
            self.value(format!("load {ty}, ptr {ptr}, align 1"))
        }
    }

    /// Chooses an in-bounds `(offset, width)` word probe (`width` in {1, 2, 4, 8},
    /// `offset + width <= total_len`) that splits `candidates` into the largest number of groups.
    fn choose_discriminant(candidates: &[(&[u8], usize)], verified: &[bool]) -> (usize, usize) {
        let total_len = candidates[0].0.len();
        let unverified_lo = verified.iter().position(|&v| !v).unwrap();
        let unverified_hi = verified.iter().rposition(|&v| !v).unwrap() + 1;
        let span = unverified_hi - unverified_lo;
        let max_w = if total_len >= 8 {
            8
        } else if total_len >= 4 {
            4
        } else if total_len >= 2 {
            2
        } else {
            1
        };
        let span_w = if span >= 5 {
            8
        } else if span >= 3 {
            4
        } else if span == 2 {
            2
        } else {
            1
        };
        let width = max_w.min(span_w);
        let max_off = total_len - width;
        let first = candidates[0].0;
        let diff_positions: Vec<usize> = (0..total_len)
            .filter(|&pos| {
                candidates[1..]
                    .iter()
                    .any(|(bytes, _)| bytes[pos] != first[pos])
            })
            .collect();
        let mut offsets = BTreeSet::new();
        offsets.insert(unverified_lo.min(max_off));
        offsets.insert(unverified_hi.saturating_sub(width));
        for &pos in diff_positions.iter().take(16).chain(diff_positions.last()) {
            offsets.insert(((pos / width) * width).min(max_off));
            offsets.insert(pos.min(max_off));
            offsets.insert((pos + 1).saturating_sub(width));
        }
        let mut best = None;
        for offset in offsets {
            let mut values = BTreeSet::new();
            for &(bytes, _) in candidates {
                values.insert(Self::le_word(bytes, offset, width));
            }
            let distinct = values.len();
            if distinct < 2 {
                continue;
            }
            let newly_verified = (offset..offset + width).filter(|&p| !verified[p]).count();
            let split_sides = usize::from((0..offset).any(|p| !verified[p]))
                + usize::from((offset + width..total_len).any(|p| !verified[p]));
            let score = (
                distinct,
                newly_verified,
                std::cmp::Reverse(split_sides),
                std::cmp::Reverse(offset),
            );
            let replace = match best {
                None => true,
                Some((best_score, _)) => score > best_score,
            };
            if replace {
                best = Some((score, offset));
            }
        }
        let (_, offset) = best.expect("distinct equal-length candidates differ at some byte");
        (offset, width)
    }

    /// Covers `[lo, hi)` with in-bounds `(offset, width)` loads (`offset + width <= total_len`),
    /// using overlapping loads inside `[0, total_len)` when that minimizes load count and keeps
    /// a uniform register width.
    fn plan_interval_loads(
        lo: usize,
        hi: usize,
        total_len: usize,
        loads: &mut Vec<(usize, usize)>,
    ) {
        let mut pos = lo;
        let mut used_width = 0usize;
        while pos < hi {
            let rem = hi - pos;
            if rem >= 8 {
                loads.push((pos, 8));
                used_width = used_width.max(8);
                pos += 8;
            } else if rem >= 5 {
                if total_len >= 8 {
                    loads.push((hi.saturating_sub(8), 8));
                    used_width = used_width.max(8);
                    pos = hi;
                } else {
                    loads.push((pos, 4));
                    loads.push((hi - 4, 4));
                    used_width = used_width.max(4);
                    pos = hi;
                }
            } else if rem == 4 {
                loads.push((pos, 4));
                used_width = used_width.max(4);
                pos += 4;
            } else if rem == 3 {
                if total_len >= 4 {
                    loads.push((hi.saturating_sub(4), 4));
                    used_width = used_width.max(4);
                    pos = hi;
                } else {
                    loads.push((0, 2));
                    loads.push((1, 2));
                    used_width = used_width.max(2);
                    pos = hi;
                }
            } else if rem == 2 {
                if used_width >= 8 && total_len >= 8 && hi >= 8 {
                    loads.push((hi - 8, 8));
                } else if used_width >= 4 && total_len >= 4 && hi >= 4 {
                    loads.push((hi - 4, 4));
                } else {
                    loads.push((pos, 2));
                }
                pos = hi;
            } else {
                if used_width >= 8 && total_len >= 8 && hi >= 8 {
                    loads.push((hi - 8, 8));
                } else if used_width >= 4 && total_len >= 4 && hi >= 4 {
                    loads.push((hi - 4, 4));
                } else if used_width >= 2 && total_len >= 2 && hi >= 2 {
                    loads.push((hi - 2, 2));
                } else {
                    loads.push((pos, 1));
                }
                pos = hi;
            }
        }
    }

    fn emit_seq_leaf(
        &mut self,
        data: &str,
        expected: &[u8],
        verified: &[bool],
        target: &str,
        fallback: &str,
    ) {
        let total_len = expected.len();
        let mut intervals = Vec::new();
        let mut pos = 0;
        while pos < total_len {
            if verified[pos] {
                pos += 1;
                continue;
            }
            let lo = pos;
            while pos < total_len && !verified[pos] {
                pos += 1;
            }
            intervals.push((lo, pos));
        }
        if intervals.is_empty() {
            self.jump(target);
            return;
        }
        let first = intervals[0].0;
        let last = intervals.last().unwrap().1;
        let span = last - first;
        let total_unverified: usize = intervals.iter().map(|(lo, hi)| hi - lo).sum();
        let mut loads = Vec::new();
        if total_unverified <= INLINE_SEQ_COMPARE_MAX {
            for &(lo, hi) in &intervals {
                Self::plan_interval_loads(lo, hi, total_len, &mut loads);
            }
        }
        if (loads.is_empty() || loads.len() > 4) && span <= INLINE_SEQ_COMPARE_MAX {
            loads.clear();
            Self::plan_interval_loads(first, last, total_len, &mut loads);
        }
        if loads.is_empty() || loads.len() > 4 {
            let slice = &expected[first..last];
            let escaped: String = slice.iter().map(|byte| format!("\\{byte:02X}")).collect();
            let global = self.globals.define_numbered(
                "@tz.match.bytes.",
                format!(
                    "private unnamed_addr constant [{} x i8] c\"{escaped}\"",
                    slice.len()
                ),
            );
            let ptr = if first == 0 {
                data.to_owned()
            } else {
                self.value(format!(
                    "getelementptr inbounds i8, ptr {data}, i64 {first}"
                ))
            };
            let equal = if self.globals.wasm {
                let lhs = self.value(format!(
                    "insertvalue %tz.utf8string zeroinitializer, ptr {ptr}, 0"
                ));
                let lhs = self.value(format!("insertvalue %tz.utf8string {lhs}, i64 {span}, 1"));
                let rhs = self.value(format!(
                    "insertvalue %tz.utf8string zeroinitializer, ptr {global}, 0"
                ));
                let rhs = self.value(format!("insertvalue %tz.utf8string {rhs}, i64 {span}, 1"));
                self.value(format!(
                    "call i1 @tz.utf8string.equal(%tz.utf8string {lhs}, %tz.utf8string {rhs})"
                ))
            } else {
                self.intrinsics
                    .insert("declare i32 @memcmp(ptr, ptr, i64)".to_owned());
                let order = self.value(format!(
                    "call i32 @memcmp(ptr {ptr}, ptr {global}, i64 {span})"
                ));
                self.value(format!("icmp eq i32 {order}, 0"))
            };
            self.branch(&equal, target, fallback);
            return;
        }
        if loads.len() == 1 {
            let (offset, width) = loads[0];
            debug_assert!(offset + width <= total_len);
            let loaded = self.load_unaligned_word(data, offset, width);
            let expected_word = Self::le_word(expected, offset, width);
            let ty = format!("i{}", width * 8);
            let equal = self.value(format!("icmp eq {ty} {loaded}, {expected_word}"));
            self.branch(&equal, target, fallback);
            return;
        }
        let max_width = loads.iter().map(|&(_, w)| w).max().unwrap();
        let acc_ty = format!("i{}", max_width * 8);
        let mut acc: Option<String> = None;
        for (offset, width) in loads {
            debug_assert!(offset + width <= total_len);
            let loaded = self.load_unaligned_word(data, offset, width);
            let expected_word = Self::le_word(expected, offset, width);
            let ty = format!("i{}", width * 8);
            let mut diff = self.value(format!("xor {ty} {loaded}, {expected_word}"));
            if width < max_width {
                diff = self.value(format!("zext {ty} {diff} to {acc_ty}"));
            }
            acc = Some(match acc {
                None => diff,
                Some(prev) => self.value(format!("or {acc_ty} {prev}, {diff}")),
            });
        }
        let diff = acc.unwrap();
        let equal = self.value(format!("icmp eq {acc_ty} {diff}, 0"));
        self.branch(&equal, target, fallback);
    }

    fn emit_seq_trie(
        &mut self,
        data: &str,
        candidates: &[(&[u8], usize)],
        verified: &[bool],
        body_labels: &BTreeMap<usize, String>,
        fallback: &str,
    ) {
        debug_assert!(!candidates.is_empty());
        if candidates.len() == 1 {
            let (expected, arm) = candidates[0];
            self.emit_seq_leaf(data, expected, verified, &body_labels[&arm], fallback);
            return;
        }
        let (offset, width) = Self::choose_discriminant(candidates, verified);
        let word = self.load_unaligned_word(data, offset, width);
        let mut groups: BTreeMap<u64, Vec<(&[u8], usize)>> = BTreeMap::new();
        for &(bytes, arm) in candidates {
            groups
                .entry(Self::le_word(bytes, offset, width))
                .or_default()
                .push((bytes, arm));
        }
        let mut next_verified = verified.to_vec();
        for slot in &mut next_verified[offset..offset + width] {
            *slot = true;
        }
        let all_done = next_verified.iter().all(|&v| v);
        let word_ty = format!("i{}", width * 8);
        let mut branches = Vec::with_capacity(groups.len());
        for (key, group) in groups {
            if group.len() == 1 && all_done {
                branches.push((key, body_labels[&group[0].1].clone(), None));
            } else {
                let label = self.label();
                branches.push((key, label, Some(group)));
            }
        }
        self.instruction(format!("switch {word_ty} {word}, label %{fallback} ["));
        for (key, target, _) in &branches {
            self.instruction(format!("  {word_ty} {key}, label %{target}"));
        }
        self.instruction("]");
        for (_, label, group) in branches {
            let Some(group) = group else {
                continue;
            };
            self.begin(&label);
            self.emit_seq_trie(data, &group, &next_verified, body_labels, fallback);
        }
    }

    fn emit_seq_length_switch(
        &mut self,
        data: &str,
        length: &str,
        buckets: &BTreeMap<u64, Vec<(Vec<u8>, usize)>>,
        body_labels: &BTreeMap<usize, String>,
        fallback: &str,
    ) {
        let mut cases = Vec::with_capacity(buckets.len());
        for (&key, candidates) in buckets {
            if candidates.len() == 1 && candidates[0].0.is_empty() {
                cases.push((key, body_labels[&candidates[0].1].clone(), None));
            } else {
                let label = self.label();
                cases.push((key, label, Some(candidates.as_slice())));
            }
        }
        self.instruction(format!("switch i64 {length}, label %{fallback} ["));
        for (key, target, _) in &cases {
            self.instruction(format!("  i64 {key}, label %{target}"));
        }
        self.instruction("]");
        for (_, label, candidates) in cases {
            let Some(candidates) = candidates else {
                continue;
            };
            self.begin(&label);
            let total_len = candidates[0].0.len();
            let refs: Vec<(&[u8], usize)> = candidates
                .iter()
                .map(|(bytes, arm)| (bytes.as_slice(), *arm))
                .collect();
            let verified = vec![false; total_len];
            self.emit_seq_trie(data, &refs, &verified, body_labels, fallback);
        }
    }

    fn emit_seq_run(
        &mut self,
        local: &Local,
        kind: SeqKind,
        run: &SeqRun,
        body_labels: &BTreeMap<usize, String>,
        fallback: &str,
    ) {
        let (data, word) = self.load_seq_header(local, kind);
        let compact =
            kind == SeqKind::Utf16 && self.globals.strings == strings::StringForm::Compact;
        if compact {
            let latin1 = self.string_is_latin1(&word);
            let length = self.string_count(&Type::String, &word);
            let utf16_label = self.label();
            if run.latin1_buckets.is_empty() {
                self.branch(&latin1, fallback, &utf16_label);
            } else {
                let latin1_label = self.label();
                self.branch(&latin1, &latin1_label, &utf16_label);
                self.begin(&latin1_label);
                self.emit_seq_length_switch(
                    &data,
                    &length,
                    &run.latin1_buckets,
                    body_labels,
                    fallback,
                );
            }
            self.begin(&utf16_label);
            self.emit_seq_length_switch(&data, &length, &run.buckets, body_labels, fallback);
        } else if kind == SeqKind::Utf8 && !local.ty.is_descriptor_ref() && self.uses_sso() {
            let length = self.string_count(&Type::Utf8String, &word);
            self.emit_seq_length_switch(&data, &length, &run.buckets, body_labels, fallback);
        } else {
            self.emit_seq_length_switch(&data, &word, &run.buckets, body_labels, fallback);
        }
    }

    /// Writes an `if` that does not end the body. `arm` evaluates each branch in a scope of its own;
    /// the result is what it returns for them, with the block that each branch ends in. The code goes
    /// on where the two meet.
    pub(super) fn meet_branches<R>(
        &mut self,
        condition: &TypedExpr,
        then_branch: &TypedExpr,
        else_branch: &TypedExpr,
        mut arm: impl FnMut(&mut Self, &TypedExpr) -> R,
    ) -> [(R, String); 2] {
        let test = self.with_temp_scope(|this| this.expression(condition));
        let temporary_base = self.temporaries.len();
        let yes = self.label();
        let no = self.label();
        let merge = self.label();
        self.branch(&test, &yes, &no);
        self.begin(&yes);
        self.cover(crate::coverage::RegionKind::Then, then_branch.span);
        let facts = self.ranges.enter_condition(self.module, condition);
        let then_value = self.with_temp_scope(|this| arm(this, then_branch));
        self.ranges.leave_condition(facts);
        let then_end = self.block.clone();
        self.jump(&merge);
        self.temporaries.truncate(temporary_base);
        self.begin(&no);
        self.cover(crate::coverage::RegionKind::Else, else_branch.span);
        let facts = self.ranges.enter_else_condition(self.module, condition);
        let else_value = self.with_temp_scope(|this| arm(this, else_branch));
        self.ranges.leave_condition(facts);
        let else_end = self.block.clone();
        self.jump(&merge);
        self.temporaries.truncate(temporary_base);
        self.begin(&merge);
        [(then_value, then_end), (else_value, else_end)]
    }

    #[inline(never)]
    pub(super) fn match_expression(
        &mut self,
        local: &Local,
        matched: &TypedExpr,
        arms: &[TypedMatchArm],
        from_let: bool,
        result_type: &Type,
        mut delivery: Arms<'_>,
    ) -> String {
        let tail = matches!(delivery, Arms::Return);
        if let Some(result) = self.lookup_match(local, matched, arms, result_type) {
            debug_assert!(
                !matches!(delivery, Arms::Store { .. }),
                "a table holds numbers"
            );
            if tail {
                self.drop_all();
                let result = self.finish_wrap(result);
                self.instruction(format!("ret {} {result}", self.ty(result_type)));
                return result;
            }
            return result;
        }
        self.scopes.push(Vec::new());
        // A binding takes its value out of the matched local only where this function owns the
        // local. A worker that borrows its parameters (the call of a closure that does not consume
        // its captures, `can_borrow`) and an owned function's captures leave their storage to the
        // caller, so a binding out of them copies, as a read of them does (`clones_on_take`).
        // `LastUses` decides once for the function and every worker of it.
        let lent =
            matches!(matched.kind, TypedExprKind::Local(id) if self.borrowed_locals.contains(&id));
        let mut aliased_let_temps: Vec<Owned> = Vec::new();
        if self.is_place(matched) {
            if from_let {
                self.scopes.push(Vec::new());
            }
            self.bind_alias(local.id, matched);
            self.borrowed_locals.insert(local.id);
            let frames = self.frame_of_place(matched);
            if !frames.is_empty() {
                self.frame_locals.insert(local.id, frames);
            }
            if from_let {
                aliased_let_temps = self.scopes.pop().unwrap();
            }
        } else if !self.store_subject(local, matched, arms, from_let) {
            if from_let {
                self.scopes.push(Vec::new());
            }
            let (value, frames) = self.frame_value(matched);
            let temp_scope = if from_let {
                self.scopes.pop().unwrap()
            } else {
                Vec::new()
            };
            self.bind_local(local, &value);
            self.bind_frames(local, frames);
            if !temp_scope.is_empty() {
                self.drop_scope(&temp_scope);
            }
        }
        let done = self.label();
        let failure = self.label();
        let labels: Vec<_> = arms.iter().map(|_| self.label()).collect();
        // LLVM AArch64 `-O0` GlobalISel lowers `switch i128` jump tables using only the low 64 bits
        // (Apple clang 21.0.0, clang 23.1.7), and the fast backend does not translate switches
        // wider than 64 bits. Keep `switch_plan` unchanged so `lookup_match` still emits tables.
        let switch = self
            .switch_plan(local, arms)
            .filter(|plan| !matches!(plan.selector, Type::Integer(bits, _) if bits > 64));
        let seq_plan = if switch.is_none() {
            self.seq_dispatch_plan(local, arms)
        } else {
            None
        };
        let dt_plan = if switch.is_none() && seq_plan.is_none() {
            self.decision_tree_plan(local, arms)
        } else {
            None
        };
        let dt_arm_slots: Vec<DtArmSlots> = if dt_plan.is_some() {
            self.prepare_dt_arm_slots(arms)
        } else {
            Vec::new()
        };
        let unreachable_label = self.label();
        let mut dt_state = dt_plan.as_ref().map(|_| DtEmitState {
            arms,
            arm_labels: &labels,
            arm_slots: &dt_arm_slots,
            failure: &failure,
            unreachable_label: &unreachable_label,
            used_arms: BTreeSet::new(),
            used_failure: false,
            used_unreachable: false,
            deferred_tails: vec![std::collections::VecDeque::new(); arms.len()],
        });
        if let (Some(root), Some(state)) = (&dt_plan, dt_state.as_mut()) {
            self.emit_dt_node(root, state);
        } else if let Some(plan) = &switch {
            let subject = if plan.tag {
                let slot = self.locals[&local.id].clone();
                let tag = self.load_tag(&local.ty, &slot);
                self.note_tag(&local.ty, &tag);
                tag
            } else if let Some(value) = self.ssa_locals.get(&local.id) {
                value.clone()
            } else {
                self.value(format!(
                    "load {}, ptr {}",
                    self.ty(&plan.selector),
                    self.locals[&local.id]
                ))
            };
            let default = plan
                .default
                .map_or(failure.as_str(), |index| labels[index].as_str());
            self.instruction(format!(
                "switch {} {subject}, label %{default} [",
                self.ty(&plan.selector)
            ));
            for (constant, index) in &plan.cases {
                self.instruction(format!(
                    "  {} {constant}, label %{}",
                    self.ty(&plan.selector),
                    labels[*index]
                ));
            }
            self.instruction("]");
        } else {
            self.jump(&labels[0]);
        }
        let mut incoming = Vec::new();
        let temporary_base = self.temporaries.len();
        for (index, arm) in arms.iter().enumerate() {
            if let Some(state) = dt_state.as_mut() {
                while let Some((tail_label, tail_node)) = state.deferred_tails[index].pop_front() {
                    self.begin(&tail_label);
                    self.emit_dt_node(tail_node, state);
                }
                if !state.used_arms.contains(&index) {
                    continue;
                }
            }
            self.temporaries.truncate(temporary_base);
            let dispatched_by_seq = seq_plan
                .as_ref()
                .and_then(|plan| plan.body_labels.get(&index))
                .cloned();
            if let Some(plan) = &seq_plan
                && let Some(run) = plan.runs.get(&index)
            {
                self.begin(&labels[index]);
                let run_fallback = labels.get(run.end).unwrap_or(&failure);
                self.emit_seq_run(local, plan.kind, run, &plan.body_labels, run_fallback);
            }
            if let Some(body_label) = &dispatched_by_seq {
                self.begin(body_label);
            } else {
                self.begin(&labels[index]);
            }
            let next_arm = labels.get(index + 1).unwrap_or(&failure);
            let bindings = &arm.alternatives[0].bindings;
            self.scopes.push(Vec::new());
            let temporaries = if dt_plan.is_some() {
                for (temp_id, slot, _) in &dt_arm_slots[index].temp_locals {
                    self.bind_storage(*temp_id, slot.clone());
                }
                let temps = dt_arm_slots[index].temporaries.clone();
                self.scopes.last_mut().unwrap().extend(temps.clone());
                temps
            } else {
                let mut prepared = BTreeSet::new();
                for alternative in &arm.alternatives {
                    for step in &alternative.steps {
                        if let PatternStep::Bind(local, _) = step {
                            if prepared.insert(local.id) {
                                // Each alternative stores its own value, so the binding has a slot.
                                self.bind_slot(local, "zeroinitializer");
                            }
                        }
                    }
                }
                self.scopes.last().unwrap().clone()
            };
            let ref_bindings: BTreeSet<usize> = if dt_plan.is_some() {
                dt_arm_slots[index].ref_bindings.clone()
            } else {
                arm.alternatives
                    .iter()
                    .flat_map(|alternative| &alternative.bindings)
                    .filter(|(_, projection)| {
                        matches!(projection.kind, TypedExprKind::Borrow(_, true))
                    })
                    .map(|(binding, _)| binding.id)
                    .collect()
            };
            let slice_bindings: BTreeSet<usize> = if dt_plan.is_some() {
                dt_arm_slots[index].slice_bindings.clone()
            } else {
                arm.alternatives
                    .iter()
                    .flat_map(|alternative| &alternative.bindings)
                    .filter(|(_, projection)| {
                        matches!(projection.kind, TypedExprKind::Slice { .. })
                            || self.is_packed_field(projection)
                    })
                    .map(|(binding, _)| binding.id)
                    .collect()
            };
            let types = self.module.types();
            let tail_handoff = if !lent && !self.ssa_locals.contains_key(&local.id) {
                bindings.iter().find_map(|(binding, projection)| {
                    let depth = last_use::list_tail_depth(projection, local.id)?;
                    // An ownership-promoted non-Copy tail owns the rest of the list even when
                    // `LastUses` exhausts its visit budget and returns empty facts.
                    let owns_non_copy_tail = arm.alternatives.len() == 1
                        && !binding.ty.is_copy(&types)
                        && !crate::check::TypedMatchArm::binding_carries_loans(&binding.ty, &types)
                        && !binding.hides_narrowed()
                        && !arm.borrowed.contains(&binding.id);
                    ((owns_non_copy_tail || self.last_uses.moves_binding(binding.span))
                        && !arm.views(binding, &types)
                        && !self.last_uses.views_readonly_copy(binding.id))
                    .then_some((binding.id, depth))
                })
            } else {
                None
            };
            let mut guard_array_refs: Vec<(&Local, String)> = Vec::new();
            if dt_plan.is_some() {
                // Pattern steps and any guard already succeeded before jumping to `labels[index]`.
                if arm.alternatives.len() == 1 {
                    self.emit_single_alt_bindings(
                        local,
                        &arm.alternatives[0],
                        &ref_bindings,
                        &slice_bindings,
                        tail_handoff,
                        false,
                        &mut guard_array_refs,
                    );
                } else {
                    let slots = &dt_arm_slots[index];
                    for (binding, _) in bindings {
                        if slice_bindings.contains(&binding.id) {
                            let view = self.value(format!(
                                "load {}, ptr {}",
                                self.ty(&binding.ty),
                                slots.slice_slots[&binding.id]
                            ));
                            self.bind_local(binding, &view);
                            continue;
                        }
                        let pointer =
                            self.value(format!("load ptr, ptr {}", slots.pointers[&binding.id]));
                        if ref_bindings.contains(&binding.id) {
                            self.bind_local(binding, &pointer);
                        } else {
                            self.bind_storage(binding.id, pointer);
                        }
                    }
                }
            } else if switch.is_none() && dispatched_by_seq.is_none() {
                let ready = self.label();
                // The block of an only alternative is the one way to the body, so its bindings name
                // their storage there; several alternatives meet through a slot per binding. With
                // debug information an only alternative goes through the slots too: their stores
                // are the code that the line of the `match` has in a `--backend fast` line table.
                let single = arm.alternatives.len() == 1 && self.globals.debug.is_none();
                let pointers: BTreeMap<_, _> = bindings
                    .iter()
                    .filter(|(local, _)| !single && !slice_bindings.contains(&local.id))
                    .map(|(local, _)| {
                        (
                            local.id,
                            self.slot(&Type::Reference(Box::new(local.ty.clone()), false)),
                        )
                    })
                    .collect();
                let slice_slots: BTreeMap<_, _> = bindings
                    .iter()
                    .filter(|(local, _)| !single && slice_bindings.contains(&local.id))
                    .map(|(local, _)| (local.id, self.slot(&local.ty)))
                    .collect();
                for (alt_index, alternative) in arm.alternatives.iter().enumerate() {
                    let no = if alt_index + 1 == arm.alternatives.len() {
                        next_arm.clone()
                    } else {
                        self.label()
                    };
                    for step in &alternative.steps {
                        match step {
                            PatternStep::Bind(local, expression) => {
                                let value = self.expression(expression);
                                self.forget_temporary(&value);
                                self.instruction(format!(
                                    "store {} {value}, ptr {}",
                                    self.ty(&local.ty),
                                    self.locals[&local.id]
                                ));
                            }
                            PatternStep::Test(condition) => {
                                let yes = self.label();
                                let failed = self.label();
                                let condition = self.expression(condition);
                                self.branch(&condition, &yes, &failed);
                                self.begin(&failed);
                                self.clear_pattern_temporaries(&temporaries);
                                self.jump(&no);
                                self.begin(&yes);
                            }
                        }
                    }
                    if single {
                        self.emit_single_alt_bindings(
                            local,
                            alternative,
                            &ref_bindings,
                            &slice_bindings,
                            tail_handoff,
                            arm.guard.is_some(),
                            &mut guard_array_refs,
                        );
                    } else {
                        for (binding, projection) in &alternative.bindings {
                            if slice_bindings.contains(&binding.id) {
                                let view = self.expression_mode(projection, false);
                                self.instruction(format!(
                                    "store {} {view}, ptr {}",
                                    self.ty(&binding.ty),
                                    slice_slots[&binding.id]
                                ));
                                continue;
                            }
                            if ref_bindings.contains(&binding.id) {
                                let pointer = self.expression_mode(projection, false);
                                self.instruction(format!(
                                    "store ptr {pointer}, ptr {}",
                                    pointers[&binding.id]
                                ));
                                continue;
                            }
                            let pointer = self.place(projection);
                            self.instruction(format!(
                                "store ptr {pointer}, ptr {}",
                                pointers[&binding.id]
                            ));
                        }
                    }
                    self.jump(&ready);
                    if alt_index + 1 != arm.alternatives.len() {
                        self.begin(&no);
                    }
                }
                self.begin(&ready);
                for (binding, _) in bindings.iter().filter(|_| !single) {
                    if slice_bindings.contains(&binding.id) {
                        let view = self.value(format!(
                            "load {}, ptr {}",
                            self.ty(&binding.ty),
                            slice_slots[&binding.id]
                        ));
                        self.bind_local(binding, &view);
                        continue;
                    }
                    let pointer = self.value(format!("load ptr, ptr {}", pointers[&binding.id]));
                    if ref_bindings.contains(&binding.id) {
                        if arm.guard.is_some()
                            && matches!(
                                &binding.ty,
                                Type::Reference(inner, true)
                                    if matches!(inner.as_ref(), Type::Array(_) | Type::Utf8String)
                            )
                        {
                            guard_array_refs.push((binding, pointer));
                        } else {
                            self.bind_local(binding, &pointer);
                        }
                    } else {
                        self.bind_storage(binding.id, pointer);
                    }
                }
            } else {
                // Every alternative of a switched arm binds the subject or its payload storage.
                for (binding, projection) in bindings {
                    if slice_bindings.contains(&binding.id) {
                        let view = self.expression_mode(projection, false);
                        self.bind_local(binding, &view);
                    } else {
                        self.bind_alias(binding.id, projection);
                    }
                }
            }
            for (binding, _) in bindings {
                if ref_bindings.contains(&binding.id) || slice_bindings.contains(&binding.id) {
                    continue;
                }
                self.borrowed_locals.insert(binding.id);
                // A binding aliases part of the scrutinee in whichever alternative matched.
                let frames: Vec<Frame> = arm
                    .alternatives
                    .iter()
                    .flat_map(|alternative| &alternative.bindings)
                    .filter(|(other, _)| other.id == binding.id)
                    .flat_map(|(_, projection)| self.frame_of_place(projection))
                    .collect();
                if !frames.is_empty() {
                    self.frame_locals.insert(binding.id, frames);
                }
            }
            if dt_plan.is_none()
                && let Some(guard) = &arm.guard
            {
                // A42 / D32: in `when` guards, exclusive descriptor-backed payload bindings
                // (`ref mut [T]`, `ref mut utf8string`) are typed as shared descriptor refs
                // (`%tz.array`, `%tz.utf8string`), not `ptr`; bind a shared view for the guard
                // and rebind the exclusive `ptr` once the guard passes.
                for (binding, pointer) in &guard_array_refs {
                    let Type::Reference(inner, true) = &binding.ty else {
                        unreachable!()
                    };
                    let shared_ty = Type::Reference(inner.clone(), false);
                    let desc_ty = self.ty(&shared_ty);
                    let view = self.value(format!("load {desc_ty}, ptr {pointer}"));
                    let guard_slot = self.slot(&shared_ty);
                    self.instruction(format!("store {desc_ty} {view}, ptr {guard_slot}"));
                    self.bind_storage(binding.id, guard_slot);
                }
                let condition = self.with_temp_scope(|this| this.expression(guard));
                let success = self.label();
                let failed = self.label();
                self.branch(&condition, &success, &failed);
                self.begin(&failed);
                self.clear_pattern_temporaries(&temporaries);
                self.jump(next_arm);
                self.begin(&success);
                for (binding, pointer) in guard_array_refs {
                    self.bind_local(binding, &pointer);
                }
            }
            self.scopes.push(Vec::new());
            let views: Vec<usize> = bindings
                .iter()
                .filter(|(binding, _)| {
                    arm.views(binding, &types) || self.last_uses.views_readonly_copy(binding.id)
                })
                .map(|(binding, _)| binding.id)
                .collect();
            let (extra_payload_moves, extra_move_owner) = self.movable_union_payload_bindings(
                local,
                matched,
                arm,
                index,
                lent,
                &views,
                &ref_bindings,
                &slice_bindings,
                tail_handoff,
            );
            let mut moved_heads_mask = 0u64;
            for (binding, projection) in bindings {
                if tail_handoff.is_some_and(|(id, _)| id == binding.id) {
                    continue;
                }
                if views.contains(&binding.id)
                    || ref_bindings.contains(&binding.id)
                    || slice_bindings.contains(&binding.id)
                {
                    if self.last_uses.views_readonly_copy(binding.id)
                        && !ref_bindings.contains(&binding.id)
                        && !slice_bindings.contains(&binding.id)
                        && let Some(scope) = self.debug_scope
                        && binding.provenance == crate::syntax::Provenance::User
                        && binding.name != "_"
                        && let Some(pointer) = self.locals.get(&binding.id).cloned()
                        && let Some((_, _, variable, location)) =
                            self.globals
                                .debug_variable(self.module, scope, binding, None)
                    {
                        let dbg_slot = self.fresh();
                        self.allocas
                            .push(format!("{dbg_slot} = alloca ptr, align 8"));
                        let previous =
                            if self.module.inlined.written(binding.span) == Span::default() {
                                None
                            } else {
                                Some(std::mem::replace(&mut self.current_span, binding.span))
                            };
                        self.instruction(format!("store ptr {pointer}, ptr {dbg_slot}"));
                        if let Some(previous) = previous {
                            self.current_span = previous;
                        }
                        self.intrinsics.insert(
                            "declare void @llvm.dbg.declare(metadata, metadata, metadata)".into(),
                        );
                        self.debug_declarations.push(format!(
                            "call void @llvm.dbg.declare(metadata ptr {dbg_slot}, metadata !{variable}, metadata !DIExpression(DW_OP_deref)), !dbg !{location}"
                        ));
                    }
                    // The body keeps reading the matched storage in place (or already holds its
                    // direct payload `ref mut` pointer).
                    continue;
                }
                let expression = TypedExpr {
                    kind: TypedExprKind::Local(binding.id),
                    ty: binding.ty.clone(),
                    span: binding.span,
                };
                let promoted_payload_move = extra_payload_moves.contains(&binding.id);
                let moving_binding = !lent
                    && (self.last_uses.moves_binding(binding.span)
                        || promoted_payload_move
                        || (tail_handoff.is_some()
                            && !binding.ty.is_copy(&types)
                            && !arm.borrowed.contains(&binding.id)));
                if moving_binding {
                    if promoted_payload_move {
                        if let Some(owner) = extra_move_owner {
                            self.make_dynamic(owner);
                        }
                        self.make_dynamic(local.id);
                    }
                    self.moving_bindings.insert(binding.id);
                    if let Some((_, depth)) = tail_handoff
                        && let Some((elem_idx, sub_steps)) =
                            Self::list_elem_projection(projection, local.id, 0)
                        && sub_steps.is_empty()
                        && elem_idx < depth
                        && elem_idx < 64
                    {
                        moved_heads_mask |= 1u64 << elem_idx;
                    }
                }
                let taken = self.take_part(local.id, binding, &expression);
                let value = (!taken).then(|| self.expression(&expression));
                self.moving_bindings.remove(&binding.id);
                let Some(value) = value else {
                    continue;
                };
                self.borrowed_locals.remove(&binding.id);
                self.frame_locals.remove(&binding.id);
                self.bind_local(binding, &value);
            }
            let mut restore_subject_moved = None;
            if let Some((tail_id, depth)) = tail_handoff {
                let (binding, _) = bindings
                    .iter()
                    .find(|(binding, _)| binding.id == tail_id)
                    .expect("tail handoff binding belongs to the arm");
                let subject_slot = self.locals.get(&local.id).cloned();
                let was_moved = subject_slot
                    .as_ref()
                    .is_some_and(|slot| self.moved_slots.contains(slot));
                if !was_moved {
                    restore_subject_moved = subject_slot;
                }
                let subject_expr = TypedExpr {
                    kind: TypedExprKind::Local(local.id),
                    ty: local.ty.clone(),
                    span: binding.span,
                };
                self.moving_bindings.insert(local.id);
                let mut value = self.read_place(&subject_expr, true, true);
                self.moving_bindings.remove(&local.id);
                let Type::List(element) = &local.ty else {
                    unreachable!("a list tail pattern matches a list")
                };
                let element = element.clone();
                let head = self.value(format!("extractvalue %tz.list {value}, 0"));
                let length = self.value(format!("extractvalue %tz.list {value}, 1"));
                value = self.list_pop_front_n(&element, &head, &length, depth, moved_heads_mask);
                self.borrowed_locals.remove(&binding.id);
                self.frame_locals.remove(&binding.id);
                self.bind_local(binding, &value);
            }
            let guard_facts = arm
                .guard
                .as_ref()
                .map(|guard| self.ranges.enter_condition(self.module, guard));
            if !aliased_let_temps.is_empty() {
                self.drop_scope(&aliased_let_temps);
            }
            if !(local.provenance == crate::syntax::Provenance::Generated
                && local.name == "$ce_match")
            {
                self.cover(crate::coverage::RegionKind::Arm, arm.body.span);
            }
            if tail && self.ty(&arm.body.ty) == self.ty(result_type) {
                self.tail(&arm.body);
            } else if tail {
                let _ = self.expression(&arm.body);
                self.instruction("unreachable");
            } else {
                // Several arms are alternatives for the one value (see `slots_bytes`).
                let alternatives = usize::from(arms.len() > 1);
                let value = match &mut delivery {
                    Arms::Meet(Some(frames)) => {
                        self.unmarked_frames += alternatives;
                        let (value, arm_frames) = self.frame_inner(&arm.body);
                        self.unmarked_frames -= alternatives;
                        if self.ty(&arm.body.ty) == self.ty(result_type) {
                            frames.extend(arm_frames);
                        }
                        value
                    }
                    Arms::Store {
                        storage,
                        framed,
                        frames,
                    } if self.ty(&arm.body.ty) == self.ty(result_type) => {
                        let alternatives = if *framed { alternatives } else { 0 };
                        self.unmarked_frames += alternatives;
                        frames.extend(self.store(&arm.body, storage, *framed));
                        self.unmarked_frames -= alternatives;
                        String::new()
                    }
                    _ => self.expression(&arm.body),
                };
                let scope = self.scopes.last().unwrap().clone();
                self.drop_scope(&scope);
                self.drop_scope(&temporaries);
                let incoming_value = if self.ty(&arm.body.ty) == self.ty(result_type) {
                    value.as_str()
                } else {
                    "poison"
                };
                incoming.push(format!("[ {incoming_value}, %{} ]", self.block));
                self.jump(&done);
            }
            if let Some(facts) = guard_facts {
                self.ranges.leave_condition(facts);
            }
            if let Some(slot) = restore_subject_moved {
                self.moved_slots.remove(&slot);
            }
            for id in &views {
                self.borrowed_locals.remove(id);
                self.frame_locals.remove(id);
            }
            self.scopes.pop();
            self.scopes.pop();
        }
        self.temporaries.truncate(temporary_base);
        if let Some(state) = &dt_state {
            if state.used_unreachable {
                self.begin(&unreachable_label);
                self.instruction("unreachable");
            }
            if state.used_failure {
                self.begin(&failure);
                self.emit_trap(TrapKind::PatternMismatch);
                self.instruction("unreachable");
            }
        } else {
            self.begin(&failure);
            if self.globals.tag_facts != TagFacts::Proven
                || !switch
                    .as_ref()
                    .is_some_and(|plan| self.covers_all_cases(plan, &local.ty))
            {
                self.emit_trap(TrapKind::PatternMismatch);
            }
            self.instruction("unreachable");
        }
        self.borrowed_locals.remove(&local.id);
        self.frame_locals.remove(&local.id);
        let scope = self.scopes.pop().unwrap();
        if tail {
            return String::new();
        }
        self.begin(&done);
        if incoming.is_empty() {
            self.instruction("unreachable");
            return "poison".into();
        }
        let result = if matches!(delivery, Arms::Store { .. }) {
            String::new()
        } else {
            self.value(format!(
                "phi {} {}",
                self.ty(result_type),
                incoming.join(", ")
            ))
        };
        self.drop_scope(&scope);
        result
    }

    fn clear_pattern_temporaries(&mut self, temporaries: &[Owned]) {
        for owned in temporaries.iter().rev() {
            self.drop_slot(owned, None);
            let Owned { slot, ty, .. } = owned;
            self.instruction(format!("store {} zeroinitializer, ptr {slot}", self.ty(ty)));
        }
    }

    // -------------------------------------------------------------------------
    // PS22 / FP-E15: single-chunk fast extraction for multi-element list `cons`
    // -------------------------------------------------------------------------

    /// Peels `Type::Reference` layers from a list match subject and returns `(element_type, derefs)`.
    fn list_subject_info(mut ty: &Type) -> Option<(Type, usize)> {
        let mut derefs = 0usize;
        while let Type::Reference(inner, _) = ty {
            derefs += 1;
            ty = inner;
        }
        let Type::List(element) = ty else {
            return None;
        };
        Some(((**element).clone(), derefs))
    }

    /// Returns `Some(depth)` if `expr` is `ListTail^depth(Dereference^derefs(Local(subject)))`
    /// with `depth >= 1` (or `0` when `allow_zero` is true).
    pub(super) fn list_tail_chain(
        mut expr: &TypedExpr,
        subject: usize,
        derefs: usize,
        allow_zero: bool,
    ) -> Option<usize> {
        let mut count = 0usize;
        while let TypedExprKind::ListTail(inner, n) = &expr.kind {
            count = count.checked_add(*n)?;
            expr = inner;
        }
        if Self::subject_derefs(expr, subject) == Some(derefs) && (allow_zero || count > 0) {
            Some(count)
        } else {
            None
        }
    }

    /// Recognizes a projection rooted at element `idx` of a list subject (through `ListTail` +
    /// `Index` and optional inner `Field` / `UnionPayload` projections).
    pub(super) fn list_direct_elem_index(
        expr: &TypedExpr,
        subject: usize,
        derefs: usize,
    ) -> Option<usize> {
        Self::list_elem_projection(expr, subject, derefs)
            .and_then(|(idx, sub_steps)| sub_steps.is_empty().then_some(idx))
    }

    fn list_elem_projection(
        mut expr: &TypedExpr,
        subject: usize,
        derefs: usize,
    ) -> Option<(usize, Vec<(DtPathStep, Type)>)> {
        let mut sub_steps = Vec::new();
        loop {
            match &expr.kind {
                TypedExprKind::Field(base, index) => {
                    sub_steps.push((DtPathStep::Field(*index), base.ty.clone()));
                    expr = base;
                }
                TypedExprKind::UnionPayload { value, case_id } => {
                    sub_steps.push((DtPathStep::UnionPayload(*case_id), value.ty.clone()));
                    expr = value;
                }
                TypedExprKind::Index(base, index) => {
                    let TypedExprKind::Int(offset) = index.kind else {
                        return None;
                    };
                    let offset = usize::try_from(offset).ok()?;
                    let tail_depth = Self::list_tail_chain(base, subject, derefs, true)?;
                    let elem_index = tail_depth.checked_add(offset)?;
                    sub_steps.reverse();
                    return Some((elem_index, sub_steps));
                }
                _ => return None,
            }
        }
    }

    /// Minimum list length proven by the leading `Length` steps of `alternative`.
    fn proven_list_min_len(
        alternative: &crate::check::PatternAlternative,
        subject: usize,
        derefs: usize,
    ) -> usize {
        let mut min_len = 0usize;
        for step in &alternative.steps {
            let PatternStep::Test(cond) = step else {
                continue;
            };
            let TypedExprKind::Binary(op, left, right) = &cond.kind else {
                continue;
            };
            if !matches!(op, BinaryOp::Equal | BinaryOp::GreaterEqual) {
                continue;
            }
            let TypedExprKind::Length(target) = &left.kind else {
                continue;
            };
            let TypedExprKind::Int(n) = right.kind else {
                continue;
            };
            let Ok(n) = usize::try_from(n) else {
                continue;
            };
            if let Some(tail_depth) = Self::list_tail_chain(target, subject, derefs, true)
                && let Some(total) = tail_depth.checked_add(n)
            {
                min_len = min_len.max(total);
            }
        }
        min_len
    }

    /// Builds a single-chunk extraction plan when `alternative` binds elements at depth >= 2 of a
    /// list subject (with optional tail binding at that depth).
    fn list_cons_binding_plan(
        local: &Local,
        alternative: &crate::check::PatternAlternative,
        ref_bindings: &BTreeSet<usize>,
        slice_bindings: &BTreeSet<usize>,
        tail_handoff: Option<(usize, usize)>,
        has_guard: bool,
    ) -> Option<ListConsBindingPlan> {
        let (element, subject_derefs) = Self::list_subject_info(&local.ty)?;
        if alternative.bindings.is_empty() {
            return None;
        }
        let mut tail_depth: Option<usize> = None;
        let mut max_elem = 0usize;
        let mut targets = Vec::with_capacity(alternative.bindings.len());
        let mut need_tail_view = false;
        for (binding, projection) in &alternative.bindings {
            if ref_bindings.contains(&binding.id) || slice_bindings.contains(&binding.id) {
                return None;
            }
            if let Some(depth) = Self::list_tail_chain(projection, local.id, subject_derefs, false)
            {
                if tail_depth.is_some_and(|existing| existing != depth) {
                    return None;
                }
                tail_depth = Some(depth);
                if has_guard || tail_handoff.is_none_or(|(id, _)| id != binding.id) {
                    need_tail_view = true;
                }
                targets.push((binding.id, ConsBindingTarget::Tail));
            } else if let Some((elem_idx, sub_steps)) =
                Self::list_elem_projection(projection, local.id, subject_derefs)
            {
                max_elem = max_elem.max(elem_idx + 1);
                targets.push((binding.id, ConsBindingTarget::Elem(elem_idx, sub_steps)));
            } else {
                return None;
            }
        }
        let depth = tail_depth.unwrap_or(0).max(max_elem);
        if !(2..=MAX_LIST_CONS_FAST_DEPTH).contains(&depth) {
            return None;
        }
        if tail_depth.is_some_and(|d| d != depth) {
            return None;
        }
        if Self::proven_list_min_len(alternative, local.id, subject_derefs) < depth {
            return None;
        }
        Some(ListConsBindingPlan {
            element,
            subject_derefs,
            depth,
            need_tail_view,
            targets,
        })
    }

    /// Binds all pattern variables of a single alternative, using the single-chunk fast path for
    /// multi-element list `cons` patterns when applicable.
    #[allow(clippy::too_many_arguments)]
    fn emit_single_alt_bindings<'a>(
        &mut self,
        local: &Local,
        alternative: &'a crate::check::PatternAlternative,
        ref_bindings: &BTreeSet<usize>,
        slice_bindings: &BTreeSet<usize>,
        tail_handoff: Option<(usize, usize)>,
        has_guard: bool,
        guard_array_refs: &mut Vec<(&'a Local, String)>,
    ) {
        if let Some(plan) = Self::list_cons_binding_plan(
            local,
            alternative,
            ref_bindings,
            slice_bindings,
            tail_handoff,
            has_guard,
        ) {
            let mut list_expr = TypedExpr {
                kind: TypedExprKind::Local(local.id),
                ty: local.ty.clone(),
                span: local.span,
            };
            for _ in 0..plan.subject_derefs {
                let Type::Reference(inner, _) = &list_expr.ty else {
                    unreachable!("subject_derefs matches reference depth")
                };
                let inner_ty = (**inner).clone();
                list_expr = TypedExpr {
                    kind: TypedExprKind::Dereference(Box::new(list_expr)),
                    ty: inner_ty,
                    span: local.span,
                };
            }
            let list_slot = self.place(&list_expr);
            let list_val = self.value(format!("load %tz.list, ptr {list_slot}"));
            let head = self.value(format!("extractvalue %tz.list {list_val}, 0"));
            let length = self.value(format!("extractvalue %tz.list {list_val}, 1"));
            let (ptrs, tail_desc) = self.list_cons_head_pointers(
                &plan.element,
                &head,
                &length,
                plan.depth,
                plan.need_tail_view,
            );
            let tail_slot = tail_desc.map(|desc| {
                let list_ty = Type::List(Box::new(plan.element.clone()));
                let slot = self.slot(&list_ty);
                self.instruction(format!("store %tz.list {desc}, ptr {slot}"));
                slot
            });
            for (binding_id, target) in plan.targets {
                match target {
                    ConsBindingTarget::Tail => {
                        if let Some(slot) = &tail_slot {
                            self.bind_storage(binding_id, slot.clone());
                        }
                    }
                    ConsBindingTarget::Elem(elem_idx, sub_steps) => {
                        let mut ptr = ptrs[elem_idx].clone();
                        for (step, base_ty) in sub_steps {
                            ptr = match step {
                                DtPathStep::Field(field_idx) => {
                                    let indices = self.record_gep_indices(&base_ty, field_idx);
                                    self.value(format!(
                                        "getelementptr inbounds {}, ptr {ptr}, {indices}",
                                        self.ty(&base_ty)
                                    ))
                                }
                                DtPathStep::UnionPayload(case_id) => {
                                    self.payload_pointer_for_case(&base_ty, &ptr, case_id)
                                }
                                DtPathStep::Deref => unreachable!("no deref inside element path"),
                            };
                        }
                        self.bind_storage(binding_id, ptr);
                    }
                }
            }
            return;
        }
        for (binding, projection) in &alternative.bindings {
            if slice_bindings.contains(&binding.id) {
                let view = self.expression_mode(projection, false);
                self.bind_local(binding, &view);
                continue;
            }
            if ref_bindings.contains(&binding.id) {
                let pointer = self.expression_mode(projection, false);
                if has_guard
                    && matches!(
                        &binding.ty,
                        Type::Reference(inner, true)
                            if matches!(inner.as_ref(), Type::Array(_) | Type::Utf8String)
                    )
                {
                    guard_array_refs.push((binding, pointer));
                } else {
                    self.bind_local(binding, &pointer);
                }
                continue;
            }
            if has_guard || tail_handoff.is_none_or(|(id, _)| id != binding.id) {
                self.bind_alias(binding.id, projection);
            }
        }
    }

    // -------------------------------------------------------------------------
    // PS22 / FP-E14: zero-clone payload moves for nested/multi-field/guarded unions
    // -------------------------------------------------------------------------

    /// Extracts a `Field` / `UnionPayload` projection path from `Local(subject)` without crossing
    /// any type with a user `Drop` implementation.
    fn owned_payload_projection(
        expression: &TypedExpr,
        subject: usize,
        types: &crate::check::TypeContext<'_>,
    ) -> Option<Vec<(DtPathStep, Type)>> {
        let mut steps = Vec::new();
        let mut cur = expression;
        loop {
            match &cur.kind {
                TypedExprKind::Local(id) if *id == subject => {
                    steps.reverse();
                    return Some(steps);
                }
                TypedExprKind::Field(base, index) => {
                    if base.ty.has_user_drop(types) {
                        return None;
                    }
                    steps.push((DtPathStep::Field(*index), base.ty.clone()));
                    cur = base;
                }
                TypedExprKind::UnionPayload { value, case_id } => {
                    if value.ty.has_user_drop(types) {
                        return None;
                    }
                    steps.push((DtPathStep::UnionPayload(*case_id), value.ty.clone()));
                    cur = value;
                }
                _ => return None,
            }
        }
    }

    fn path_steps_overlap(a: &[(DtPathStep, Type)], b: &[(DtPathStep, Type)]) -> bool {
        let prefix = a.len().min(b.len());
        (0..prefix).all(|i| a[i].0 == b[i].0)
    }

    /// Returns whether zeroing the subfield at `sub_steps` inside `ty` could touch the niche at
    /// `niche_path` (in physical LLVM field indices).
    fn niche_field_affected(
        &self,
        ty: &Type,
        niche_path: &[usize],
        sub_steps: &[(DtPathStep, Type)],
    ) -> bool {
        if sub_steps.is_empty() || niche_path.is_empty() {
            return true;
        }
        match (&sub_steps[0].0, ty) {
            (DtPathStep::Field(field_idx), Type::Tuple(elements)) => {
                if *field_idx != niche_path[0] {
                    return false;
                }
                self.niche_field_affected(&elements[*field_idx], &niche_path[1..], &sub_steps[1..])
            }
            (DtPathStep::Field(field_idx), Type::Record(id, args)) => {
                let phys = self.field_slot(ty, *field_idx);
                if phys != niche_path[0] {
                    return false;
                }
                let fields = self.module.types().record_fields(*id, args);
                self.niche_field_affected(&fields[*field_idx], &niche_path[1..], &sub_steps[1..])
            }
            (DtPathStep::UnionPayload(_), Type::Union(..)) => {
                if self.module.types().recursive(ty) {
                    // Recursive unions store a heap pointer externally; zeroing inside the heap
                    // node never mutates the outer pointer niche.
                    return false;
                }
                match self.union_layout(ty) {
                    layout::UnionLayout::Common(_) | layout::UnionLayout::General { .. } => {
                        // Tag sits at physical index 0; payload sits at index 1.
                        niche_path[0] != 0
                    }
                    layout::UnionLayout::Niche { payload, .. } => {
                        self.niche_field_affected(&payload, niche_path, &sub_steps[1..])
                    }
                    layout::UnionLayout::Enum | layout::UnionLayout::TagInPadding { .. } => true,
                }
            }
            _ => true,
        }
    }

    /// Returns whether every `needs_drop` part of `ty` is covered by at least one path in
    /// `moved_paths`.
    fn all_needs_drop_covered(&self, ty: &Type, moved_paths: &[&[(DtPathStep, Type)]]) -> bool {
        let types = self.module.types();
        if !ty.needs_drop(&types) {
            return true;
        }
        if moved_paths.iter().any(|path| path.is_empty()) {
            return true;
        }
        match ty {
            Type::Tuple(elements) => elements.iter().enumerate().all(|(idx, elem)| {
                let child_paths: Vec<&[(DtPathStep, Type)]> = moved_paths
                    .iter()
                    .filter_map(|path| match path.first() {
                        Some((DtPathStep::Field(f), _)) if *f == idx => Some(&path[1..]),
                        _ => None,
                    })
                    .collect();
                self.all_needs_drop_covered(elem, &child_paths)
            }),
            Type::Record(id, args) => {
                if ty.has_user_drop(&types) {
                    return false;
                }
                let fields = types.record_fields(*id, args);
                fields.iter().enumerate().all(|(idx, field)| {
                    let child_paths: Vec<&[(DtPathStep, Type)]> = moved_paths
                        .iter()
                        .filter_map(|path| match path.first() {
                            Some((DtPathStep::Field(f), _)) if *f == idx => Some(&path[1..]),
                            _ => None,
                        })
                        .collect();
                    self.all_needs_drop_covered(field, &child_paths)
                })
            }
            _ => false,
        }
    }

    /// PS22 / FP-E14: identifies `Copy + needs_drop` pattern bindings inside owned union payloads
    /// (multi-field, nested, recursive, or guarded) that can be moved directly after the guard
    /// passes without cloning, while preserving niche/padding/drop invariants.
    #[allow(clippy::too_many_arguments)]
    fn movable_union_payload_bindings(
        &self,
        local: &Local,
        matched: &TypedExpr,
        arm: &TypedMatchArm,
        arm_index: usize,
        lent: bool,
        views: &[usize],
        ref_bindings: &BTreeSet<usize>,
        slice_bindings: &BTreeSet<usize>,
        tail_handoff: Option<(usize, usize)>,
    ) -> (BTreeSet<usize>, Option<usize>) {
        if lent || self.ssa_locals.contains_key(&local.id) {
            return (BTreeSet::new(), None);
        }
        let types = self.module.types();
        let bindings = &arm.alternatives[0].bindings;
        let mut candidates: BTreeSet<usize> = BTreeSet::new();
        for (binding, _) in bindings {
            if !binding.ty.is_copy(&types)
                || !binding.ty.needs_drop(&types)
                || binding.retags_payload()
                || arm.borrowed.contains(&binding.id)
                || views.contains(&binding.id)
                || ref_bindings.contains(&binding.id)
                || slice_bindings.contains(&binding.id)
                || tail_handoff.is_some_and(|(id, _)| id == binding.id)
                || self.last_uses.moves_binding(binding.span)
            {
                continue;
            }
            candidates.insert(binding.id);
        }
        if candidates.is_empty() {
            return (BTreeSet::new(), None);
        }
        let owner = if !self.is_place(matched) {
            if Self::expr_mentions_local(&arm.body, local.id) {
                return (BTreeSet::new(), None);
            }
            Some(local.id)
        } else if let TypedExprKind::Local(root_id) = matched.kind {
            if self.borrowed_locals.contains(&root_id)
                || self
                    .scalar_param_values
                    .keys()
                    .any(|(id, _)| *id == root_id)
                || !self.is_local_dead_in_match_arm(root_id, local.id, arm_index)
            {
                return (BTreeSet::new(), None);
            }
            Some(root_id)
        } else {
            return (BTreeSet::new(), None);
        };

        // Precompute projection paths per alternative and validate disjointness + TagInPadding.
        let mut alt_paths: Vec<BTreeMap<usize, TypedProjPath>> =
            Vec::with_capacity(arm.alternatives.len());
        let mut alt_all_paths: Vec<Vec<(usize, Option<TypedProjPath>)>> =
            Vec::with_capacity(arm.alternatives.len());
        for alternative in &arm.alternatives {
            let mut map = BTreeMap::new();
            let mut all = Vec::with_capacity(alternative.bindings.len());
            for (binding, projection) in &alternative.bindings {
                let base = match &projection.kind {
                    TypedExprKind::Borrow(inner, _) | TypedExprKind::Slice { value: inner, .. } => {
                        inner
                    }
                    _ => projection,
                };
                let path = Self::owned_payload_projection(base, local.id, &types);
                if let Some(p) = &path
                    && !ref_bindings.contains(&binding.id)
                    && !slice_bindings.contains(&binding.id)
                {
                    map.insert(binding.id, p.clone());
                }
                all.push((binding.id, path));
            }
            alt_paths.push(map);
            alt_all_paths.push(all);
        }

        candidates.retain(|&cand_id| {
            let (binding, _) = bindings.iter().find(|(b, _)| b.id == cand_id).unwrap();
            let is_non_recursive_union =
                matches!(binding.ty, Type::Union(..)) && !types.recursive(&binding.ty);
            for (alt_idx, map) in alt_paths.iter().enumerate() {
                let Some(path) = map.get(&cand_id) else {
                    return false;
                };
                let has_union_step = path
                    .iter()
                    .any(|(step, _)| matches!(step, DtPathStep::UnionPayload(_)));
                if !has_union_step {
                    return false;
                }
                // Avoid zeroing a non-recursive union directly inside a `TagInPadding` parent
                // where the parent tag could reside in the child's padding bytes.
                if is_non_recursive_union
                    && path.iter().any(|(step, base_ty)| {
                        matches!(step, DtPathStep::UnionPayload(_))
                            && !types.recursive(base_ty)
                            && matches!(
                                self.union_layout(base_ty),
                                layout::UnionLayout::TagInPadding { .. }
                            )
                    })
                {
                    return false;
                }
                for (other_id, other_path) in &alt_all_paths[alt_idx] {
                    if *other_id == cand_id {
                        continue;
                    }
                    let Some(other_path) = other_path else {
                        return false;
                    };
                    if Self::path_steps_overlap(path, other_path) {
                        return false;
                    }
                }
            }
            true
        });

        // Fixed-point niche check: zeroing a subfield that overlaps a `Niche` union's niche byte
        // is safe only when every `needs_drop` part of that niche payload is also moved out.
        let already_moved: BTreeSet<usize> = bindings
            .iter()
            .filter(|(b, _)| {
                !views.contains(&b.id)
                    && !ref_bindings.contains(&b.id)
                    && !slice_bindings.contains(&b.id)
                    && b.ty.needs_drop(&types)
                    && (!b.ty.is_copy(&types) || self.last_uses.moves_binding(b.span))
            })
            .map(|(b, _)| b.id)
            .collect();
        loop {
            let mut removed = Vec::new();
            for &cand_id in &candidates {
                let mut ok = true;
                'alts: for map in &alt_paths {
                    let path = &map[&cand_id];
                    for (step_idx, (step, union_ty)) in path.iter().enumerate() {
                        if !matches!(step, DtPathStep::UnionPayload(_)) || types.recursive(union_ty)
                        {
                            continue;
                        }
                        if let layout::UnionLayout::Niche { niche, payload, .. } =
                            self.union_layout(union_ty)
                        {
                            let sub_steps = &path[step_idx + 1..];
                            if !sub_steps.is_empty()
                                && self.niche_field_affected(&payload, &niche.field_path, sub_steps)
                            {
                                let prefix = &path[..=step_idx];
                                let moved_sub_paths: Vec<&[(DtPathStep, Type)]> = map
                                    .iter()
                                    .filter(|(other_id, _)| {
                                        candidates.contains(other_id)
                                            || already_moved.contains(other_id)
                                    })
                                    .filter_map(|(_, other_path)| {
                                        if other_path.len() >= prefix.len()
                                            && (0..prefix.len())
                                                .all(|i| other_path[i].0 == prefix[i].0)
                                        {
                                            Some(&other_path[prefix.len()..])
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                if !self.all_needs_drop_covered(&payload, &moved_sub_paths) {
                                    ok = false;
                                    break 'alts;
                                }
                            }
                        }
                    }
                }
                if !ok {
                    removed.push(cand_id);
                }
            }
            if removed.is_empty() {
                break;
            }
            for id in removed {
                candidates.remove(&id);
            }
        }
        (candidates, owner)
    }

    fn place_root_local_id(mut expr: &TypedExpr) -> Option<usize> {
        loop {
            match &expr.kind {
                TypedExprKind::Local(id) => return Some(*id),
                TypedExprKind::Field(inner, _)
                | TypedExprKind::Index(inner, _)
                | TypedExprKind::ListTail(inner, _)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::Borrow(inner, _)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Slice { value: inner, .. }
                | TypedExprKind::UnionPayload { value: inner, .. } => expr = inner,
                _ => return None,
            }
        }
    }

    fn expr_mentions_local(root: &TypedExpr, target: usize) -> bool {
        let mut stack = vec![root];
        while let Some(expr) = stack.pop() {
            if matches!(expr.kind, TypedExprKind::Local(id) if id == target) {
                return true;
            }
            stack.extend(expr.children());
        }
        false
    }

    /// Exact single-variable backward liveness check proving `target` is never read during
    /// `arm_index`'s body or on any path after the `match` identified by `match_local_id`.
    /// Queries the lazily cached per-function liveness analysis for whether `target` is eligible
    /// and dead on entry to arm `arm_index` of the match owning `match_local_id`.
    fn is_local_dead_in_match_arm(
        &self,
        target: usize,
        match_local_id: usize,
        arm_index: usize,
    ) -> bool {
        let cache = self
            .match_arm_dead
            .get_or_init(|| MatchArmDeadCache::compute(self.function, self.module));
        !cache.overflowed
            && !cache.ineligible.contains(&target)
            && cache
                .live_at_match_arm
                .get(&(match_local_id, arm_index))
                .is_some_and(|live| !live.contains(&target))
    }

    // -------------------------------------------------------------------------
    // PS22 / FP-E06: Maranget-style decision tree switch lowering
    // -------------------------------------------------------------------------

    /// Extracts a pure projection path (`Deref` / `Field` / `UnionPayload`) from `Local(subject)`.
    fn dt_extract_path(mut expr: &TypedExpr, subject: usize) -> Option<Vec<DtPathStep>> {
        let mut steps = Vec::new();
        loop {
            match &expr.kind {
                TypedExprKind::Local(id) if *id == subject => {
                    steps.reverse();
                    return Some(steps);
                }
                TypedExprKind::Dereference(inner) => {
                    steps.push(DtPathStep::Deref);
                    expr = inner;
                }
                TypedExprKind::Field(inner, index) => {
                    steps.push(DtPathStep::Field(*index));
                    expr = inner;
                }
                TypedExprKind::UnionPayload { value, case_id } => {
                    steps.push(DtPathStep::UnionPayload(*case_id));
                    expr = value;
                }
                _ => return None,
            }
        }
    }

    /// Extracts a pure switchable test from `step`, normalizing `Length(ListTail^k(p))` into
    /// `Length(p)` with an offset `k`.
    fn dt_extract_pure_test(step: &PatternStep, subject: usize) -> Option<DtPureTest> {
        let PatternStep::Test(cond) = step else {
            return None;
        };
        let TypedExprKind::Binary(op, left, right) = &cond.kind else {
            return None;
        };
        match op {
            BinaryOp::Equal => match &left.kind {
                TypedExprKind::UnionTag(inner) => {
                    let Type::Union(union_id, _) = inner.ty else {
                        return None;
                    };
                    let TypedExprKind::Int(case_id) = right.kind else {
                        return None;
                    };
                    let path = Self::dt_extract_path(inner, subject)?;
                    Some(DtPureTest {
                        key: DtTestKey {
                            path,
                            kind: DtTestKind::UnionTag { union_id },
                        },
                        expr: (**inner).clone(),
                        exact: true,
                        value: case_id,
                    })
                }
                TypedExprKind::Length(inner) => {
                    let TypedExprKind::Int(n) = right.kind else {
                        return None;
                    };
                    let mut base = inner.as_ref();
                    let mut extra = 0u128;
                    while let TypedExprKind::ListTail(next, k) = &base.kind {
                        extra = extra.checked_add(*k as u128)?;
                        base = next;
                    }
                    let total = n.checked_add(extra)?;
                    let path = Self::dt_extract_path(base, subject)?;
                    Some(DtPureTest {
                        key: DtTestKey {
                            path,
                            kind: DtTestKind::Length,
                        },
                        expr: base.clone(),
                        exact: true,
                        value: total,
                    })
                }
                _ => {
                    let switchable = matches!(
                        left.ty,
                        Type::Integer(bits, _) if bits <= 64
                    ) || matches!(
                        left.ty,
                        Type::Bool | Type::Unit | Type::Char | Type::Utf8Char
                    );
                    if !switchable {
                        return None;
                    }
                    let constant = match right.kind {
                        TypedExprKind::Int(n) => n,
                        TypedExprKind::Bool(b) => u128::from(b),
                        TypedExprKind::Unit => 0,
                        _ => return None,
                    };
                    let path = Self::dt_extract_path(left, subject)?;
                    Some(DtPureTest {
                        key: DtTestKey {
                            path,
                            kind: DtTestKind::Scalar,
                        },
                        expr: (**left).clone(),
                        exact: true,
                        value: constant,
                    })
                }
            },
            BinaryOp::GreaterEqual => {
                let TypedExprKind::Length(inner) = &left.kind else {
                    return None;
                };
                let TypedExprKind::Int(n) = right.kind else {
                    return None;
                };
                let mut base = inner.as_ref();
                let mut extra = 0u128;
                while let TypedExprKind::ListTail(next, k) = &base.kind {
                    extra = extra.checked_add(*k as u128)?;
                    base = next;
                }
                let total = n.checked_add(extra)?;
                let path = Self::dt_extract_path(base, subject)?;
                Some(DtPureTest {
                    key: DtTestKey {
                        path,
                        kind: DtTestKind::Length,
                    },
                    expr: base.clone(),
                    exact: false,
                    value: total,
                })
            }
            _ => None,
        }
    }

    /// Returns whether every enclosing `UnionPayload` along `path` has already been proven in
    /// `known` so evaluating `path` cannot dereference an unvalidated union payload.
    fn dt_path_is_ready(path: &[DtPathStep], known: &BTreeMap<DtTestKey, DtKnownFact>) -> bool {
        for (idx, step) in path.iter().enumerate() {
            if let DtPathStep::UnionPayload(case_id) = *step {
                let parent_path = &path[..idx];
                let proven = known.iter().any(|(k, fact)| {
                    matches!(k.kind, DtTestKind::UnionTag { .. })
                        && k.path == parent_path
                        && fact.exact == Some(case_id as u128)
                });
                if !proven {
                    return false;
                }
            }
        }
        true
    }

    fn dt_has_branch(node: &DtNode) -> bool {
        match node {
            DtNode::Switch { .. } | DtNode::LengthGe { .. } => true,
            DtNode::TestTail {
                on_step_fail,
                on_guard_fail,
                ..
            } => {
                on_step_fail.as_deref().is_some_and(Self::dt_has_branch)
                    || on_guard_fail.as_deref().is_some_and(Self::dt_has_branch)
            }
            DtNode::Fail | DtNode::Leaf { .. } => false,
        }
    }

    /// Compiles `arms` into a Maranget-style decision tree when `arms.len() >= 2` and debug info
    /// is disabled, returning `None` if no switch/branch deduplication applies or the node/guard
    /// budget is exceeded.
    fn decision_tree_plan(&self, local: &Local, arms: &[TypedMatchArm]) -> Option<DtNode> {
        if arms.len() < 2 || self.globals.debug.is_some() {
            return None;
        }
        let mut rows = Vec::new();
        for (arm_idx, arm) in arms.iter().enumerate() {
            for (alt_idx, alt) in arm.alternatives.iter().enumerate() {
                let mut tests = Vec::new();
                let mut step_idx = 0;
                while step_idx < alt.steps.len() {
                    if let Some(pure) = Self::dt_extract_pure_test(&alt.steps[step_idx], local.id) {
                        tests.push(pure);
                        step_idx += 1;
                    } else {
                        break;
                    }
                }
                // Deduplicate/strengthen repeated `Length >=` tests on the same key (e.g. `>= 1`
                // followed by `>= 2` from `a :: b :: rest`).
                let mut compacted: Vec<DtPureTest> = Vec::with_capacity(tests.len());
                for test in tests {
                    if !test.exact
                        && let Some(prev) = compacted
                            .iter_mut()
                            .find(|prev| !prev.exact && prev.key == test.key)
                    {
                        prev.value = prev.value.max(test.value);
                        continue;
                    }
                    compacted.push(test);
                }
                rows.push(DtRow {
                    arm: arm_idx,
                    alt: alt_idx,
                    tests: compacted,
                    remaining_step_start: step_idx,
                });
            }
        }
        let mut budget = MAX_DT_NODES;
        let mut guard_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut step_counts: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let known = BTreeMap::new();
        let tree = self.build_dt_node(
            arms,
            rows,
            &known,
            &mut budget,
            &mut guard_counts,
            &mut step_counts,
        )?;
        Self::dt_has_branch(&tree).then_some(tree)
    }

    fn specialize_dt_rows(rows: &[DtRow], known: &BTreeMap<DtTestKey, DtKnownFact>) -> Vec<DtRow> {
        let mut out = Vec::with_capacity(rows.len());
        'rows: for row in rows {
            let mut remaining = Vec::with_capacity(row.tests.len());
            for test in &row.tests {
                if let Some(fact) = known.get(&test.key) {
                    match fact.check(test.exact, test.value) {
                        DtTestStatus::Satisfied => continue,
                        DtTestStatus::Impossible => continue 'rows,
                        DtTestStatus::Pending => remaining.push(test.clone()),
                    }
                } else {
                    remaining.push(test.clone());
                }
            }
            out.push(DtRow {
                arm: row.arm,
                alt: row.alt,
                tests: remaining,
                remaining_step_start: row.remaining_step_start,
            });
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_dt_node(
        &self,
        arms: &[TypedMatchArm],
        rows: Vec<DtRow>,
        known: &BTreeMap<DtTestKey, DtKnownFact>,
        budget: &mut usize,
        guard_counts: &mut BTreeMap<usize, usize>,
        step_counts: &mut BTreeMap<(usize, usize), usize>,
    ) -> Option<DtNode> {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;

        let rows = Self::specialize_dt_rows(&rows, known);
        let Some(first) = rows.first() else {
            return Some(DtNode::Fail);
        };

        if first.tests.is_empty() {
            let arm = &arms[first.arm];
            let has_remaining_steps =
                first.remaining_step_start < arm.alternatives[first.alt].steps.len();
            let has_guard = arm.guard.is_some();
            if !has_remaining_steps && !has_guard {
                return Some(DtNode::Leaf {
                    arm: first.arm,
                    alt: first.alt,
                });
            }
            if has_guard {
                let count = guard_counts.entry(first.arm).or_insert(0);
                *count += 1;
                if *count > MAX_DT_TAIL_EMITS {
                    return None;
                }
            }
            if has_remaining_steps {
                let count = step_counts.entry((first.arm, first.alt)).or_insert(0);
                *count += 1;
                if *count > MAX_DT_TAIL_EMITS {
                    return None;
                }
            }
            let on_step_fail = if has_remaining_steps {
                Some(Box::new(self.build_dt_node(
                    arms,
                    rows[1..].to_vec(),
                    known,
                    budget,
                    guard_counts,
                    step_counts,
                )?))
            } else {
                None
            };
            let on_guard_fail = if has_guard {
                // Guard failure skips remaining alternatives of the same arm.
                let next_rows: Vec<DtRow> =
                    rows.iter().filter(|r| r.arm > first.arm).cloned().collect();
                Some(Box::new(self.build_dt_node(
                    arms,
                    next_rows,
                    known,
                    budget,
                    guard_counts,
                    step_counts,
                )?))
            } else {
                None
            };
            return Some(DtNode::TestTail {
                arm: first.arm,
                alt: first.alt,
                remaining_step_start: first.remaining_step_start,
                on_step_fail,
                on_guard_fail,
            });
        }

        // Choose the best ready pure test from row 0 (Maranget needed-column heuristic).
        let mut best: Option<(DtColumnScore, &DtPureTest)> = None;
        for (pos, test) in first.tests.iter().enumerate() {
            if !Self::dt_path_is_ready(&test.key.path, known) {
                continue;
            }
            let leading_users = rows
                .iter()
                .take_while(|row| row.tests.iter().any(|t| t.key == test.key))
                .count();
            let score = (leading_users, test.exact, std::cmp::Reverse(pos));
            if best.is_none_or(|(best_score, _)| score > best_score) {
                best = Some((score, test));
            }
        }
        let (_, chosen) = best?;
        let key = chosen.key.clone();
        let expr = chosen.expr.clone();

        // Gather exact constants tested against `key`. For `UnionTag` and `Length`, collect all
        // exact constants across `rows` so switches cover every arm's cases (enabling PR67
        // exhaustive `unreachable` defaults and `[]` / `[x]` / `x :: y :: rest` single switches).
        // For general scalars, stop at the first wildcard row to avoid splitting behind `_`.
        let mut exact_values: BTreeSet<u128> = BTreeSet::new();
        for row in &rows {
            let mut matched_key = false;
            for t in &row.tests {
                if t.key == key {
                    matched_key = true;
                    if t.exact {
                        exact_values.insert(t.value);
                    }
                }
            }
            if !matched_key && key.kind == DtTestKind::Scalar {
                break;
            }
        }

        if exact_values.is_empty() {
            // Only `Length >= m` tests remain on `key`.
            let min = chosen.value;
            let mut yes_known = known.clone();
            let yes_fact = yes_known.entry(key.clone()).or_default();
            yes_fact.min = yes_fact.min.max(min);
            let yes = self.build_dt_node(
                arms,
                rows.clone(),
                &yes_known,
                budget,
                guard_counts,
                step_counts,
            )?;

            let mut no_known = known.clone();
            let no_fact = no_known.entry(key).or_default();
            no_fact.max_excl = Some(no_fact.max_excl.map_or(min, |old| old.min(min)));
            let no =
                self.build_dt_node(arms, rows, &no_known, budget, guard_counts, step_counts)?;

            return Some(DtNode::LengthGe {
                expr,
                min,
                yes: Box::new(yes),
                no: Box::new(no),
            });
        }

        let mut cases = BTreeMap::new();
        for &constant in &exact_values {
            let mut case_known = known.clone();
            case_known.insert(
                key.clone(),
                DtKnownFact {
                    exact: Some(constant),
                    ..DtKnownFact::default()
                },
            );
            let child = self.build_dt_node(
                arms,
                rows.clone(),
                &case_known,
                budget,
                guard_counts,
                step_counts,
            )?;
            cases.insert(constant, child);
        }

        let mut default_known = known.clone();
        let is_length = key.kind == DtTestKind::Length;
        let def_fact = default_known.entry(key.clone()).or_default();
        def_fact.note_excluded(exact_values.iter().copied(), is_length);

        let all_cases_covered = match key.kind {
            DtTestKind::UnionTag { union_id } => {
                let total = self.module.unions[union_id].cases.len();
                total > 0 && def_fact.excluded.len() == total
            }
            DtTestKind::Scalar if expr.ty == Type::Bool => {
                def_fact.excluded.contains(&0) && def_fact.excluded.contains(&1)
            }
            DtTestKind::Scalar if expr.ty == Type::Unit => def_fact.excluded.contains(&0),
            _ => false,
        };

        let default = if all_cases_covered {
            None
        } else {
            Some(Box::new(self.build_dt_node(
                arms,
                rows,
                &default_known,
                budget,
                guard_counts,
                step_counts,
            )?))
        };

        Some(DtNode::Switch {
            key,
            expr,
            cases,
            default,
        })
    }

    fn prepare_dt_arm_slots(&mut self, arms: &[TypedMatchArm]) -> Vec<DtArmSlots> {
        arms.iter()
            .map(|arm| {
                let ref_bindings: BTreeSet<usize> = arm
                    .alternatives
                    .iter()
                    .flat_map(|alt| &alt.bindings)
                    .filter(|(_, proj)| matches!(proj.kind, TypedExprKind::Borrow(_, true)))
                    .map(|(b, _)| b.id)
                    .collect();
                let slice_bindings: BTreeSet<usize> = arm
                    .alternatives
                    .iter()
                    .flat_map(|alt| &alt.bindings)
                    .filter(|(_, proj)| {
                        matches!(proj.kind, TypedExprKind::Slice { .. })
                            || self.is_packed_field(proj)
                    })
                    .map(|(b, _)| b.id)
                    .collect();
                let multi = arm.alternatives.len() > 1;
                let bindings = &arm.alternatives[0].bindings;
                let pointers = if multi {
                    bindings
                        .iter()
                        .filter(|(b, _)| !slice_bindings.contains(&b.id))
                        .map(|(b, _)| {
                            (
                                b.id,
                                self.slot(&Type::Reference(Box::new(b.ty.clone()), false)),
                            )
                        })
                        .collect()
                } else {
                    BTreeMap::new()
                };
                let slice_slots = if multi {
                    bindings
                        .iter()
                        .filter(|(b, _)| slice_bindings.contains(&b.id))
                        .map(|(b, _)| (b.id, self.slot(&b.ty)))
                        .collect()
                } else {
                    BTreeMap::new()
                };
                let mut prepared = BTreeSet::new();
                let mut temporaries = Vec::new();
                let mut temp_locals = Vec::new();
                for alt in &arm.alternatives {
                    for step in &alt.steps {
                        if let PatternStep::Bind(temp, _) = step
                            && prepared.insert(temp.id)
                        {
                            let slot = self.slot(&temp.ty);
                            temporaries.push(Owned {
                                slot: slot.clone(),
                                ty: temp.ty.clone(),
                                of: Some((temp.id, Vec::new())),
                                staged: None,
                            });
                            temp_locals.push((temp.id, slot, temp.ty.clone()));
                        }
                    }
                }
                DtArmSlots {
                    pointers,
                    slice_slots,
                    temporaries,
                    temp_locals,
                    ref_bindings,
                    slice_bindings,
                }
            })
            .collect()
    }

    /// Resolves the target label for a child decision-tree node, deferring `TestTail` nodes into
    /// their arm's ordered queue so guards are emitted immediately before their own arm bodies.
    fn dt_schedule_target<'a>(
        &mut self,
        node: &'a DtNode,
        state: &mut DtEmitState<'a>,
        local_deferred: &mut Vec<(String, &'a DtNode)>,
    ) -> String {
        match node {
            DtNode::Fail => {
                state.used_failure = true;
                state.failure.to_owned()
            }
            DtNode::Leaf { arm, .. } if state.arms[*arm].alternatives.len() == 1 => {
                state.used_arms.insert(*arm);
                state.arm_labels[*arm].clone()
            }
            DtNode::TestTail { arm, .. } => {
                let lbl = self.label();
                state.deferred_tails[*arm].push_back((lbl.clone(), node));
                lbl
            }
            _ => {
                let lbl = self.label();
                local_deferred.push((lbl.clone(), node));
                lbl
            }
        }
    }

    fn store_dt_multi_alt_bindings(
        &mut self,
        alternative: &crate::check::PatternAlternative,
        slots: &DtArmSlots,
    ) {
        for (binding, projection) in &alternative.bindings {
            if slots.slice_bindings.contains(&binding.id) {
                let view = self.expression_mode(projection, false);
                self.instruction(format!(
                    "store {} {view}, ptr {}",
                    self.ty(&binding.ty),
                    slots.slice_slots[&binding.id]
                ));
            } else if slots.ref_bindings.contains(&binding.id) {
                let pointer = self.expression_mode(projection, false);
                self.instruction(format!(
                    "store ptr {pointer}, ptr {}",
                    slots.pointers[&binding.id]
                ));
            } else {
                let pointer = self.place(projection);
                self.instruction(format!(
                    "store ptr {pointer}, ptr {}",
                    slots.pointers[&binding.id]
                ));
            }
        }
    }

    fn emit_dt_node<'a>(&mut self, node: &'a DtNode, state: &mut DtEmitState<'a>) {
        match node {
            DtNode::Fail => {
                state.used_failure = true;
                self.jump(state.failure);
            }
            DtNode::Leaf { arm, alt } => {
                state.used_arms.insert(*arm);
                if state.arms[*arm].alternatives.len() > 1 {
                    self.store_dt_multi_alt_bindings(
                        &state.arms[*arm].alternatives[*alt],
                        &state.arm_slots[*arm],
                    );
                }
                self.jump(&state.arm_labels[*arm]);
            }
            DtNode::Switch {
                key,
                expr,
                cases,
                default,
            } => {
                let (sel_ty, selector) = match key.kind {
                    DtTestKind::UnionTag { .. } => ("i32".to_owned(), self.union_tag(expr)),
                    DtTestKind::Scalar => (self.ty(&expr.ty), self.expression_mode(expr, false)),
                    DtTestKind::Length => {
                        let len_expr = TypedExpr {
                            kind: TypedExprKind::Length(Box::new(expr.clone())),
                            ty: Type::I64,
                            span: expr.span,
                        };
                        ("i64".to_owned(), self.expression_mode(&len_expr, false))
                    }
                };
                let mut deferred: Vec<(String, &'a DtNode)> = Vec::new();
                let default_label = match default {
                    None => {
                        if self.globals.tag_facts == TagFacts::Proven {
                            state.used_unreachable = true;
                            state.unreachable_label.to_owned()
                        } else {
                            state.used_failure = true;
                            state.failure.to_owned()
                        }
                    }
                    Some(def_node) => self.dt_schedule_target(def_node, state, &mut deferred),
                };
                let mut branches: Vec<(u128, String)> = Vec::with_capacity(cases.len());
                for (&constant, child) in cases {
                    let target = self.dt_schedule_target(child, state, &mut deferred);
                    branches.push((constant, target));
                }
                self.instruction(format!(
                    "switch {sel_ty} {selector}, label %{default_label} ["
                ));
                for (constant, target) in &branches {
                    self.instruction(format!("  {sel_ty} {constant}, label %{target}"));
                }
                self.instruction("]");
                for (lbl, child) in deferred {
                    self.begin(&lbl);
                    self.emit_dt_node(child, state);
                }
            }
            DtNode::LengthGe { expr, min, yes, no } => {
                let len_expr = TypedExpr {
                    kind: TypedExprKind::Length(Box::new(expr.clone())),
                    ty: Type::I64,
                    span: expr.span,
                };
                let len = self.expression_mode(&len_expr, false);
                let ok = self.value(format!("icmp uge i64 {len}, {min}"));
                let mut deferred: Vec<(String, &'a DtNode)> = Vec::new();
                let yes_label = self.dt_schedule_target(yes, state, &mut deferred);
                let no_label = self.dt_schedule_target(no, state, &mut deferred);
                self.branch(&ok, &yes_label, &no_label);
                for (lbl, child) in deferred {
                    self.begin(&lbl);
                    self.emit_dt_node(child, state);
                }
            }
            DtNode::TestTail {
                arm: arm_idx,
                alt: alt_idx,
                remaining_step_start,
                on_step_fail,
                on_guard_fail,
            } => {
                let arm = &state.arms[*arm_idx];
                let alternative = &arm.alternatives[*alt_idx];
                let slots = &state.arm_slots[*arm_idx];
                for (temp_id, slot, ty) in &slots.temp_locals {
                    self.instruction(format!("store {} zeroinitializer, ptr {slot}", self.ty(ty)));
                    self.bind_storage(*temp_id, slot.clone());
                }
                let mut deferred: Vec<(String, &'a DtNode)> = Vec::new();
                let step_fail_label = on_step_fail
                    .as_deref()
                    .map(|node| self.dt_schedule_target(node, state, &mut deferred));
                for step in &alternative.steps[*remaining_step_start..] {
                    match step {
                        PatternStep::Bind(temp, expression) => {
                            let value = self.expression(expression);
                            self.forget_temporary(&value);
                            self.instruction(format!(
                                "store {} {value}, ptr {}",
                                self.ty(&temp.ty),
                                self.locals[&temp.id]
                            ));
                        }
                        PatternStep::Test(condition) => {
                            let yes = self.label();
                            let failed = self.label();
                            let condition = self.expression(condition);
                            self.branch(&condition, &yes, &failed);
                            self.begin(&failed);
                            self.clear_pattern_temporaries(&slots.temporaries);
                            self.jump(step_fail_label.as_deref().unwrap());
                            self.begin(&yes);
                        }
                    }
                }
                if let Some(guard) = &arm.guard {
                    let guard_fail_label = self.dt_schedule_target(
                        on_guard_fail.as_deref().unwrap(),
                        state,
                        &mut deferred,
                    );
                    let mut guard_array_refs: Vec<(&Local, String)> = Vec::new();
                    let mut guard_borrowed = Vec::new();
                    for (binding, projection) in &alternative.bindings {
                        if !Self::expr_mentions_local(guard, binding.id) {
                            continue;
                        }
                        if slots.slice_bindings.contains(&binding.id) {
                            let view = self.expression_mode(projection, false);
                            self.bind_local(binding, &view);
                        } else if slots.ref_bindings.contains(&binding.id) {
                            let pointer = self.expression_mode(projection, false);
                            if matches!(
                                &binding.ty,
                                Type::Reference(inner, true)
                                    if matches!(inner.as_ref(), Type::Array(_) | Type::Utf8String)
                            ) {
                                guard_array_refs.push((binding, pointer));
                            } else {
                                self.bind_local(binding, &pointer);
                            }
                        } else {
                            self.bind_alias(binding.id, projection);
                            self.borrowed_locals.insert(binding.id);
                            guard_borrowed.push(binding.id);
                            let frames = self.frame_of_place(projection);
                            if !frames.is_empty() {
                                self.frame_locals.insert(binding.id, frames);
                            }
                        }
                    }
                    for (binding, pointer) in &guard_array_refs {
                        let Type::Reference(inner, true) = &binding.ty else {
                            unreachable!()
                        };
                        let shared_ty = Type::Reference(inner.clone(), false);
                        let desc_ty = self.ty(&shared_ty);
                        let view = self.value(format!("load {desc_ty}, ptr {pointer}"));
                        let guard_slot = self.slot(&shared_ty);
                        self.instruction(format!("store {desc_ty} {view}, ptr {guard_slot}"));
                        self.bind_storage(binding.id, guard_slot);
                    }
                    let condition = self.with_temp_scope(|this| this.expression(guard));
                    for id in guard_borrowed {
                        self.borrowed_locals.remove(&id);
                        self.frame_locals.remove(&id);
                    }
                    let success = self.label();
                    let failed = self.label();
                    self.branch(&condition, &success, &failed);
                    self.begin(&failed);
                    self.clear_pattern_temporaries(&slots.temporaries);
                    self.jump(&guard_fail_label);
                    self.begin(&success);
                }
                state.used_arms.insert(*arm_idx);
                if arm.alternatives.len() > 1 {
                    self.store_dt_multi_alt_bindings(alternative, slots);
                }
                self.jump(&state.arm_labels[*arm_idx]);
                for (lbl, child) in deferred {
                    self.begin(&lbl);
                    self.emit_dt_node(child, state);
                }
            }
        }
    }
}
