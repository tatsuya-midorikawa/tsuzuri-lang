//! `tsuzuri check --report specialization` (PR73): reports callback specialization calls refused
//! by the per-function or program-wide optimization budget, grouped by `(caller, callee, limit)`,
//! and the callbacks that keep a closure call for a reason other than the budget (GE19).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::check::CheckedModule;
use crate::diagnostic::{Span, json_string, location, span_json};
use crate::llvm::{Limits, RefusalLimit, SpecializationStats};
use crate::optimization_report::{self, Excluded, Exclusion, Records};
use crate::parallel_report::Sources;

/// One grouped line of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub caller: usize,
    pub callee: usize,
    pub function: String,
    pub callee_name: String,
    pub count: usize,
    pub limit: RefusalLimit,
    pub span: Span,
}

/// Summary, grouped refusal entries and excluded callbacks in deterministic order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub workers: usize,
    pub refused: usize,
    pub limits: Limits,
    pub entries: Vec<Entry>,
    /// The path and the record of each callback that keeps a closure call outside the budget.
    pub excluded: Vec<(String, Excluded)>,
}

fn limit_label(limit: RefusalLimit) -> &'static str {
    match limit {
        RefusalLimit::Body => "function",
        RefusalLimit::Program => "program",
    }
}

/// Walks `origin.parent` until reaching a function whose module name does not start with `$`.
pub(crate) fn owner_function(module: &CheckedModule, mut id: usize) -> usize {
    for _ in 0..module.functions.len() {
        if !module.functions[id].module.starts_with('$') {
            break;
        }
        let Some(parent) = module.functions[id].origin.parent else {
            break;
        };
        if parent == id {
            break;
        }
        id = parent;
    }
    id
}

pub fn build(
    module: &CheckedModule,
    stats: &SpecializationStats,
    limits: Limits,
    records: &Records,
    sources: &dyn Sources,
) -> Report {
    let mut grouped: BTreeMap<(usize, usize, RefusalLimit), usize> = BTreeMap::new();
    for refusal in &stats.refusals {
        let caller = owner_function(module, refusal.caller);
        *grouped
            .entry((caller, refusal.callee, refusal.limit))
            .or_default() += 1;
    }
    let entries = grouped
        .into_iter()
        .map(|((caller, callee, limit), count)| {
            let caller_fn = &module.functions[caller];
            let callee_fn = &module.functions[callee];
            Entry {
                caller,
                callee,
                function: caller_fn.qualified_name(),
                callee_name: callee_fn.qualified_name(),
                count,
                limit,
                span: caller_fn.span,
            }
        })
        .collect();
    Report {
        workers: stats.workers,
        refused: stats.refusals.len(),
        limits,
        entries,
        excluded: optimization_report::excluded(module, records, sources),
    }
}

/// The report as text: a summary line, then one line per grouped entry and per excluded callback.
pub fn render_text(report: &Report, sources: &dyn Sources) -> String {
    let mut output = format!(
        "specialization report: {} workers, {} refused calls (limits: {} per function, {} per program)\n",
        report.workers, report.refused, report.limits.per_body, report.limits.program
    );
    for entry in &report.entries {
        let (line, column) = location(sources.text(entry.span), entry.span.start);
        let path = sources.path(entry.span);
        let _ = writeln!(
            output,
            "{path}:{line}:{column}: refused: {} calls in {} to {} keep closure calls ({} limit)",
            entry.count,
            entry.function,
            entry.callee_name,
            limit_label(entry.limit)
        );
    }
    for (path, entry) in &report.excluded {
        let span = entry.span();
        let (line, column) = location(sources.text(span), span.start);
        let (name, reason) = entry.reason.text();
        // An escape is a fact of the callee, at its parameter; the others are facts of one call.
        let subject = if entry.reason == Exclusion::Escape {
            format!("callback parameter of {}", entry.callee)
        } else {
            format!("callback of {} in {}", entry.callee, entry.function)
        };
        let _ = writeln!(
            output,
            "{path}:{line}:{column}: excluded: {subject} keeps closure calls ({name}: {reason})"
        );
    }
    output
}

/// The report as JSON Lines (`tz-report-specialization/1`): the summary, the grouped entries
/// (`refused`) and the excluded callbacks (`excluded`).
pub fn render_json(report: &Report, sources: &dyn Sources) -> String {
    let mut output = format!(
        "{{\"schema\":\"tz-report-specialization/1\",\"workers\":{},\"refused\":{},\"function_limit\":{},\"program_limit\":{}}}\n",
        report.workers, report.refused, report.limits.per_body, report.limits.program
    );
    for entry in &report.entries {
        let path = json_string(&sources.path(entry.span));
        let span = span_json(sources.text(entry.span), entry.span);
        let _ = writeln!(
            output,
            "{{\"kind\":\"refused\",\"function\":{},\"callee\":{},\"count\":{},\"limit\":\"{}\",\"path\":{path},\"span\":{span}}}",
            json_string(&entry.function),
            json_string(&entry.callee_name),
            entry.count,
            limit_label(entry.limit)
        );
    }
    for (path, entry) in &report.excluded {
        let (name, _) = entry.reason.text();
        let _ = writeln!(
            output,
            "{{\"kind\":\"excluded\",\"function\":{},\"callee\":{},\"reason\":\"{name}\",\"path\":{},\"span\":{}}}",
            json_string(&entry.function),
            json_string(&entry.callee),
            json_string(path),
            span_json(sources.text(entry.span()), entry.span())
        );
    }
    output
}
