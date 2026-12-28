//! `transitions` (G30, D4): the state diagram of a union whose cases a function maps to cases, from
//! the `match` over the function's first parameter in the source. The source must be the one the
//! graph was built from (its SHA-256 is in `manifest.json`).

use std::collections::{BTreeMap, BTreeSet};

use super::escape::{dot_esc, esc, transition};
use super::input::{Input, Symbol};
use super::{DiagramError, MAX_EDGES};
use crate::syntax::{BinaryOp, Edition, Expr, ExprKind, Pattern, PatternKind};
use crate::target::TargetProfile;

/// Where `transitions` reads the sources: `render` never opens files itself (D14).
pub trait Sources {
    fn read(&self, relative_path: &str) -> Option<String>;
}

/// The sources that a project loaded, by the path that the graph's modules name: a dependency's is
/// its logical path (its namespace and file), not a file under the root. Nothing else is read.
pub struct ProjectSources<'a>(BTreeMap<String, &'a str>);

impl<'a> ProjectSources<'a> {
    pub fn of(project: &'a crate::driver::Project) -> Self {
        Self(
            project
                .sources
                .iter()
                .map(|source| {
                    (
                        crate::kg::build::relative(&source.relative_path),
                        source.text.as_str(),
                    )
                })
                .collect(),
        )
    }
}

impl Sources for ProjectSources<'_> {
    fn read(&self, relative_path: &str) -> Option<String> {
        self.0.get(relative_path).map(|text| (*text).to_owned())
    }
}

/// The sources of a test, by path.
impl Sources for BTreeMap<String, String> {
    fn read(&self, relative_path: &str) -> Option<String> {
        self.get(relative_path).cloned()
    }
}

/// A type's name: without a leading `ref ` or `ref mut ` and the reference's region
/// (`ref {r} U`), and up to its arguments (`U<T>`) or its own region (`U {r}`).
fn head(ty: &str) -> &str {
    let ty = ty.trim_start();
    let ty = ty
        .strip_prefix("ref mut ")
        .or_else(|| ty.strip_prefix("ref "))
        .unwrap_or(ty)
        .trim_start();
    let ty = match ty.strip_prefix('{') {
        Some(rest) => rest
            .split_once('}')
            .map_or(rest, |(_, rest)| rest)
            .trim_start(),
        None => ty,
    };
    let end = ty.find(['<', ' ', '{']).unwrap_or(ty.len());
    &ty[..end]
}

/// The last word of a name: after its last `.` or `:`.
fn last_word(text: &str) -> &str {
    text.rsplit(['.', ':']).next().unwrap_or(text)
}

/// The `match`es over the parameter `name` that a function's body returns: the body's own, or
/// those of both branches of an `if`. A block whose local takes the name hides the parameter.
fn find_matches<'a>(body: &'a Expr, name: &str, found: &mut Vec<&'a [crate::syntax::MatchArm]>) {
    match &body.kind {
        ExprKind::Match { value, arms, .. } => {
            if matches!(&value.kind, ExprKind::Name(id) if id.text == name) {
                found.push(arms);
            }
        }
        ExprKind::Block { bindings, result } => {
            let mut bound = Vec::new();
            for binding in bindings {
                binding.bound_names(&mut bound);
            }
            if bindings.iter().all(|binding| binding.name.text != name)
                && bound.iter().all(|ident| ident.text != name)
            {
                find_matches(result, name, found);
            }
        }
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            find_matches(then_branch, name, found);
            find_matches(else_branch, name, found);
        }
        ExprKind::IfLet(if_let) => {
            let mut bound = Vec::new();
            if_let.pattern.bound_names(&mut bound);
            if bound.iter().all(|ident| ident.text != name) {
                find_matches(&if_let.then_branch, name, found);
            }
            find_matches(&if_let.else_branch, name, found);
        }
        ExprKind::Checked(inner) => find_matches(inner, name, found),
        _ => {}
    }
}

/// What one match arm pattern starts from and marks as covered (GB77).
#[derive(Default)]
struct PatternStart {
    cases: BTreeSet<String>,
    rest: bool,
    /// Cases whose payload pattern is irrefutable (added to `named` when unguarded).
    exhaustive: BTreeSet<String>,
    /// Cases matched with a single `true`/`false` literal payload (added to `named` once both
    /// boolean values are seen in unguarded arms).
    bool_cases: Vec<(String, bool)>,
}

fn is_irrefutable(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Wildcard => true,
        PatternKind::Binding(id) => {
            let word = last_word(&id.text);
            word.starts_with(|c: char| c.is_lowercase() || c == '_')
        }
        PatternKind::As(inner, _) | PatternKind::Annotated(inner, _) => is_irrefutable(inner),
        PatternKind::Argument(_, Some(inner)) => is_irrefutable(inner),
        PatternKind::Tuple(items) => items.iter().all(is_irrefutable),
        PatternKind::Record(_, fields) => fields.iter().all(|field| is_irrefutable(&field.pattern)),
        PatternKind::Or(left, right) => is_irrefutable(left) || is_irrefutable(right),
        _ => false,
    }
}

fn bool_literal(pattern: &Pattern) -> Option<bool> {
    match &pattern.kind {
        PatternKind::Literal(expr) => match &expr.kind {
            ExprKind::Bool(value) => Some(*value),
            _ => None,
        },
        PatternKind::Argument(expr, inner) => {
            inner
                .as_deref()
                .and_then(bool_literal)
                .or(match &expr.kind {
                    ExprKind::Bool(value) => Some(*value),
                    _ => None,
                })
        }
        PatternKind::As(inner, _) | PatternKind::Annotated(inner, _) => bool_literal(inner),
        _ => None,
    }
}

fn analyze_pattern(pattern: &Pattern, cases: &[&str], out: &mut PatternStart) {
    match &pattern.kind {
        PatternKind::Wildcard => out.rest = true,
        PatternKind::Binding(id) => {
            let word = last_word(&id.text);
            if cases.contains(&word) {
                out.cases.insert(word.to_owned());
                out.exhaustive.insert(word.to_owned());
            } else {
                // Lowercase / `_` binding (all remaining cases) or uppercase active pattern
                // (cannot statically narrow the starting case, leaves `exhaustive` unchanged).
                out.rest = true;
            }
        }
        PatternKind::Apply(id, args) => {
            let word = last_word(&id.text);
            if cases.contains(&word) {
                out.cases.insert(word.to_owned());
                if args.iter().all(is_irrefutable) {
                    out.exhaustive.insert(word.to_owned());
                } else if args.len() == 1
                    && let Some(value) = bool_literal(&args[0])
                {
                    out.bool_cases.push((word.to_owned(), value));
                }
            } else {
                // Active pattern with arguments: starts from all remaining cases without covering
                // any case in `named`.
                out.rest = true;
            }
        }
        PatternKind::Or(left, right) => {
            analyze_pattern(left, cases, out);
            analyze_pattern(right, cases, out);
        }
        PatternKind::As(inner, _) | PatternKind::Annotated(inner, _) => {
            analyze_pattern(inner, cases, out);
        }
        PatternKind::And(left, _) => {
            let mut inner = PatternStart::default();
            analyze_pattern(left, cases, &mut inner);
            out.cases.extend(inner.cases);
            out.rest |= inner.rest;
        }
        _ => {}
    }
}

/// Names bound to the entire matched value by `pattern` (a variable pattern like `rest` or
/// `_other`, or an `as` alias on the outer pattern).
fn whole_pattern_names(pattern: &Pattern, cases: &[&str], out: &mut BTreeSet<String>) {
    match &pattern.kind {
        PatternKind::Binding(id) => {
            let word = last_word(&id.text);
            if !cases.contains(&word) && word.starts_with(|c: char| c.is_lowercase() || c == '_') {
                out.insert(id.text.clone());
            }
        }
        PatternKind::As(inner, alias) => {
            out.insert(alias.text.clone());
            whole_pattern_names(inner, cases, out);
        }
        PatternKind::Annotated(inner, _) => whole_pattern_names(inner, cases, out),
        PatternKind::Or(left, right) => {
            whole_pattern_names(left, cases, out);
            whole_pattern_names(right, cases, out);
        }
        _ => {}
    }
}

/// The case that `expr` names: `Red`, or through its union (`Light.Red`, `Util::Light.Red`).
fn case_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Name(id) => Some(last_word(&id.text)),
        ExprKind::Field(base, id) if matches!(base.kind, ExprKind::Name(_)) => Some(&id.text),
        _ => None,
    }
}

/// The cases an arm's body ends in, given the arm's starting `start_case` and the unshadowed names
/// (`self_names`) that refer to the matched value itself.
fn ends(
    body: &Expr,
    cases: &[&str],
    start_case: &str,
    self_names: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match &body.kind {
        ExprKind::Name(id) => {
            let word = last_word(&id.text);
            if cases.contains(&word) {
                out.insert(word.to_owned());
            } else if self_names.contains(&id.text) {
                out.insert(start_case.to_owned());
            }
        }
        ExprKind::Field(..) => {
            if let Some(name) = case_name(body)
                && cases.contains(&name)
            {
                out.insert(name.to_owned());
            }
        }
        ExprKind::Call(callee, _) => {
            if let Some(name) = case_name(callee)
                && cases.contains(&name)
            {
                out.insert(name.to_owned());
            }
        }
        ExprKind::Binary(BinaryOp::Pipe, _, right) => {
            let target = match &right.kind {
                ExprKind::Call(callee, _) => case_name(callee),
                _ => case_name(right),
            };
            if let Some(name) = target
                && cases.contains(&name)
            {
                out.insert(name.to_owned());
            }
        }
        ExprKind::Return(Some(inner)) => ends(inner, cases, start_case, self_names, out),
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            ends(then_branch, cases, start_case, self_names, out);
            ends(else_branch, cases, start_case, self_names, out);
        }
        ExprKind::IfLet(if_let) => {
            let mut bound = Vec::new();
            if_let.pattern.bound_names(&mut bound);
            let mut then_self = self_names.clone();
            for ident in bound {
                then_self.remove(&ident.text);
            }
            ends(&if_let.then_branch, cases, start_case, &then_self, out);
            ends(&if_let.else_branch, cases, start_case, self_names, out);
        }
        ExprKind::Block { bindings, result } => {
            let mut next_self = self_names.clone();
            let mut bound = Vec::new();
            for binding in bindings {
                next_self.remove(&binding.name.text);
                binding.bound_names(&mut bound);
            }
            for ident in bound {
                next_self.remove(&ident.text);
            }
            ends(result, cases, start_case, &next_self, out);
        }
        ExprKind::Match { arms, .. } => {
            for arm in arms {
                let mut bound = Vec::new();
                arm.pattern.bound_names(&mut bound);
                let mut arm_self = self_names.clone();
                for ident in bound {
                    arm_self.remove(&ident.text);
                }
                ends(&arm.body, cases, start_case, &arm_self, out);
            }
        }
        ExprKind::Checked(inner) => ends(inner, cases, start_case, self_names, out),
        _ => {}
    }
}

/// The cases of `union` in declaration order.
pub fn cases<'a>(input: &'a Input, union: &str) -> Vec<&'a Symbol> {
    let mut cases: Vec<&Symbol> = input
        .symbols
        .iter()
        .filter(|symbol| symbol.kind == "case" && input.parent(&symbol.id) == union)
        .collect();
    cases.sort_by_key(|case| (case.line, case.column));
    cases
}

/// The full names of a union, with `::` read as `.`: its ID, and its module's when it is named after
/// its module (`Util::Light` of `Util::Light.Light`, which the source writes as the module).
fn full_names(union: &Symbol) -> Vec<String> {
    let mut names = vec![union.id.replace("::", ".")];
    if union.module.rsplit("::").next() == Some(union.name.as_str()) {
        names.push(union.module.replace("::", "."));
    }
    names
}

/// Whether `ty`, written in the signature of `function`, names `union`. The written name, with
/// `::` read as `.`, must be one of the union's full names or end it (`Shapes.Shape` of
/// `Acme::Kg::Shapes.Shape`). A name that several unions end with means the one of the function's
/// module, else the only one of the function's namespace; otherwise it is ambiguous and names none.
fn names_union(input: &Input, function: &Symbol, ty: &str, union: &Symbol) -> bool {
    let written = head(ty).replace("::", ".");
    let ends = |symbol: &Symbol| {
        full_names(symbol)
            .iter()
            .any(|name| *name == written || name.ends_with(&format!(".{written}")))
    };
    if !ends(union) {
        return false;
    }
    let named: Vec<&Symbol> = input
        .symbols
        .iter()
        .filter(|symbol| symbol.kind == "union" && ends(symbol))
        .collect();
    if named.len() == 1 {
        return true;
    }
    if named.iter().any(|symbol| symbol.module == function.module) {
        return union.module == function.module;
    }
    // The whole enclosing namespace: `Acme::App` of `Acme::App::Main`, not `Acme`.
    let namespace = |module: &str| {
        module
            .rsplit_once("::")
            .map_or("", |(namespace, _)| namespace)
            .to_owned()
    };
    let home = namespace(&function.module);
    namespace(&union.module) == home
        && named
            .iter()
            .filter(|symbol| namespace(&symbol.module) == home)
            .count()
            == 1
}

/// The transitions (source case, target case, function) of the functions `U -> … -> U` that
/// match on their first parameter.
pub fn extract(
    input: &Input,
    sources: &dyn Sources,
    union: &Symbol,
) -> Result<Vec<(String, String, String)>, DiagramError> {
    let cases = cases(input, &union.id);
    let names: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    let candidates: Vec<&Symbol> = input
        .symbols
        .iter()
        .filter(|symbol| {
            symbol.kind == "def"
                && symbol
                    .params
                    .first()
                    .is_some_and(|param| names_union(input, symbol, &param.ty, union))
                && symbol
                    .result
                    .as_deref()
                    .is_some_and(|result| names_union(input, symbol, result, union))
        })
        .collect();
    let edition = Edition::parse(&input.edition).unwrap_or(Edition::LATEST);
    let mut programs: BTreeMap<String, crate::syntax::Program> = BTreeMap::new();
    let mut edges = Vec::new();
    let mut saw_match = false;
    for candidate in candidates {
        let Some(module) = input
            .modules
            .iter()
            .find(|module| module.name == candidate.module)
        else {
            continue;
        };
        if !programs.contains_key(&module.path) {
            let text = sources.read(&module.path).ok_or_else(|| DiagramError {
                kind: "kg_broken",
                message: format!("cannot read source '{}'", module.path),
            })?;
            if crate::kg::input::digest(text.as_bytes()) != module.source {
                return Err(DiagramError {
                    kind: "kg_stale",
                    message: format!(
                        "source '{}' changed after the KG was built; run tsuzuri kg build",
                        module.path
                    ),
                });
            }
            let mut program =
                crate::parser::parse_with_source_all(&text, 0, edition).map_err(|_| {
                    DiagramError {
                        kind: "kg_broken",
                        message: format!("cannot parse source '{}'", module.path),
                    }
                })?;
            // E32: the declarations of this machine's target, for which `kg` commands build the
            // graph.
            program.filter_cfg(TargetProfile::host());
            programs.insert(module.path.clone(), program);
        }
        let program = &programs[&module.path];
        let Some(function) = program
            .functions
            .iter()
            .find(|function| function.name.text == candidate.name)
        else {
            continue;
        };
        let Some(parameter) = function.parameters.first() else {
            continue;
        };
        let mut matches = Vec::new();
        find_matches(&function.body, &parameter.name.text, &mut matches);
        if !matches.is_empty() {
            saw_match = true;
        }
        // Each `match` names its own cases before its wildcard.
        for arms in matches {
            let mut named: BTreeSet<String> = BTreeSet::new();
            let mut bool_seen: BTreeMap<String, (bool, bool)> = BTreeMap::new();
            for arm in arms {
                let mut start = PatternStart::default();
                analyze_pattern(&arm.pattern, &names, &mut start);
                let mut from = start.cases;
                if start.rest {
                    for name in &names {
                        if !named.contains(*name) {
                            from.insert((*name).to_owned());
                        }
                    }
                }
                if arm.guard.is_none() {
                    named.extend(start.exhaustive);
                    for (case, value) in start.bool_cases {
                        let seen = bool_seen.entry(case.clone()).or_insert((false, false));
                        if value {
                            seen.0 = true;
                        } else {
                            seen.1 = true;
                        }
                        if seen.0 && seen.1 {
                            named.insert(case);
                        }
                    }
                }
                let mut self_names = BTreeSet::new();
                whole_pattern_names(&arm.pattern, &names, &mut self_names);
                let mut all_bound = Vec::new();
                arm.pattern.bound_names(&mut all_bound);
                if all_bound
                    .iter()
                    .all(|ident| ident.text != parameter.name.text)
                {
                    self_names.insert(parameter.name.text.clone());
                }
                for source in &from {
                    let mut to = BTreeSet::new();
                    ends(&arm.body, &names, source, &self_names, &mut to);
                    for target in to {
                        edges.push((source.clone(), target, candidate.name.clone()));
                    }
                }
            }
        }
    }
    if edges.is_empty() {
        return Err(DiagramError {
            kind: "diagram_unavailable",
            message: if saw_match {
                format!(
                    "functions matching over {} produce no recognizable target cases",
                    union.id
                )
            } else {
                format!(
                    "no function of type {} -> \u{2026} -> {} with a 'match' over its first parameter was found",
                    union.id, union.id
                )
            },
        });
    }
    Ok(edges)
}

/// The edges merged by (source, target), in case order, with their functions joined: at most
/// `MAX_EDGES` of them, and how many more there are.
fn merged(
    order: &[&str],
    edges: &[(String, String, String)],
) -> (Vec<(usize, usize, String)>, usize) {
    let mut functions: BTreeMap<(usize, usize), BTreeSet<&str>> = BTreeMap::new();
    for (source, target, function) in edges {
        let position = |name: &str| order.iter().position(|case| *case == name);
        if let (Some(a), Some(b)) = (position(source), position(target)) {
            functions.entry((a, b)).or_default().insert(function);
        }
    }
    let mut merged: Vec<(usize, usize, String)> = functions
        .into_iter()
        .map(|((a, b), names)| {
            (
                a + 1,
                b + 1,
                names.into_iter().collect::<Vec<_>>().join(", "),
            )
        })
        .collect();
    let omitted = merged.len().saturating_sub(MAX_EDGES);
    merged.truncate(MAX_EDGES);
    (merged, omitted)
}

fn state_label(case: &Symbol) -> String {
    match &case.result {
        Some(payload) => format!("{} of {payload}", case.name),
        None => case.name.clone(),
    }
}

/// The state diagram, its number of cases, and whether transitions beyond `MAX_EDGES` were left
/// out.
pub fn mermaid(
    input: &Input,
    union: &str,
    edges: &[(String, String, String)],
    limits: &super::Limits,
) -> (String, usize, bool) {
    let cases = cases(input, union);
    let order: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    let mut lines = vec!["stateDiagram-v2".to_owned(), "    direction LR".to_owned()];
    for (index, case) in cases.iter().enumerate() {
        lines.push(format!(
            "    state \"{}\" as s{}",
            esc(&state_label(case), limits.label),
            index + 1
        ));
    }
    let (merged, omitted) = merged(&order, edges);
    for (a, b, names) in merged {
        lines.push(format!(
            "    s{a} --> s{b} : {}",
            transition(&names, limits.edge)
        ));
    }
    if omitted > 0 {
        lines.push(format!("    %% omitted: {omitted} edges"));
    }
    (lines.join("\n") + "\n", cases.len(), omitted > 0)
}

pub fn dot(
    input: &Input,
    union: &str,
    edges: &[(String, String, String)],
    limits: &super::Limits,
) -> (String, usize, bool) {
    let cases = cases(input, union);
    let order: Vec<&str> = cases.iter().map(|case| case.name.as_str()).collect();
    let mut lines = vec![
        "digraph tsuzuri {".to_owned(),
        "    rankdir=LR;".to_owned(),
        "    node [shape=ellipse, fontname=\"monospace\"];".to_owned(),
        "    edge [fontname=\"monospace\"];".to_owned(),
    ];
    for (index, case) in cases.iter().enumerate() {
        lines.push(format!(
            "    s{} [label=\"{}\"];",
            index + 1,
            dot_esc(&state_label(case), limits.label)
        ));
    }
    let (merged, omitted) = merged(&order, edges);
    for (a, b, names) in merged {
        lines.push(format!(
            "    s{a} -> s{b} [label=\"{}\"];",
            dot_esc(&names, limits.edge)
        ));
    }
    if omitted > 0 {
        lines.push(format!("    // omitted: {omitted} edges"));
    }
    lines.push("}".to_owned());
    (lines.join("\n") + "\n", cases.len(), omitted > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_let_shadowing_first_parameter_skips_then_branch_but_scans_else_branch() {
        let src = "\
def step :: State -> Maybe<State> -> State = \\s other ->
    if let Maybe.Some s = other then
        match s with
        | Idle -> Running
        | Running -> Idle
    else
        match s with
        | Running -> Stopped
        | other_state -> other_state
";
        let program = crate::parser::parse(src).unwrap();
        let body = &program.functions[0].body;
        let mut matches = Vec::new();
        find_matches(body, "s", &mut matches);
        assert_eq!(
            matches.len(),
            1,
            "shadowed then-branch match must be skipped"
        );
        assert_eq!(matches[0].len(), 2);
        assert!(format!("{:?}", matches[0][0].pattern).contains("Running"));
    }
}
