//! The records behind `tsuzuri check --report fusion`, `--report budgets` and the `excluded` lines of
//! `--report specialization` (GE19): while a report is collected, the optimization passes record
//! where they gave up, and the report prints the records of user code in source order.
//!
//! Recording is off outside `collect`. Each recording call then costs one atomic load, so a build or
//! a check without `--report` does the work it did before and emits the same IR.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::check::{CheckedFunction, CheckedModule, ModuleOrigin};
use crate::diagnostic::{Span, json_string, location, span_json};
use crate::inlined::Inlined;
use crate::parallel_report::Sources;
use crate::specialization_report::owner_function;

static COLLECTING: AtomicBool = AtomicBool::new(false);
static RECORDS: Mutex<Records> = Mutex::new(Records::new());

type SpanKey = (Option<usize>, usize, usize);

fn key(span: Span) -> SpanKey {
    (span.source, span.start, span.end)
}

fn span_of((source, start, end): SpanKey) -> Span {
    Span { start, end, source }
}

/// The condition of the fusion law (`src/fusion_law.rs`) that a producer failed first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FusionCheck {
    /// E1: the result of the producer is read more than once.
    SingleUse,
    /// The one reader is no loop, comprehension or positional read.
    Consumer,
    /// E2: the element type has a destructor.
    DropElement,
    /// E3: an effect of the producer or of the consumer.
    Effects,
    /// E4: the time of a drop.
    DropTiming,
    /// E5: an early exit, or a body that fusion would duplicate.
    EarlyExit,
    /// E6: the consumer may write or consume what the producer reads, or the reverse.
    Aliasing,
}

impl FusionCheck {
    /// The code and the reason as the report prints them.
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::SingleUse => ("E1", "the result is read more than once"),
            Self::Consumer => (
                "consumer",
                "the reader is not a loop, a comprehension or a read by position",
            ),
            Self::DropElement => ("E2", "the element type has a destructor"),
            Self::Effects => (
                "E3",
                "an effect of the producer or of the consumer must keep its order",
            ),
            Self::DropTiming => ("E4", "a drop would move across an observable effect"),
            Self::EarlyExit => ("E5", "an early exit or a repeated body is not allowed here"),
            Self::Aliasing => (
                "E6",
                "the consumer may write or consume what the producer reads",
            ),
        }
    }
}

/// A fixed limit of an optimization pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Budget {
    /// `last_use::BUDGET`: the visits of the last-use analysis of one function.
    LastUse,
    /// `ranges::NODE_BUDGET`: the typed nodes of one function in the range analysis.
    Ranges,
    /// `ranges::entry::TOTAL_NODE_BUDGET`: the typed nodes that the entry-fact table visits.
    EntryNodes,
    /// `ranges::entry::MAX_SITES`: the call and construction sites of one function.
    EntrySites,
    /// `MAX_REUSE_IR_LINES`: the IR lines of a function after which no cell is reused.
    CellReuse,
    /// The nodes that simplification may add to one function.
    SimplifyNodes,
    /// `MAX_NEW_LAMBDAS`: the lambdas that simplification may add to the module.
    SimplifyLambdas,
    /// `MAX_PASSES_PER_FN`: the fusion passes over one function in one round.
    FusionPasses,
    /// `FUSION_ROUNDS`: the rounds of simplification and fusion over the module.
    FusionRounds,
}

impl Budget {
    /// The pass and the limit as the report names them.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::LastUse => ("last-use", "visits"),
            Self::Ranges => ("ranges", "nodes"),
            Self::EntryNodes => ("ranges-entry", "module-nodes"),
            Self::EntrySites => ("ranges-entry", "sites"),
            Self::CellReuse => ("cell-reuse", "ir-lines"),
            Self::SimplifyNodes => ("simplify", "added-nodes"),
            Self::SimplifyLambdas => ("simplify", "lambdas"),
            Self::FusionPasses => ("fusion", "passes"),
            Self::FusionRounds => ("fusion", "rounds"),
        }
    }
}

/// Why a callback that the callee could call directly keeps its closure call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exclusion {
    /// A later argument of the call may change or free the closure.
    Mutated,
    /// The captures cannot be lent to a specialized callee (`Specializations::can_borrow`), or
    /// the callback is a temporary closure lent to a read parameter and dropping its captures
    /// runs code (PS05).
    Captures,
    /// The callee uses the parameter as a value, so none of its calls is specialized.
    Escape,
}

impl Exclusion {
    /// The name and the reason as the report prints them.
    pub(crate) fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::Mutated => ("mutated", "a later argument may change or free the closure"),
            Self::Captures => ("captures", "the captures cannot be lent to the callee"),
            Self::Escape => ("escape", "the callee uses the callback as a value"),
        }
    }
}

/// One `excluded` line of `--report specialization`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Excluded {
    span: SpanKey,
    pub function: String,
    pub callee: String,
    pub reason: Exclusion,
}

impl Excluded {
    pub fn span(&self) -> Span {
        span_of(self.span)
    }
}

type Place = (SpanKey, String);

/// What the passes recorded during one `collect`.
#[derive(Debug)]
pub struct Records {
    /// By function and producer: the check that the last attempt failed.
    fusion: BTreeMap<(String, SpanKey), (FusionCheck, Option<SpanKey>)>,
    /// By function (`None`: the module) and limit: the largest limit value and amount seen. Only
    /// the limit of the added nodes has more than one value: it follows the size of the function.
    budgets: BTreeMap<(Option<Place>, Budget), (usize, Option<usize>)>,
    excluded: BTreeSet<Excluded>,
}

impl Records {
    const fn new() -> Self {
        Self {
            fusion: BTreeMap::new(),
            budgets: BTreeMap::new(),
            excluded: BTreeSet::new(),
        }
    }
}

fn records() -> MutexGuard<'static, Records> {
    RECORDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `compile` with recording on and returns what the passes recorded. A process collects one
/// report at a time: `tsuzuri check --report` collects once, and unit tests that run as threads of
/// one process wait here for each other.
pub fn collect<T>(compile: impl FnOnce() -> T) -> (T, Records) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _collecting = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    *records() = Records::new();
    COLLECTING.store(true, Ordering::Relaxed);
    let result = compile();
    COLLECTING.store(false, Ordering::Relaxed);
    let recorded = std::mem::replace(&mut *records(), Records::new());
    (result, recorded)
}

pub(crate) fn collecting() -> bool {
    COLLECTING.load(Ordering::Relaxed)
}

/// The function that the report names for `function`: the one that a lambda was written in.
fn owner<'a>(module: &'a CheckedModule, function: &'a CheckedFunction) -> &'a CheckedFunction {
    match function.origin.parent {
        Some(parent) if function.module.starts_with('$') => {
            &module.functions[owner_function(module, parent)]
        }
        _ => function,
    }
}

/// Records that the pass of `budget` gave up on `function` at `limit`; `observed` is the amount
/// that exceeded the limit, where the pass has it.
pub(crate) fn budget(
    module: &CheckedModule,
    function: &CheckedFunction,
    budget: Budget,
    limit: usize,
    observed: Option<usize>,
) {
    if collecting() {
        let place = (key(function.span), owner(module, function).qualified_name());
        record_budget(Some(place), budget, limit, observed);
    }
}

/// Like `budget`, for a limit that the whole module shares.
pub(crate) fn module_budget(budget: Budget, limit: usize) {
    if collecting() {
        record_budget(None, budget, limit, None);
    }
}

fn record_budget(place: Option<Place>, budget: Budget, limit: usize, observed: Option<usize>) {
    let mut records = records();
    let seen = records.budgets.entry((place, budget)).or_default();
    *seen = (*seen).max((limit, observed));
}

/// Records that the callback at `span`, an argument of a call of `callee` in `caller`, keeps its
/// closure call.
pub(crate) fn excluded_callback(
    module: &CheckedModule,
    caller: &CheckedFunction,
    callee: usize,
    span: Span,
    reason: Exclusion,
) {
    if collecting() {
        records().excluded.insert(Excluded {
            span: key(module.inlined.written(span)),
            function: owner(module, caller).qualified_name(),
            callee: module.functions[callee].qualified_name(),
            reason,
        });
    }
}

/// Records that `callee` lets the callback parameter `parameter` escape.
pub(crate) fn escaping_callback(module: &CheckedModule, callee: usize, parameter: usize) {
    let function = &module.functions[callee];
    if collecting() && !function.module.starts_with('$') {
        let name = function.qualified_name();
        records().excluded.insert(Excluded {
            span: key(function.parameters[parameter].span),
            function: name.clone(),
            callee: name,
            reason: Exclusion::Escape,
        });
    }
}

/// The fusion attempts of one function, for `--report fusion`.
pub(crate) struct FusionTrace {
    /// The name that the report gives the function; `None` while no report is collected.
    function: Option<String>,
    check: FusionCheck,
    consumer: Option<SpanKey>,
}

impl FusionTrace {
    pub(crate) fn of(module: &CheckedModule, function: &CheckedFunction) -> Self {
        Self {
            function: collecting().then(|| owner(module, function).qualified_name()),
            check: FusionCheck::Consumer,
            consumer: None,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.function.is_some()
    }

    /// An attempt starts: its consumer is at `consumer`. Like the spans of `refuse` and `finish`,
    /// it may be code of a copy in `inlined`; the report has the place that it was written at.
    pub(crate) fn begin(&mut self, inlined: &Inlined, consumer: Span) {
        self.consumer = Some(key(inlined.written(consumer)));
    }

    /// The checks from here on belong to `check`.
    pub(crate) fn checking(&mut self, check: FusionCheck) {
        self.check = check;
    }

    /// The producer at `producer` failed `check` before an attempt started.
    pub(crate) fn refuse(&self, inlined: &Inlined, producer: Span, check: FusionCheck) {
        if let Some(function) = &self.function {
            let place = (function.clone(), key(inlined.written(producer)));
            records().fusion.insert(place, (check, None));
        }
    }

    /// The attempt on the producer at `producer` ended: a fused producer leaves the report, and
    /// another one enters it with the check that was running.
    pub(crate) fn finish(&self, inlined: &Inlined, producer: Span, fused: bool) {
        let Some(function) = &self.function else {
            return;
        };
        let place = (function.clone(), key(inlined.written(producer)));
        if fused {
            records().fusion.remove(&place);
        } else {
            records().fusion.insert(place, (self.check, self.consumer));
        }
    }
}

/// The sources of the functions that the program itself defines.
struct UserSources(BTreeSet<Option<usize>>);

impl UserSources {
    fn of(module: &CheckedModule) -> Self {
        Self(
            module
                .functions
                .iter()
                .filter(|function| function.origin.module == ModuleOrigin::User)
                .map(|function| function.span.source)
                .collect(),
        )
    }

    /// Whether `span` is text of the program: code that the compiler made has an empty span.
    fn contains(&self, (source, start, end): SpanKey) -> bool {
        start < end && self.0.contains(&source)
    }
}

/// One line of `--report fusion`: a producer whose collection stays.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unfused {
    pub path: String,
    span: SpanKey,
    pub function: String,
    pub check: FusionCheck,
    consumer: Option<SpanKey>,
}

/// The unfused producers of user code, by path and position.
pub fn unfused(module: &CheckedModule, records: &Records, sources: &dyn Sources) -> Vec<Unfused> {
    let user = UserSources::of(module);
    let mut entries: Vec<Unfused> = records
        .fusion
        .iter()
        .filter(|((_, span), _)| user.contains(*span))
        .map(|((function, span), (check, consumer))| Unfused {
            path: sources.path(span_of(*span)),
            span: *span,
            function: function.clone(),
            check: *check,
            consumer: consumer.filter(|consumer| consumer.0 == span.0),
        })
        .collect();
    entries.sort();
    entries
}

/// `--report fusion` as text: a summary line, then one line per producer.
pub fn render_fusion_text(entries: &[Unfused], sources: &dyn Sources) -> String {
    let mut output = format!("fusion report: {} unfused producers\n", entries.len());
    for entry in entries {
        let span = span_of(entry.span);
        let text = sources.text(span);
        let (line, column) = location(text, span.start);
        let (code, reason) = entry.check.text();
        let _ = write!(
            output,
            "{}:{line}:{column}: unfused: producer in {} keeps its collection ({code}: {reason})",
            entry.path, entry.function
        );
        if let Some(consumer) = entry.consumer {
            let (line, column) = location(text, consumer.1);
            let _ = write!(output, "; consumer at {line}:{column}");
        }
        output.push('\n');
    }
    output
}

/// `--report fusion` as JSON Lines (`tz-report-fusion/1`): the summary, then one object per
/// producer, with `consumer` only where an attempt found one in the same file.
pub fn render_fusion_json(entries: &[Unfused], sources: &dyn Sources) -> String {
    let mut output = format!(
        "{{\"schema\":\"tz-report-fusion/1\",\"unfused\":{}}}\n",
        entries.len()
    );
    for entry in entries {
        let span = span_of(entry.span);
        let (code, reason) = entry.check.text();
        let _ = write!(
            output,
            "{{\"kind\":\"unfused\",\"check\":\"{code}\",\"reason\":{},\"function\":{},\"path\":{},\"span\":{}",
            json_string(reason),
            json_string(&entry.function),
            json_string(&entry.path),
            span_json(sources.text(span), span)
        );
        if let Some(consumer) = entry.consumer {
            let _ = write!(
                output,
                ",\"consumer\":{}",
                span_json(sources.text(span), span_of(consumer))
            );
        }
        output.push_str("}\n");
    }
    output
}

/// One line of `--report budgets`: a limit that a pass reached.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reached {
    /// The path, the span and the name of the function; `None` for a limit of the module.
    place: Option<(String, SpanKey, String)>,
    pub budget: Budget,
    pub limit: usize,
    pub observed: Option<usize>,
}

/// The limits that the passes reached: those of the module, then those of the functions of user
/// code by path and position.
pub fn reached(module: &CheckedModule, records: &Records, sources: &dyn Sources) -> Vec<Reached> {
    let user = UserSources::of(module);
    let mut entries: Vec<Reached> = records
        .budgets
        .iter()
        .filter(|((place, _), _)| place.as_ref().is_none_or(|(span, _)| user.contains(*span)))
        .map(|((place, budget), (limit, observed))| Reached {
            place: place
                .as_ref()
                .map(|(span, name)| (sources.path(span_of(*span)), *span, name.clone())),
            budget: *budget,
            limit: *limit,
            observed: *observed,
        })
        .collect();
    entries.sort();
    entries
}

/// `--report budgets` as text: a summary line, then one line per limit.
pub fn render_budgets_text(entries: &[Reached], sources: &dyn Sources) -> String {
    let mut output = format!("budget report: {} limits reached\n", entries.len());
    for entry in entries {
        let (pass, name) = entry.budget.names();
        if let Some((path, span, _)) = &entry.place {
            let (line, column) = location(sources.text(span_of(*span)), span.1);
            let _ = write!(output, "{path}:{line}:{column}: ");
        }
        let _ = write!(output, "limit: {pass} {name} reached {}", entry.limit);
        if let Some(observed) = entry.observed {
            let _ = write!(output, " (observed {observed})");
        }
        match &entry.place {
            Some((.., function)) => {
                let _ = writeln!(output, " in {function}");
            }
            None => output.push_str(" in the module\n"),
        }
    }
    output
}

/// `--report budgets` as JSON Lines (`tz-report-budgets/1`): the summary, then one object per
/// limit, with `observed` only where the pass has it and the function keys only for a function.
pub fn render_budgets_json(entries: &[Reached], sources: &dyn Sources) -> String {
    let mut output = format!(
        "{{\"schema\":\"tz-report-budgets/1\",\"reached\":{}}}\n",
        entries.len()
    );
    for entry in entries {
        let (pass, name) = entry.budget.names();
        let _ = write!(
            output,
            "{{\"kind\":\"limit\",\"pass\":\"{pass}\",\"limit\":\"{name}\",\"value\":{}",
            entry.limit
        );
        if let Some(observed) = entry.observed {
            let _ = write!(output, ",\"observed\":{observed}");
        }
        if let Some((path, span, function)) = &entry.place {
            let span = span_of(*span);
            let _ = write!(
                output,
                ",\"function\":{},\"path\":{},\"span\":{}",
                json_string(function),
                json_string(path),
                span_json(sources.text(span), span)
            );
        }
        output.push_str("}\n");
    }
    output
}

/// The `excluded` lines of `--report specialization` in user code, by path and position.
pub fn excluded(
    module: &CheckedModule,
    records: &Records,
    sources: &dyn Sources,
) -> Vec<(String, Excluded)> {
    let user = UserSources::of(module);
    let mut entries: Vec<(String, Excluded)> = records
        .excluded
        .iter()
        .filter(|entry| user.contains(entry.span))
        .map(|entry| (sources.path(entry.span()), entry.clone()))
        .collect();
    entries.sort();
    entries
}

#[cfg(test)]
impl Records {
    /// The limits as `PASS NAME VALUE` and, for a function, its name: what the tests of the
    /// passes compare.
    pub(crate) fn limits(&self) -> Vec<String> {
        self.budgets
            .iter()
            .map(|((place, budget), (limit, _))| {
                let (pass, name) = budget.names();
                match place {
                    Some((_, function)) => format!("{pass} {name} {limit} {function}"),
                    None => format!("{pass} {name} {limit}"),
                }
            })
            .collect()
    }
}
