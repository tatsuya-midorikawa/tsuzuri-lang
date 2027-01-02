//! The implicit copies of Copy values that own heap storage (A15), from the
//! consuming reads that the ownership checker sees after specialization.

use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    CheckedFunction, CheckedModule, FunctionRef, ModuleOrigin, Type, TypedExpr, TypedExprKind,
};
use crate::diagnostic::{Applicability, Diagnostic, DiagnosticKind, Edit, Span};
use crate::syntax::Provenance;

/// One implicit copy in a specialized function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopySite {
    /// The index in `CheckedModule::functions`.
    pub function: usize,
    /// The copied expression; a pattern binding's name for a copy into a binding.
    pub span: Span,
    /// The concrete copied type.
    pub ty: Type,
    pub kind: CopyKind,
    pub cost: CopyCost,
}

/// What the copied expression reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyKind {
    Local,
    Field,
    Element,
    Tail,
    Payload,
    Dereference,
    /// An element or part of a temporary value.
    Temporary,
}

/// What a copy costs at run time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyCost {
    /// The value holds arrays or lists, which are copied element by element.
    Length,
    /// Only function environments are copied.
    Environment,
}

/// A consuming read of a Copy value that needs a drop, as the ownership checker sees it.
pub(crate) struct CopyRead {
    pub expression: usize,
    pub span: Span,
    pub ty: Type,
    pub kind: CopyKind,
    /// An unaliased whole local, or a Copy root reached only through fields.
    /// The single-use proof accepts both; backward liveness accepts only `CopyKind::Local`.
    pub local: Option<usize>,
    /// The local id of a pattern binding, when this read materializes one (PR56).
    pub binding: Option<usize>,
}

/// Every implicit copy of every function, once per position and function.
pub fn sites(module: &CheckedModule) -> Vec<CopySite> {
    sites_of(module, crate::ownership::copy_reads(module), |_| true)
}

/// Upper bound on the `borrowed` parameter count that any specialized borrowing worker of each
/// user function in `module` can receive during LLVM emission (GE25 Phase 2).
///
/// Saturated direct or piped calls never create a borrowing worker (`borrowed = 0`). Any `Closure`
/// binds `captured.len()` leading parameters, and any partial application or first-class reference
/// to `FunctionRef::User(id)` can reach up to `arity - 1` bound parameters via closure adapters.
fn max_borrowed_bounds(module: &CheckedModule) -> BTreeMap<usize, usize> {
    let mut bounds: BTreeMap<usize, usize> = BTreeMap::new();
    let record = |bounds: &mut BTreeMap<usize, usize>, id: usize, bound: usize| {
        if bound > 0 {
            bounds
                .entry(id)
                .and_modify(|existing| *existing = (*existing).max(bound))
                .or_insert(bound);
        }
    };
    for function in &module.functions {
        let mut stack = vec![&function.body];
        while let Some(expression) = stack.pop() {
            if let Some((_, args)) = crate::self_tail::saturated_user_call(expression, module) {
                stack.extend(args);
                continue;
            }
            match &expression.kind {
                TypedExprKind::Closure(id, captured) => {
                    record(&mut bounds, *id, captured.len());
                    stack.extend(captured.iter());
                }
                TypedExprKind::Function(FunctionRef::User(id)) => {
                    let max_partial = module.functions[*id].parameters.len().saturating_sub(1);
                    record(&mut bounds, *id, max_partial);
                }
                _ => stack.extend(expression.children()),
            }
        }
    }
    bounds
}

/// The implicit copies of the functions that `keep` accepts, from `reads`, their consuming reads
/// by function.
fn sites_of(
    module: &CheckedModule,
    reads: Vec<Vec<CopyRead>>,
    keep: impl Fn(&CheckedFunction) -> bool,
) -> Vec<CopySite> {
    let borrowed_bounds = max_borrowed_bounds(module);
    let mut sites = Vec::new();
    for (index, reads) in reads.into_iter().enumerate() {
        let function = &module.functions[index];
        if !keep(function) {
            continue;
        }
        let single = crate::llvm::call_specialization::single_use_locals(&function.body);
        let last_uses = crate::llvm::last_use::LastUses::analyze(function, module, false);
        // The body of an owned function borrows its captures, so even their only use copies (B07).
        let lent: BTreeSet<_> = if function.owned_captures {
            function.parameters[..function.capture_count]
                .iter()
                .map(|parameter| parameter.id)
                .collect()
        } else {
            BTreeSet::new()
        };
        let types = module.types();
        let self_tail = crate::self_tail::plan(index, function, &types);
        let max_borrowed = borrowed_bounds.get(&index).copied().unwrap_or(0);
        let array_view_safe = !function.owned_captures
            && !matches!(function.body.kind, TypedExprKind::DynDispatch { .. })
            && function.origin.cpu == 0;
        let mut seen = BTreeSet::new();
        for read in reads {
            if self_tail
                .as_ref()
                .is_some_and(|plan| plan.skips_argument(read.expression))
            {
                continue;
            }
            if array_view_safe
                && let Some(param_index) = self_tail
                    .as_ref()
                    .and_then(|plan| plan.array_view_param(read.expression))
                && max_borrowed <= param_index
            {
                continue;
            }
            let tail_borrowed = self_tail
                .as_ref()
                .zip(read.local)
                .is_some_and(|(plan, id)| plan.borrows_forwarded_carrier(function, read.span, id));
            if read.local.is_some_and(|id| {
                (single.contains(&id)
                    || (read.kind == CopyKind::Local && last_uses.moves_read_at(read.span, id)))
                    && !lent.contains(&id)
                    && !tail_borrowed
            }) {
                continue;
            }
            if read
                .binding
                .is_some_and(|id| last_uses.views_readonly_copy(id))
            {
                continue;
            }
            // `moves_binding` applies only to pattern-binding materializations (`read.binding.is_some()`),
            // not aliased guard reads or lambda captures that share the binding's span (GA58).
            if read.binding.is_some()
                && matches!(
                    read.kind,
                    CopyKind::Local | CopyKind::Payload | CopyKind::Field | CopyKind::Tail
                )
                && last_uses.moves_binding(read.span)
            {
                continue;
            }
            if !seen.insert((read.span.source, read.span.start, read.span.end)) {
                continue;
            }
            sites.push(CopySite {
                function: index,
                cost: cost(module, &read.ty),
                span: read.span,
                ty: read.ty,
                kind: read.kind,
            });
        }
    }
    sites
}

/// The positions in user modules that copy arrays or lists, once per position
/// however many specializations copy there, in source order. `W1006` and the
/// editor's inlay hints report these.
pub fn costly_sites(module: &CheckedModule) -> Vec<CopySite> {
    costly_sites_with(module, None)
}

fn is_user(function: &CheckedFunction) -> bool {
    function.origin.module == ModuleOrigin::User
}

/// `costly_sites` from the call facts of the module's ownership check when they are given; it
/// analyzes only the functions of user modules, the only ones it reports (PB08 O4).
fn costly_sites_with(
    module: &CheckedModule,
    facts: Option<&crate::ownership::CopyFacts>,
) -> Vec<CopySite> {
    let reads = crate::ownership::copy_reads_of_users(module, facts);
    let mut seen = BTreeSet::new();
    let mut sites: Vec<_> = sites_of(module, reads, is_user)
        .into_iter()
        .filter(|site| {
            site.cost == CopyCost::Length
                && seen.insert((site.span.source, site.span.start, site.span.end))
        })
        .collect();
    sites.sort_by_key(|site| (site.span.source, site.span.start));
    sites
}

/// The language server's checked module (PB08 O4(b)), with the call facts of its ownership check
/// when nothing rewrote the bodies after it (`gpu_devices::lower_kernels`). The module is read
/// only but for its warnings, which the facts do not depend on, so the facts always describe its
/// functions; the public `costly_sites` takes any module, which a caller may have changed, and
/// computes them again.
pub(crate) struct EditorModule {
    module: CheckedModule,
    facts: Option<crate::ownership::CopyFacts>,
}

impl EditorModule {
    pub(crate) fn new(module: CheckedModule, facts: Option<crate::ownership::CopyFacts>) -> Self {
        Self { module, facts }
    }

    pub(crate) fn module(&self) -> &CheckedModule {
        &self.module
    }

    pub(crate) fn take_warnings(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.module.warnings)
    }

    /// `costly_sites` of the module, from the facts of its check when it kept them.
    pub(crate) fn costly_sites(&self) -> Vec<CopySite> {
        costly_sites_with(&self.module, self.facts.as_ref())
    }

    /// `stack_escape_sites` of the module for LSP inlay hints (`A61`).
    pub(crate) fn stack_escape_sites(&self) -> Vec<StackEscapeSite> {
        stack_escape_sites(&self.module)
    }
}

/// Collection kind for an escaping stack-eligible literal (`A61`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackEscapeKind {
    Array,
    List,
}

/// One local `[...]` or `[|...|]` literal bound without `new` that escapes its scope and is
/// promoted from the stack to the heap (`A61`: `W1015` and LSP inlay hints).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackEscapeSite {
    pub function: usize,
    pub span: Span,
    pub kind: StackEscapeKind,
}

/// Fast `O(AST)` check for whether any user-module `let` / `let mut` binding has a non-empty
/// array or list literal initializer that could ever trigger `stack_escape_sites` (`A61`).
fn has_stack_escape_candidate(module: &CheckedModule) -> bool {
    fn walk(expr: &TypedExpr) -> bool {
        if let TypedExprKind::Block { bindings, .. } = &expr.kind {
            for (local, init) in bindings {
                if local.provenance == Provenance::User
                    && !local.name.starts_with('$')
                    && init.span.end > init.span.start
                    && matches!(
                        (&init.kind, &init.ty),
                        (TypedExprKind::Array(elements), Type::Array(_))
                            | (TypedExprKind::List(elements), Type::List(_))
                            if !elements.is_empty()
                    )
                {
                    return true;
                }
            }
        }
        if matches!(expr.kind, TypedExprKind::Lambda(..)) {
            return false;
        }
        let mut found = false;
        let _ = expr.try_for_each_child(&mut |child| {
            if !found && walk(child) {
                found = true;
            }
            Ok(())
        });
        found
    }

    module
        .functions
        .iter()
        .any(|function| function.origin.module == ModuleOrigin::User && walk(&function.body))
}

/// Finds user-module `let` / `let mut` bindings of non-empty stack-eligible `[...]`
/// or `[|...|]` literals written without `new` that reserve stack storage under `FunctionEmitter`'s
/// full frame and buffer budget accounting (`MAX_VALUE_BYTES` / `MAX_FRAME_BYTES` /
/// `MAX_FUNCTION_BUFFER_BYTES`) and escape their scope (`A61`).
/// Deduplicated by source span across generic specializations and sorted in source order.
pub fn stack_escape_sites(module: &CheckedModule) -> Vec<StackEscapeSite> {
    if !has_stack_escape_candidate(module) {
        return Vec::new();
    }
    let staying_sets = crate::llvm::stack_escape_staying_sets(module);
    let mut candidates: Vec<(usize, usize, Span, StackEscapeKind)> = Vec::new();

    fn collect_candidates(
        expr: &TypedExpr,
        function_idx: usize,
        staying: &BTreeSet<usize>,
        staying_arrays: &BTreeSet<usize>,
        candidates: &mut Vec<(usize, usize, Span, StackEscapeKind)>,
    ) {
        if matches!(expr.kind, TypedExprKind::Lambda(..)) {
            return;
        }
        if let TypedExprKind::Block { bindings, .. } = &expr.kind {
            for (local, init) in bindings {
                if local.provenance == Provenance::User
                    && !local.name.starts_with('$')
                    && init.span.end > init.span.start
                {
                    let kind = match (&init.kind, &init.ty) {
                        (TypedExprKind::Array(elements), Type::Array(_))
                            if !elements.is_empty() =>
                        {
                            Some(StackEscapeKind::Array)
                        }
                        (TypedExprKind::List(elements), Type::List(_)) if !elements.is_empty() => {
                            Some(StackEscapeKind::List)
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        let stays = staying.contains(&local.id)
                            || (kind == StackEscapeKind::Array
                                && staying_arrays.contains(&local.id));
                        if !stays {
                            candidates.push((function_idx, local.id, init.span, kind));
                        }
                    }
                }
            }
        }
        let _ = expr.try_for_each_child(&mut |child| {
            collect_candidates(child, function_idx, staying, staying_arrays, candidates);
            Ok(())
        });
    }

    for (index, function) in module.functions.iter().enumerate() {
        if function.origin.module != ModuleOrigin::User {
            continue;
        }
        let Some((staying, staying_arrays)) = staying_sets.get(&index) else {
            continue;
        };
        collect_candidates(
            &function.body,
            index,
            staying,
            staying_arrays,
            &mut candidates,
        );
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    let candidate_fns: BTreeSet<usize> = candidates.iter().map(|(f, ..)| *f).collect();
    let placed_by_fn = crate::llvm::placed_frame_locals_for(module, &candidate_fns);
    let mut seen = BTreeSet::new();
    let mut sites = Vec::new();
    for (function_idx, local_id, span, kind) in candidates {
        if placed_by_fn
            .get(&function_idx)
            .is_some_and(|placed| placed.contains(&local_id))
            && seen.insert((span.source, span.start, span.end))
        {
            sites.push(StackEscapeSite {
                function: function_idx,
                span,
                kind,
            });
        }
    }
    sites.sort_by_key(|site| (site.span.source, site.span.start));
    sites
}

/// Locates the actual `[` or `[|` literal opener inside `span`, skipping leading parentheses,
/// whitespace, and comments (e.g. `([1, 2])` -> offset of `[`) so `new ` is inserted right before
/// the literal opener rather than before `(` (`A61`).
fn locate_literal_opener(
    sources: &[crate::driver::SourceFile],
    span: Span,
    kind: StackEscapeKind,
) -> Option<usize> {
    let source = sources.get(span.source?)?;
    let slice = source.text.get(span.start..span.end)?;
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b'(' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut depth = 1usize;
                while i + 1 < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth > 0 {
                    return None;
                }
            }
            b'[' => match kind {
                StackEscapeKind::List => {
                    return (bytes.get(i + 1) == Some(&b'|')).then_some(span.start + i);
                }
                StackEscapeKind::Array => {
                    return (bytes.get(i + 1) != Some(&b'|')).then_some(span.start + i);
                }
            },
            _ => return None,
        }
    }
    None
}

pub(crate) fn stack_escape_message(kind: StackEscapeKind) -> &'static str {
    match kind {
        StackEscapeKind::Array => {
            "local array literal escapes its scope and is promoted from the stack to the heap; write 'new [...]' to allocate it on the heap directly"
        }
        StackEscapeKind::List => {
            "local list literal escapes its scope and is promoted from the stack to the heap; write 'new [|...|]' to allocate it on the heap directly"
        }
    }
}

/// `W1015` warnings with `Applicability::Likely` `new ` fixes at each [`stack_escape_sites`] (`A61`).
pub fn stack_escape_warnings(
    module: &CheckedModule,
    sources: &[crate::driver::SourceFile],
) -> Vec<Diagnostic> {
    stack_escape_sites(module)
        .into_iter()
        .map(|site| {
            let diagnostic = Diagnostic::of(
                DiagnosticKind::ImplicitStackEscape,
                stack_escape_message(site.kind),
                site.span,
            );
            if let Some(opener) = locate_literal_opener(sources, site.span, site.kind) {
                diagnostic.fix(
                    "allocate on the heap with 'new' to avoid stack-to-heap promotion",
                    Applicability::Likely,
                    vec![Edit {
                        span: Span {
                            start: opener,
                            end: opener,
                            source: site.span.source,
                        },
                        text: "new ".to_owned(),
                    }],
                )
            } else {
                diagnostic
            }
        })
        .collect()
}

/// `W1016` at each of the quadratic sites of the user modules (`--warn perf`, GE20): an append,
/// an array copy or a list index whose cost grows with every round of its loop or recursion.
pub fn quadratic_warnings(module: &CheckedModule) -> Vec<Diagnostic> {
    use crate::llvm::quadratic::Quadratic;
    crate::llvm::quadratic::sites(module)
        .into_iter()
        .map(|site| {
            let (kind, message, help) = match site.kind {
                Quadratic::ArrayAppend => (
                    DiagnosticKind::QuadraticAppend,
                    "this append builds the whole array again on every iteration, which is quadratic; push to a 'Vec' and take the array after the loop",
                    "collect the elements with 'Vec.push_mut' and convert once with 'Vec.to_array'",
                ),
                Quadratic::StringAppend => (
                    DiagnosticKind::QuadraticAppend,
                    "this append builds the whole string again on every iteration, which is quadratic; collect the pieces and join them after the loop",
                    "push the pieces to a 'Vec<string>' and join them once with 'String.concat' or 'String.join'",
                ),
                Quadratic::ArrayAppendInSelfCall => (
                    DiagnosticKind::QuadraticAppend,
                    "this self call passes the array on with elements appended, which copies the whole array on every call (quadratic); carry a 'Vec' instead",
                    "take a 'Vec' parameter, extend it with 'Vec.add', and convert once with 'Vec.to_array' where the recursion ends",
                ),
                Quadratic::StringAppendInSelfCall => (
                    DiagnosticKind::QuadraticAppend,
                    "this self call passes the string on with text appended, which builds the whole string again on every call (quadratic); carry the pieces instead",
                    "carry a 'Vec<string>' of the pieces and join them once with 'String.concat' or 'String.join' where the recursion ends",
                ),
                Quadratic::ArrayPartCopy => (
                    DiagnosticKind::QuadraticArrayPartCopy,
                    "this self call copies the rest of the array on every call, which is quadratic; take the array as 'ref [T]' instead",
                    "a 'ref [T]' parameter takes the rest of a pattern or a slice without a copy; an owned parameter does so only where the call is the last thing that the function does",
                ),
                Quadratic::ListIndex => (
                    DiagnosticKind::QuadraticListIndex,
                    "this index walks the chunks of the list from its head on every round, which is quadratic for a list of many chunks; iterate the list or index an array",
                    "iterate with 'for x in list' or 'List.fold', or convert once with 'List.to_array' and index the array",
                ),
            };
            Diagnostic::of(kind, message, site.span).with_help(help)
        })
        .collect()
}

/// `W1006` at each of the `costly_sites`.
pub fn warnings(module: &CheckedModule) -> Vec<Diagnostic> {
    costly_sites(module)
        .into_iter()
        .map(|site| {
            Diagnostic::of(
                DiagnosticKind::ImplicitCopyOfLargeValue,
                message(&site.ty),
                site.span,
            )
        })
        .collect()
}

/// Collects the opt-in performance and memory warnings (`W1006`, `W1016`, `W1015`) in the fixed
/// D-55 order (`implicit-copy`, `perf`, `stack-escape`) so CLI `check` and MCP `tz_check` match.
pub fn collect_opt_in_warnings(
    module: &CheckedModule,
    sources: &[crate::driver::SourceFile],
    implicit_copy: bool,
    perf: bool,
    stack_escape: bool,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if implicit_copy {
        out.extend(warnings(module));
    }
    if perf {
        out.extend(quadratic_warnings(module));
    }
    if stack_escape {
        out.extend(stack_escape_warnings(module, sources));
    }
    out
}

pub(crate) fn cost(module: &CheckedModule, ty: &Type) -> CopyCost {
    let types = module.types();
    // Copy types are never recursive, so the walk ends.
    let mut pending = vec![ty.clone()];
    while let Some(ty) = pending.pop() {
        match ty {
            Type::Array(_) | Type::List(_) => return CopyCost::Length,
            // A Copy dyn value clones its stored value into a new allocation (A14 Phase 2).
            Type::Dyn(_) => return CopyCost::Length,
            Type::Tuple(elements) => pending.extend(elements),
            // A fixed-length array copies inline, like a tuple of its elements (A16).
            Type::FixedArray(element, _) => pending.push(*element),
            Type::Record(id, arguments) => pending.extend(types.record_fields(id, &arguments)),
            Type::Union(id, arguments) => {
                pending.extend(types.union_payloads(id, &arguments).into_iter().flatten())
            }
            _ => {}
        }
    }
    CopyCost::Environment
}

pub(crate) fn message(ty: &Type) -> &'static str {
    match ty {
        Type::Array(_) => {
            "implicit copy of an array allocates and copies every element; borrow it with 'ref', or call 'Array.copy' to make the copy explicit"
        }
        Type::List(_) => {
            "implicit copy of a list allocates and copies every element; borrow it with 'ref', or call 'List.copy' to make the copy explicit"
        }
        Type::Dyn(_) => {
            "implicit copy of a dyn value allocates and clones the stored value; borrow it with 'ref', or use the value only once so that it moves"
        }
        _ => {
            "implicit copy of a value that contains arrays or lists copies all of them; borrow it with 'ref', or use the value only once so that it moves"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Edition;

    /// The inputs of tests/copy_cost.rs, all 19 of them.
    const SOURCES: [&str; 19] = [
        // tests/copy_cost.rs `REUSED`.
        "let a = [1, 2, 3]\nlet b = a\nArray.len (ref a) + Array.len (ref b)",
        // tests/copy_cost.rs `MOVED`.
        "let a = [1, 2, 3]\nlet b = a\nArray.len (ref b)",
        // tests/copy_cost.rs `MOVED_TWICE`.
        "let a = [1, 2, 3]\nlet b = a\nlet c = b\nArray.len (ref c)",
        // tests/copy_cost.rs `SCALAR`.
        "let n = 5\nlet m = n\nn + m",
        // tests/copy_cost.rs `SCALAR_RECORD`.
        "record Point { value: i64 }\nlet p = Point { value: 1 }\nlet q = p\np.value + q.value",
        // tests/copy_cost.rs `FIELD`.
        "record Bag { items: [i64] }\nlet bag = Bag { items: [1, 2] }\nlet xs = bag.items\nlet ys = bag.items\nArray.len (ref xs) + Array.len (ref ys)",
        // tests/copy_cost.rs `LIST_REUSED`.
        "let a = [|1, 2, 3|]\nlet b = a\nList.len (ref a) + List.len (ref b)",
        // tests/copy_cost.rs `ARGUMENT_KEPT`.
        "def total :: [i64] -> i64\nfn total values = Array.len (ref values)\nlet a = [1, 2]\ntotal a + Array.len (ref a)",
        // tests/copy_cost.rs `ARGUMENT_MOVED`.
        "def total :: [i64] -> i64\nfn total values = Array.len (ref values)\nlet a = [1, 2]\ntotal a",
        // tests/copy_cost.rs `AGGREGATE_COPY`.
        "record Bag { items: [i64] }\nlet bag = Bag { items: [1] }\nlet other = bag\nArray.len (ref bag.items) + Array.len (ref other.items)",
        // tests/copy_cost.rs `DEREFERENCE`.
        "def copy_array :: ref [i64] -> [i64]\nfn copy_array values = *values\nlet a = [1, 2, 3]\nlet b = copy_array (ref a)\nArray.len (ref a) + Array.len (ref b)",
        // tests/copy_cost.rs `CLOSURE`.
        "let offset = 1\nlet add = x -> x + offset\nlet f = add\nf 1 + add 2",
        // tests/copy_cost.rs `SPECIALIZED`.
        "def dup :: Copy<'a> => 'a -> ('a * 'a)\nfn dup value = (value, value)\nlet a = dup [1, 2]\nlet b = dup [1.5]\n0",
        // tests/copy_cost.rs `EXPLICIT`.
        "let a = [1, 2, 3]\nlet b = Array.copy (ref a)\nArray.len (ref a) + Array.len (ref b)",
        // tests/copy_cost.rs `EXPLICIT_LIST`.
        "let a = [|1, 2, 3|]\nlet b = List.copy (ref a)\nList.len (ref a) + List.len (ref b)",
        // tests/copy_cost.rs `BINDING`.
        "let pair = ([1, 2], 3)\nlet count = match pair with\n    | (items, n) -> Array.len (ref items) + n\nlet r = ref pair\ncount",
        // tests/copy_cost.rs `ELEMENT`.
        "let rows = [[1, 2], [3]]\nlet mut total = 0\nfor row in rows do\n    let kept = row\n    total = total + Array.len (ref kept)\ntotal",
        // tests/copy_cost.rs `DERIVED`.
        "record Bag { items: [i64], tags: [|i64|] } deriving (Eq, Ord, Default, Hash, Display)\nlet a = Bag { items: [1, 2], tags: [|3|] }\nlet b: Bag = Default.default()\nlet same = if a == b then 1 else 0\nlet order = if a < b then 1 else 0\nlet shown = Display.display a\nsame + order + shown.length + (Hash.hash (ref a) as i64)",
        // tests/copy_cost.rs `OWNED`.
        "let items = [1, 2, 3]\nlet count = Owned.function (\\extra -> { let kept = items; Array.len (ref kept) + extra })\nOwned.call (ref count) 1",
    ];

    /// tests/gpu.rs `DEVICE_PROGRAM`, whose calls of `Gpu.map` and `Gpu.init` `lower_kernels`
    /// numbers, with an implicit copy of an array.
    const DEVICE: &str = "def mix :: i32 -> i32\nfn mix value = value * 3 + 1\ndef poly :: f32 -> f32\nfn poly value = value * value + value\nlet device = Result.get (Gpu.request Gpu.WebGpu)\nlet a = Gpu.to_array (Gpu.init (&device) 8 mix)\nlet b = Gpu.to_array (Gpu.map (&device) mix (Gpu.init (&device) 8 mix))\nlet floats: [f32] = [1.0, 2.0]\nlet c = Gpu.to_array (Gpu.map_relaxed (&device) poly (Gpu.from_array (&device) (&floats)))\nlet d = Gpu.to_array (Gpu.map (&device) (\\item -> item + 1.0) (Gpu.from_array (&device) (&floats)))\nlet kept = a\nArray.sum (&a) + Array.sum (&b) + Array.sum (&kept)";

    /// The language server's analysis of `source` with the std modules that it names.
    fn editor(source: &str) -> EditorModule {
        let std_sources = crate::stdlib::sources_for([source]);
        let input = |path, text, origin, edition| crate::SourceInput {
            path,
            text,
            origin,
            namespace: "",
            edition,
            package: None,
            scope: None,
            target: crate::target::TargetProfile::host(),
            orphan_as_dependency: false,
            preparsed: None,
            tzapi: None,
        };
        let inputs: Vec<_> =
            std::iter::once(input("Main", source, ModuleOrigin::User, Edition::E2026))
                .chain(
                    std_sources
                        .iter()
                        .map(|(path, text)| input(path, text, ModuleOrigin::Std, Edition::LATEST)),
                )
                .collect();
        let mut index = crate::check::semantic::SemanticIndex::default();
        crate::analyze_inputs_for_editor(
            &inputs,
            &mut index,
            crate::parallel::Parallelism::SEQUENTIAL,
        )
        .unwrap_or_else(|errors| panic!("{source}\n{:?}", errors.diagnostics))
    }

    /// `costly_sites` as it was before PB08: the sites of every function, std included, then those
    /// of user functions.
    fn reference(module: &CheckedModule) -> Vec<CopySite> {
        let mut seen = BTreeSet::new();
        let mut sites: Vec<_> = sites(module)
            .into_iter()
            .filter(|site| {
                site.cost == CopyCost::Length
                    && module.functions[site.function].origin.module == ModuleOrigin::User
                    && seen.insert((site.span.source, site.span.start, site.span.end))
            })
            .collect();
        sites.sort_by_key(|site| (site.span.source, site.span.start));
        sites
    }

    fn call_facts() -> usize {
        crate::ownership::CALL_FACTS.with(std::cell::Cell::get)
    }

    /// PB08 O4: the costly sites from the analysis of the user functions only, and from the call
    /// facts of the check when the module kept them, are those of every function from facts
    /// computed again.
    #[test]
    fn costly_sites_from_the_check_facts_are_the_recomputed_ones() {
        let mut reported = 0;
        for source in SOURCES {
            let editor = editor(source);
            assert!(editor.facts.is_some(), "{source}");
            let expected = reference(editor.module());
            reported += expected.len();
            let before = call_facts();
            assert_eq!(editor.costly_sites(), expected, "{source}");
            assert_eq!(
                call_facts(),
                before,
                "{source}: the facts were computed again"
            );
            assert_eq!(costly_sites(editor.module()), expected, "{source}");
            assert_eq!(call_facts(), before + 1, "{source}");
        }
        assert!(reported >= 10, "{reported}");
        // Device calls: `lower_kernels` numbered them after the check, which keeps no facts.
        let editor = editor(DEVICE);
        assert!(editor.facts.is_none());
        assert!(editor.module().gpu.kernels.len() >= 2);
        let expected = reference(editor.module());
        assert!(!expected.is_empty());
        let before = call_facts();
        assert_eq!(editor.costly_sites(), expected);
        assert_eq!(call_facts(), before + 1);
        assert_eq!(costly_sites(editor.module()), expected);
    }
}
