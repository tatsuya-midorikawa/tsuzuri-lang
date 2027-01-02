use super::*;
use std::collections::VecDeque;

fn failure(kind: DiagnosticKind, span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::of(kind, message, span)
}

fn opaque_input(ty: &Type, types: &TypeContext<'_>, shared: bool) -> bool {
    // A shared view freezes nested exclusive loans too; ownership forbids extracting them.
    types.reaches_closed(
        ty,
        |part| {
            matches!(part, Type::Function(parameters, _) if !parameters.purity.is_pure())
                || matches!(part, Type::Dyn(_) | Type::Once(_))
                || (!shared && matches!(part, Type::Reference(_, true)))
        },
        |part| {
            matches!(part, Type::Record(id, _) if types.records[*id].name == "IO.IO"
        && types.records[*id].origin == ModuleOrigin::Std)
        },
    )
}

pub(super) fn check_function_type(
    ty: &Type,
    types: &TypeContext<'_>,
    span: Span,
) -> Result<(), Diagnostic> {
    let Type::Function(parameters, _) = ty else {
        unreachable!()
    };
    for parameter in parameters.iter() {
        if opaque_input(
            parameter,
            types,
            matches!(parameter, Type::Reference(_, false)),
        ) {
            return Err(failure(
                DiagnosticKind::PureFunctionTypeParameterNotAllowed,
                span,
                "a pure function type takes only shared data and pure callbacks; mutable references, ordinary callbacks and dyn inputs are not supported",
            ));
        }
        if !matches!(parameter, Type::Reference(..))
            && own_violation_with(parameter, types, true).is_some()
        {
            return Err(failure(
                DiagnosticKind::PureFunctionTypeParameterNotAllowed,
                span,
                "a value parameter of a pure function type must be plain data; use a shared reference",
            ));
        }
    }
    Ok(())
}

fn plain_part(ty: &Type, types: &TypeContext<'_>) -> bool {
    match ty {
        Type::Integer(..)
        | Type::Binary(_)
        | Type::Decimal(_)
        | Type::FixedPoint(..)
        | Type::Rational(_)
        | Type::Simd(_)
        | Type::Bool
        | Type::Unit
        | Type::Char
        | Type::Utf8Char
        | Type::String
        | Type::Utf8String
        | Type::Array(_)
        | Type::List(_)
        | Type::Vec(_)
        // Plain data includes static `FnPtr` values (Copy pointer constants without mutable state or Drop).
        | Type::Tuple(_)
        | Type::FnPtr(_) => true,
        Type::FixedArray(_, length) => matches!(**length, Type::Length(_)),
        Type::Record(id, _) => !types.records[*id].user_drop,
        Type::Union(id, _) => !types.unions[*id].user_drop,
        Type::Reference(..)
        | Type::Shared(..)
        | Type::Handle(..)
        | Type::Once(_)
        | Type::Dyn(_)
        | Type::Function(..)
        | Type::ArrayView(_)
        | Type::Length(_)
        | Type::Error
        | Type::Variable(_)
        | Type::Infer(_)
        | Type::Partial(_)
        | Type::Application(..) => false,
    }
}

fn own_violation_with(ty: &Type, types: &TypeContext<'_>, template: bool) -> Option<Type> {
    let found = std::cell::RefCell::new(None);
    types.stored_all(ty, |part| {
        let plain = plain_part(part, types)
            || (template
                && matches!(
                    part,
                    Type::Variable(_)
                        | Type::Application(..)
                        | Type::FixedArray(..)
                        | Type::FixedPoint(..)
                ));
        if !plain {
            found.borrow_mut().get_or_insert_with(|| part.clone());
        }
        plain
    });
    found.into_inner()
}

/// The first part of a concrete `ty` that is not plain data (A19's rule for an `own` parameter), or `None`. B10 asks
/// it of the captures and the result of `Domain.run`.
pub(crate) fn own_violation(ty: &Type, types: &TypeContext<'_>) -> Option<Type> {
    own_violation_with(ty, types, false)
}

pub(crate) fn what(ty: &Type, types: &TypeContext<'_>) -> &'static str {
    match ty {
        Type::Reference(..) => "a reference",
        Type::Shared(..) => "an 'Rc' or 'Arc'",
        Type::Handle(..) => "an extern handle",
        Type::Function(..) | Type::Dyn(_) | Type::Once(_) => "a function or 'dyn'",
        _ if ty.has_user_drop(types) => "a value with a user Drop",
        _ => "a type that is not plain data",
    }
}

pub(super) fn check_parameter(
    parameter: &Parameter,
    ty: &Type,
    owned: bool,
    types: &TypeContext<'_>,
) -> Result<(), Diagnostic> {
    let message = if parameter.mutable {
        Some(
            "a pure def parameter cannot be 'mut'; bind a mutable local in the body instead".into(),
        )
    } else if owned && matches!(ty, Type::Reference(..)) {
        Some("'own' cannot apply to a reference; write 'ref T' or 'own T'".into())
    } else if matches!(ty, Type::Reference(_, true)) {
        Some(format!(
            "a pure def takes only shared references; take '{}' with 'ref' and return the new value",
            parameter.name.text
        ))
    } else if owned {
        own_violation_with(ty, types, true).map(|part| format!(
            "an 'own' parameter of a pure def must be plain data; '{}' holds {}; take it with 'ref'",
            ty.display(types), what(&part, types)
        ))
    } else if opaque_input(ty, types, true) {
        Some(format!(
            "a pure def cannot take a value that holds a function or 'dyn' ('{}'); pass the data it needs instead",
            ty.display(types)
        ))
    } else {
        None
    };
    message.map_or(Ok(()), |message| {
        Err(failure(
            DiagnosticKind::PureParameterNotAllowed,
            parameter.name.span,
            message,
        ))
    })
}

pub(super) fn borrow_parameter(ty: &Type, owned: bool, types: &TypeContext<'_>) -> bool {
    !owned && !matches!(ty, Type::Reference(..)) && !(ty.is_copy(types) && !ty.needs_drop(types))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    Outside,
    Debug,
    Clock,
    Task,
    State,
    Gpu,
    Dyn,
    /// B10: `Domain.run` inside a pure body would nest failure domains, whose meaning v1 leaves open (D8).
    Domain,
}

/// Classifies a built-in function for A19 purity diagnostics, derived from the single
/// `effects::builtin_facts` table with refined diagnostic categories for `Domain.run` and
/// clock/benchmark/seed primitives.
fn builtin_effect(builtin: Builtin) -> Option<Category> {
    use crate::check::effects::Effect as E;
    use Builtin::*;
    match builtin {
        DomainRun => return Some(Category::Domain),
        BenchNow | BenchConsume | GenSeed | TimeSleep | TimeAfter | TimeTick | TimerCreate
        | TimerReset | TickerCreate | TickerReset | ContextWithTimeout | ContextWithDeadline => {
            return Some(Category::Clock);
        }
        _ => {}
    }
    let facts = crate::check::effects::builtin_facts(builtin);
    if facts.dynamic {
        return Some(Category::Dyn);
    }
    match facts.effect? {
        E::Debug => Some(Category::Debug),
        E::Io | E::Os | E::Net | E::Extern => Some(Category::Outside),
        E::Task => Some(Category::Task),
        E::Atomic | E::Rc => Some(Category::State),
        E::Gpu => Some(Category::Gpu),
        E::Alloc | E::Copy | E::Diverge | E::MainThread | E::Pinned | E::Trap | E::UserDrop => None,
    }
}

pub(crate) fn builtin_impure(builtin: Builtin) -> bool {
    builtin_effect(builtin).is_some()
}

pub(crate) fn is_while_let_flag_local(local: &Local) -> bool {
    local.provenance == crate::syntax::Provenance::Generated
        && (local.name.starts_with("$computation_while_let_more_")
            || local.name.starts_with("$computation_while_let_off_"))
}

pub(crate) fn resolved_builtin(module: &CheckedModule, callee: &TypedExpr) -> Option<Builtin> {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(instance)) => Some(instance.builtin),
        TypedExprKind::Function(FunctionRef::User(id)) => module
            .functions
            .get(*id)
            .and_then(crate::check::effects::wrapper_builtin),
        _ => None,
    }
}

pub(crate) fn collect_while_let_flag_init_calls(
    module: &CheckedModule,
    local: &Local,
    value: &TypedExpr,
    flag_locals: &mut BTreeSet<usize>,
    ignored_flag_calls: &mut BTreeSet<*const TypedExpr>,
) {
    if !is_while_let_flag_local(local) {
        return;
    }
    flag_locals.insert(local.id);
    if let TypedExprKind::Call(callee, args) = &value.kind
        && let Some(builtin) = resolved_builtin(module, callee)
    {
        if builtin == Builtin::ArcNew
            && let Some(inner) = args.first()
            && matches!(
                &inner.kind,
                TypedExprKind::Call(inner_callee, _)
                    if resolved_builtin(module, inner_callee) == Some(Builtin::AtomicCreate)
            )
        {
            ignored_flag_calls.insert(value as *const TypedExpr);
            ignored_flag_calls.insert(inner as *const TypedExpr);
        } else if builtin == Builtin::ArcShare {
            ignored_flag_calls.insert(value as *const TypedExpr);
        }
    }
}

pub(crate) fn identity_parameter_index(
    module: &CheckedModule,
    callee: &TypedExpr,
    arg_count: usize,
) -> Option<usize> {
    let mut target = callee;
    while let TypedExprKind::Cast(inner)
    | TypedExprKind::Borrow(inner, false)
    | TypedExprKind::BorrowOperand(inner)
    | TypedExprKind::Dereference(inner)
    | TypedExprKind::ReferenceOperand(inner) = &target.kind
    {
        target = inner;
    }
    let id = match &target.kind {
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            *id
        }
        _ => return None,
    };
    let func = module.functions.get(id)?;
    if func.capture_count != 0 || func.parameters.len() != arg_count {
        return None;
    }
    let mut body = &func.body;
    loop {
        body = match &body.kind {
            TypedExprKind::Cast(inner)
            | TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner) => inner,
            TypedExprKind::Block { bindings, result } if bindings.is_empty() => result,
            _ => break,
        };
    }
    let TypedExprKind::Local(local_id) = &body.kind else {
        return None;
    };
    func.parameters.iter().position(|p| p.id == *local_id)
}

pub(crate) fn is_while_let_flag_call(
    module: &CheckedModule,
    expression: &TypedExpr,
    flag_locals: &BTreeSet<usize>,
) -> bool {
    fn peels_to_flag(
        module: &CheckedModule,
        expr: &TypedExpr,
        flag_locals: &BTreeSet<usize>,
    ) -> bool {
        match &expr.kind {
            TypedExprKind::Local(id) => flag_locals.contains(id),
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Cast(inner) => peels_to_flag(module, inner, flag_locals),
            TypedExprKind::Call(callee, args)
                if resolved_builtin(module, callee) == Some(Builtin::ArcGet) =>
            {
                args.first()
                    .is_some_and(|arg| peels_to_flag(module, arg, flag_locals))
            }
            _ => false,
        }
    }
    let TypedExprKind::Call(callee, args) = &expression.kind else {
        return false;
    };
    let Some(builtin) = resolved_builtin(module, callee) else {
        return false;
    };
    matches!(
        builtin,
        Builtin::ArcGet | Builtin::AtomicLoad | Builtin::AtomicStore
    ) && args
        .first()
        .is_some_and(|arg| peels_to_flag(module, arg, flag_locals))
}

fn closed_task_operation(builtin: Builtin) -> bool {
    matches!(
        builtin,
        Builtin::ParallelInit
            | Builtin::ParallelInitWith
            | Builtin::ParallelMap
            | Builtin::ParallelMapRef
            | Builtin::ParallelReduce
            | Builtin::ParallelForEachChunk
            | Builtin::ParallelForEachChunkWith
    )
}

#[derive(Clone, Debug)]
pub(crate) enum Effect {
    Host(String),
    Builtin(Builtin, Category),
    Dyn,
    UserDrop(String),
    Io,
    Unresolved,
}

impl Effect {
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Host(name) => format!("calls the extern function '{name}'"),
            Self::Builtin(Builtin::AllocCounter, Category::Debug) => {
                "reads allocation counters".into()
            }
            Self::Builtin(builtin, category) => {
                let name = builtin.name();
                match category {
                    Category::Outside => format!("reads or writes the outside world ('{name}')"),
                    Category::Debug => "prints debug output".into(),
                    Category::Clock => {
                        format!(
                            "reads the clock, a random source, or a benchmark counter ('{name}')"
                        )
                    }
                    Category::Task => {
                        format!(
                            "starts or waits for a tzroutine or a parallel operation ('{name}')"
                        )
                    }
                    Category::State => format!("uses shared mutable state ('{name}')"),
                    Category::Gpu => format!("uses the GPU ('{name}')"),
                    Category::Dyn => "uses dyn dispatch".into(),
                    Category::Domain => "runs a failure domain ('Domain.run')".into(),
                }
            }
            Self::Dyn => "uses dyn dispatch".into(),
            Self::UserDrop(ty) => format!("holds a value whose type has a user Drop ('{ty}')"),
            Self::Io => "may read or write the outside world by executing an I/O action".into(),
            Self::Unresolved => "cannot be proven pure".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Impurity {
    pub reason: String,
    pub chain: String,
    pub span: Span,
}

#[derive(Clone, Copy)]
struct Limits {
    functions: usize,
    nodes: usize,
}

const LIMITS: Limits = Limits {
    functions: 4096,
    nodes: 2_097_152,
};

/// The limits of one validation of a whole module, which a dependency summary adds its recorded
/// counts to (PB20).
pub(crate) const FUNCTION_LIMIT: usize = LIMITS.functions;
pub(crate) const NODE_LIMIT: usize = LIMITS.nodes;

#[derive(Debug)]
pub(crate) struct LimitExceeded;

struct Scanned {
    effect: Option<(Effect, Span)>,
    edges: Vec<(usize, Span)>,
}

struct Scanner<'a> {
    module: &'a CheckedModule,
    limits: Limits,
    nodes: usize,
    scanned: BTreeMap<usize, Scanned>,
    drops: BTreeMap<Type, bool>,
    templates: bool,
    trusted: BTreeSet<usize>,
}

fn position(span: Span) -> (usize, usize, usize) {
    (span.source.unwrap_or(usize::MAX), span.start, span.end)
}

struct CallTarget {
    function: FunctionRef,
    captures: usize,
    direct: bool,
    staged: bool,
}

fn under_applied(mut ty: &Type, arguments: usize) -> bool {
    while let Type::Reference(inner, false) = ty {
        ty = inner;
    }
    matches!(ty, Type::Function(parameters, _) if arguments < parameters.len())
}

#[allow(clippy::too_many_arguments)]
fn closed_callable<'a>(
    module: &CheckedModule,
    expression: &'a TypedExpr,
    aliases: &BTreeMap<usize, &'a TypedExpr>,
    trusted: &BTreeSet<usize>,
    templates: bool,
    nodes: &mut usize,
    maximum: usize,
    active: &mut Vec<&'a TypedExpr>,
    bound_callbacks: Option<&mut Vec<&'a TypedExpr>>,
) -> Result<Option<Vec<CallTarget>>, LimitExceeded> {
    let staged = expression.ty.function_purity() == Some(FnPurity::Pure)
        || matches!(expression.ty, Type::Once(_));
    let mut pending = vec![(expression, 0usize, true, staged)];
    let mut local_aliases: BTreeMap<usize, &'a TypedExpr> = BTreeMap::new();
    let mut locals: BTreeSet<(usize, usize, bool, bool)> = BTreeSet::new();
    let mut bound_callbacks = bound_callbacks;
    let mut targets = Vec::new();
    while let Some((value, bound, direct, staged)) = pending.pop() {
        *nodes += 1;
        if *nodes > maximum {
            return Err(LimitExceeded);
        }
        let mut ty = &value.ty;
        while let Type::Reference(inner, false) = ty {
            ty = inner;
        }
        if !staged
            && matches!(ty, Type::Function(parameters, result)
            if parameters.purity.is_pure() && result.function_purity().is_some_and(|p| !p.is_pure()))
        {
            return Ok(None);
        }
        use TypedExprKind as K;
        match &value.kind {
            K::Function(function) => targets.push(CallTarget {
                function: function.clone(),
                captures: bound,
                direct,
                staged,
            }),
            K::Closure(id, captures) => {
                targets.push(CallTarget {
                    function: FunctionRef::User(*id),
                    captures: bound + captures.len(),
                    direct,
                    staged,
                });
                pending.extend(
                    captures
                        .iter()
                        .filter(|capture| capture.ty.function_purity().is_some())
                        .map(|capture| {
                            (
                                capture,
                                0,
                                false,
                                capture.ty.function_purity() == Some(FnPurity::Pure),
                            )
                        }),
                );
            }
            K::GenericFunction(id, _) if templates => targets.push(CallTarget {
                function: FunctionRef::User(*id),
                captures: bound,
                direct,
                staged,
            }),
            K::Lambda(lam) if templates => {
                active.push(&lam.body);
                for capture in lam.captures.iter().filter(|capture| {
                    capture.ty.function_purity().is_some_and(|p| !p.is_pure())
                        && !trusted.contains(&capture.id)
                }) {
                    if !locals.insert((capture.id, 0, false, false)) {
                        continue;
                    }
                    let Some(value) = local_aliases
                        .get(&capture.id)
                        .or_else(|| aliases.get(&capture.id))
                    else {
                        return Ok(None);
                    };
                    pending.push((value, 0, false, false));
                }
            }
            K::Method(..) | K::TypeFunction(..) if templates => {}
            K::Local(id)
                if trusted.contains(id) || value.ty.function_purity() == Some(FnPurity::Pure) => {}
            K::Local(id) => {
                if locals.insert((*id, bound, direct, staged)) {
                    let Some(value) = local_aliases.get(id).or_else(|| aliases.get(id)) else {
                        return Ok(None);
                    };
                    pending.push((value, bound, direct, staged));
                }
            }
            K::Cast(value)
            | K::SaturatingIndex(value)
            | K::FromEnd { offset: value, .. }
            | K::Borrow(value, _)
            | K::BorrowOperand(value)
            | K::Dereference(value) => pending.push((value, bound, direct, staged)),
            K::Block { bindings, result } => {
                for (local, binding) in bindings {
                    if !local.mutable {
                        local_aliases.insert(local.id, binding);
                    }
                }
                pending.push((result, bound, direct, staged));
            }
            K::If {
                then_branch,
                else_branch,
                ..
            } => {
                pending.push((then_branch, bound, direct, staged));
                pending.push((else_branch, bound, direct, staged));
            }
            K::Match(matched) => {
                for arm in &matched.arms {
                    pending.push((&arm.body, bound, direct, staged));
                }
            }
            K::Call(callee, arguments)
                if let Some(idx) = identity_parameter_index(module, callee, arguments.len()) =>
            {
                pending.push((&arguments[idx], bound, direct, staged));
                for (j, argument) in arguments.iter().enumerate() {
                    if j != idx && argument.ty.function_purity().is_some() {
                        pending.push((
                            argument,
                            0,
                            false,
                            argument.ty.function_purity() == Some(FnPurity::Pure),
                        ));
                    }
                }
            }
            K::Call(callee, arguments) if under_applied(&callee.ty, arguments.len()) => {
                pending.push((callee, bound + arguments.len(), direct, staged));
                for argument in arguments {
                    if argument.ty.function_purity().is_some() {
                        if let Some(deferred_args) = bound_callbacks.as_deref_mut() {
                            deferred_args.push(argument);
                        } else {
                            pending.push((
                                argument,
                                0,
                                false,
                                argument.ty.function_purity() == Some(FnPurity::Pure),
                            ));
                        }
                    }
                }
            }
            _ if value.ty.function_purity() == Some(FnPurity::Pure) => {}
            _ => return Ok(None),
        }
    }
    Ok(Some(targets))
}

/// Whether `callee` is `$requires` or `$ensures`, or the generated function that wraps one.
fn contract_check(module: &CheckedModule, callee: &TypedExpr) -> bool {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(instance)) => matches!(
            instance.builtin,
            Builtin::ContractRequires | Builtin::ContractEnsures
        ),
        TypedExprKind::Function(FunctionRef::User(id)) => {
            let function = &module.functions[*id];
            function.module == "$builtin"
                && matches!(function.name.as_str(), "$requires" | "$ensures")
        }
        _ => false,
    }
}

fn standard_io(module: &CheckedModule, ty: &Type) -> bool {
    matches!(ty, Type::Record(id, _) if module.records[*id].name == "IO.IO"
        && module.records[*id].origin == ModuleOrigin::Std)
}

fn io_function(function: &CheckedFunction) -> bool {
    function.module == "IO" && function.origin.module == ModuleOrigin::Std
}

fn unproven_call_stage(mut ty: &Type, mut arguments: usize) -> bool {
    loop {
        while let Type::Reference(inner, false) = ty {
            ty = inner;
        }
        let Type::Function(parameters, result) = ty else {
            return true;
        };
        if arguments <= parameters.len() {
            return false;
        }
        if parameters.is_empty() || result.function_purity() != Some(FnPurity::Pure) {
            return true;
        }
        arguments -= parameters.len();
        ty = result;
    }
}

impl<'a> Scanner<'a> {
    fn new(module: &'a CheckedModule, limits: Limits) -> Self {
        Self {
            module,
            limits,
            nodes: 0,
            scanned: BTreeMap::new(),
            drops: BTreeMap::new(),
            templates: false,
            trusted: BTreeSet::new(),
        }
    }

    fn targets(
        &mut self,
        targets: Vec<CallTarget>,
        arguments: Option<usize>,
        edges: &mut Vec<(usize, Span)>,
        span: Span,
    ) -> bool {
        for target in targets {
            let FunctionRef::User(id) = target.function else {
                if matches!(target.function, FunctionRef::Builtin(instance) if builtin_impure(instance.builtin) && !closed_task_operation(instance.builtin))
                {
                    return false;
                }
                continue;
            };
            let function = &self.module.functions[id];
            let supplied = target.captures
                + if target.direct {
                    arguments.unwrap_or(0)
                } else {
                    0
                };
            if arguments.is_none()
                && !target.staged
                && function
                    .signature
                    .result
                    .function_purity()
                    .is_some_and(|p| !p.is_pure())
            {
                return false;
            }
            if supplied > function.signature.parameters.len()
                && function.signature.result.function_purity() != Some(FnPurity::Pure)
            {
                return false;
            }
            if function
                .signature
                .parameters
                .iter()
                .skip(supplied)
                .any(|ty| ty.function_purity().is_some_and(|p| !p.is_pure()))
            {
                return false;
            }
            self.trusted.insert(id);
            edges.push((id, span));
        }
        true
    }

    fn scan(&mut self, id: usize) -> Result<(), LimitExceeded> {
        if self.scanned.contains_key(&id) {
            return Ok(());
        }
        if self.scanned.len() >= self.limits.functions {
            return Err(LimitExceeded);
        }
        let function = &self.module.functions[id];
        let mut effect = (function.origin.purity.is_io()
            || (io_function(function) && function.name.split(".$mono.").next() == Some("run")))
        .then_some((Effect::Io, function.span));
        for parameter in function.parameters.iter().take(function.capture_count) {
            if !self.module.types().stored_all(&parameter.ty, |part| {
                !part.has_user_drop(&self.module.types())
            }) {
                effect = Some((
                    Effect::UserDrop(parameter.ty.display(&self.module.types())),
                    parameter.span,
                ));
            }
        }
        let trusted = function
            .parameters
            .iter()
            .filter(|parameter| {
                self.trusted.contains(&id)
                    && !parameter.mutable
                    && parameter.ty.function_purity().is_some()
            })
            .map(|parameter| parameter.id)
            .collect();
        // E15: an extern function marked `@trusted pure` is as pure as a `pure def`.
        let vouched = matches!(function.body.kind, TypedExprKind::HostCall(..))
            && function.origin.trusted.is_some_and(|bits| {
                crate::syntax::trusted_property_bit("pure").is_some_and(|pure| bits & pure != 0)
            });
        let body = if vouched {
            Vec::new()
        } else {
            vec![&function.body]
        };
        let flag_locals = function
            .parameters
            .iter()
            .filter(|param| is_while_let_flag_local(param))
            .map(|param| param.id)
            .collect();
        let mut scanned =
            self.scan_body(body, BTreeMap::new(), trusted, effect, None, flag_locals)?;
        if let Some((Effect::Host(ref mut name), _)) = scanned.effect
            && !name.starts_with("data ")
            && !name.starts_with("view ")
        {
            *name = function
                .qualified_name()
                .split(".$mono.")
                .next()
                .unwrap()
                .to_owned();
        }
        self.scanned.insert(id, scanned);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn check_call(
        &mut self,
        callee: &'a TypedExpr,
        arguments: &[&'a TypedExpr],
        argument_count: usize,
        span: Span,
        aliases: &BTreeMap<usize, &'a TypedExpr>,
        trusted: &BTreeSet<usize>,
        pending: &mut Vec<&'a TypedExpr>,
        edges: &mut Vec<(usize, Span)>,
    ) -> Result<Option<Effect>, LimitExceeded> {
        let mut bound_callbacks = Vec::new();
        let targets = closed_callable(
            self.module,
            callee,
            aliases,
            trusted,
            self.templates,
            &mut self.nodes,
            self.limits.nodes,
            pending,
            Some(&mut bound_callbacks),
        )?;
        let deferred = targets.as_ref().is_some_and(|targets| {
            !targets.is_empty()
                && targets.iter().all(|target| {
                    matches!(target.function, FunctionRef::User(id) if io_function(&self.module.functions[id])
                        && !self.module.functions[id].name.starts_with('$')
                        && standard_io(self.module, &self.module.functions[id].signature.result))
                })
        });
        let builtin_effect_of = |targets: &Option<Vec<CallTarget>>| {
            targets.as_ref().and_then(|targets| {
                targets.iter().find_map(|target| {
                    if let FunctionRef::Builtin(instance) = &target.function {
                        builtin_effect(instance.builtin)
                            .filter(|_| !closed_task_operation(instance.builtin))
                            .map(|category| Effect::Builtin(instance.builtin, category))
                    } else {
                        None
                    }
                })
            })
        };
        let mut call_effect = builtin_effect_of(&targets);
        let mut closed = targets.is_some() && !unproven_call_stage(&callee.ty, argument_count);
        if let Some(targets) = targets {
            closed &= self.targets(targets, Some(argument_count), edges, span);
        }
        for argument in bound_callbacks.into_iter().chain(arguments.iter().copied()) {
            if argument.ty.function_purity().is_some() {
                if deferred {
                    continue;
                }
                let targets = closed_callable(
                    self.module,
                    argument,
                    aliases,
                    trusted,
                    self.templates,
                    &mut self.nodes,
                    self.limits.nodes,
                    pending,
                    None,
                )?;
                call_effect = call_effect.or_else(|| builtin_effect_of(&targets));
                closed &= targets.is_some();
                if let Some(targets) = targets {
                    closed &= self.targets(targets, None, edges, argument.span);
                }
            }
        }
        Ok(call_effect.or_else(|| (!closed).then_some(Effect::Unresolved)))
    }

    fn scan_body(
        &mut self,
        mut pending: Vec<&'a TypedExpr>,
        mut aliases: BTreeMap<usize, &'a TypedExpr>,
        trusted: BTreeSet<usize>,
        mut effect: Option<(Effect, Span)>,
        mut variables: Option<&mut BTreeSet<String>>,
        mut flag_locals: BTreeSet<usize>,
    ) -> Result<Scanned, LimitExceeded> {
        let mut edges = Vec::new();
        let mut read_places = BTreeSet::new();
        let mut ignored_flag_calls: BTreeSet<*const TypedExpr> = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let types = self.module.types();
        while let Some(expression) = pending.pop() {
            // Closed local recursion can enqueue the same callable body again.
            if self.templates && !visited.insert(std::ptr::from_ref(expression)) {
                continue;
            }
            self.nodes += 1;
            if self.nodes > self.limits.nodes {
                return Err(LimitExceeded);
            }
            if let Some(variables) = &mut variables {
                if !matches!(expression.kind, TypedExprKind::Lambda { .. }) {
                    variables.extend(polymorph::variables(&expression.ty));
                }
                match &expression.kind {
                    TypedExprKind::Lambda(lam) => variables.extend(
                        lam.captures
                            .iter()
                            .flat_map(|capture| polymorph::variables(&capture.ty)),
                    ),
                    TypedExprKind::GenericFunction(_, arguments) => {
                        variables.extend(arguments.iter().flat_map(polymorph::variables))
                    }
                    TypedExprKind::Method(m) => {
                        variables.extend(polymorph::variables(&m.2));
                    }
                    TypedExprKind::TypeFunction(tf) => {
                        variables.extend(polymorph::variables(&tf.receiver));
                    }
                    _ => {}
                }
            }
            if let TypedExprKind::Block { bindings, .. } = &expression.kind {
                for (local, value) in bindings {
                    if !local.mutable {
                        aliases.insert(local.id, value);
                    }
                    collect_while_let_flag_init_calls(
                        self.module,
                        local,
                        value,
                        &mut flag_locals,
                        &mut ignored_flag_calls,
                    );
                }
            }
            let place = match &expression.kind {
                TypedExprKind::Field(value, _)
                | TypedExprKind::Index(value, _)
                | TypedExprKind::Length(value)
                | TypedExprKind::Borrow(value, _)
                | TypedExprKind::BorrowOperand(value) => Some(value.as_ref()),
                _ => None,
            };
            if let Some(place) = place
                && matches!(
                    place.kind,
                    TypedExprKind::Local(_)
                        | TypedExprKind::Dereference(_)
                        | TypedExprKind::Field(..)
                        | TypedExprKind::Index(..)
                )
            {
                read_places.insert(place as *const TypedExpr);
            }
            let has_drop = !read_places.contains(&(expression as *const TypedExpr))
                && *self.drops.entry(expression.ty.clone()).or_insert_with(|| {
                    !types.stored_all(&expression.ty, |part| !part.has_user_drop(&types))
                });
            let found = if has_drop {
                Some(Effect::UserDrop(expression.ty.display(&types)))
            } else {
                use TypedExprKind as K;
                match &expression.kind {
                    K::HostCall(import, _) => {
                        Some(Effect::Host(if let Some(data) = &import.data {
                            format!("data {}", data.name)
                        } else if let Some(dir) = import.view {
                            format!("view {}", dir.as_str())
                        } else {
                            import.native_symbol.clone()
                        }))
                    }
                    // Spawning outlives the call, unlike the closed task operations (TZ02).
                    K::RoutineGo(_) => Some(Effect::Builtin(Builtin::RoutineGo, Category::Task)),
                    // A select waits on channels (TZ04), as Channel.recv does.
                    K::SelectWait(_) => {
                        Some(Effect::Builtin(Builtin::ChannelRecv, Category::State))
                    }
                    // Routine.scope spawns, as Routine.go does (TZ11): never pure.
                    K::Parallel(Builtin::RoutineScope, _) => {
                        Some(Effect::Builtin(Builtin::RoutineScope, Category::Task))
                    }
                    // F22: Parallel.init_with_worker shares mutable per-worker state across
                    // dynamically assigned indices, so it is not statically sequential-equivalent.
                    K::Parallel(Builtin::ParallelInitWithWorker, _) => Some(Effect::Builtin(
                        Builtin::ParallelInitWithWorker,
                        Category::Task,
                    )),
                    K::Parallel(_, arguments) => {
                        let mut closed = true;
                        for argument in arguments
                            .iter()
                            .filter(|argument| argument.ty.function_purity().is_some())
                        {
                            let targets = closed_callable(
                                self.module,
                                argument,
                                &aliases,
                                &trusted,
                                self.templates,
                                &mut self.nodes,
                                self.limits.nodes,
                                &mut pending,
                                None,
                            )?;
                            closed &= targets.is_some_and(|targets| {
                                self.targets(targets, None, &mut edges, argument.span)
                            });
                        }
                        (!closed).then_some(Effect::Unresolved)
                    }
                    K::DynDispatch { .. } => Some(Effect::Dyn),
                    K::Call(callee, arguments) => {
                        if ignored_flag_calls.contains(&(expression as *const TypedExpr))
                            || is_while_let_flag_call(self.module, expression, &flag_locals)
                        {
                            None
                        } else {
                            let arg_refs: Vec<&TypedExpr> = arguments.iter().collect();
                            self.check_call(
                                callee,
                                &arg_refs,
                                arguments.len(),
                                expression.span,
                                &aliases,
                                &trusted,
                                &mut pending,
                                &mut edges,
                            )?
                        }
                    }
                    K::Binary(BinaryOp::Pipe, lhs, rhs) => {
                        if let K::Call(callee, partial) = &rhs.kind
                            && under_applied(&callee.ty, partial.len())
                        {
                            let mut args: Vec<&TypedExpr> = partial.iter().collect();
                            args.push(lhs);
                            self.check_call(
                                callee,
                                &args,
                                args.len(),
                                expression.span,
                                &aliases,
                                &trusted,
                                &mut pending,
                                &mut edges,
                            )?
                        } else {
                            self.check_call(
                                rhs,
                                &[lhs.as_ref()],
                                1,
                                expression.span,
                                &aliases,
                                &trusted,
                                &mut pending,
                                &mut edges,
                            )?
                        }
                    }
                    K::StructuralCompare(_, values) => {
                        let mut found = None;
                        for method in values.iter().filter(|v| matches!(v.ty, Type::Function(..))) {
                            let arity = match &method.ty {
                                Type::Function(params, _) => params.len(),
                                _ => 2,
                            };
                            let step = self.check_call(
                                method,
                                &[],
                                arity,
                                expression.span,
                                &aliases,
                                &trusted,
                                &mut pending,
                                &mut edges,
                            )?;
                            found = found.or(step);
                        }
                        found
                    }
                    K::StructuralHash(values) | K::StructuralDisplay(values) => {
                        let mut found = None;
                        for method in values.iter().filter(|v| matches!(v.ty, Type::Function(..))) {
                            let arity = match &method.ty {
                                Type::Function(params, _) => params.len(),
                                _ => 1,
                            };
                            let step = self.check_call(
                                method,
                                &[],
                                arity,
                                expression.span,
                                &aliases,
                                &trusted,
                                &mut pending,
                                &mut edges,
                            )?;
                            found = found.or(step);
                        }
                        found
                    }
                    K::Interpolated(interpolation) => {
                        let mut found = None;
                        for hole in &interpolation.holes {
                            if let Some(method) = &hole.method {
                                let step = self.check_call(
                                    method,
                                    &[],
                                    if hole.custom { 2 } else { 1 },
                                    expression.span,
                                    &aliases,
                                    &trusted,
                                    &mut pending,
                                    &mut edges,
                                )?;
                                found = found.or(step);
                            }
                        }
                        found
                    }
                    K::NewArray(_, initializer) | K::NewList(_, initializer) => self.check_call(
                        initializer,
                        &[],
                        1,
                        expression.span,
                        &aliases,
                        &trusted,
                        &mut pending,
                        &mut edges,
                    )?,
                    K::GenericFunction(..) if self.templates => None,
                    K::Method(..) | K::TypeFunction { .. } | K::Lambda { .. } if self.templates => {
                        None
                    }
                    K::Error
                    | K::GenericFunction(..)
                    | K::Method(..)
                    | K::TypeFunction { .. }
                    | K::Lambda { .. }
                    | K::CaseConstructor { .. } => Some(Effect::Unresolved),
                    K::Function(_) | K::Closure(..) if matches!(expression.ty, Type::Once(_)) => {
                        let targets = closed_callable(
                            self.module,
                            expression,
                            &aliases,
                            &trusted,
                            self.templates,
                            &mut self.nodes,
                            self.limits.nodes,
                            &mut pending,
                            None,
                        )?;
                        (!targets.is_some_and(|targets| {
                            self.targets(targets, None, &mut edges, expression.span)
                        }))
                        .then_some(Effect::Unresolved)
                    }
                    K::Function(_) | K::Closure(..) => None,
                    K::Int(_)
                    | K::Float(_)
                    | K::Rational(_)
                    | K::GenericInteger(..)
                    | K::GenericFloat(_)
                    | K::ConstParam(_)
                    | K::String(_)
                    | K::ByteString(_)
                    | K::Bool(_)
                    | K::Unit
                    | K::Break
                    | K::Continue
                    | K::Return(_)
                    | K::Local(_)
                    | K::Static(_)
                    | K::Unary(..)
                    | K::Binary(..)
                    | K::If { .. }
                    | K::While { .. }
                    | K::ForRange { .. }
                    | K::ForEach { .. }
                    | K::Match { .. }
                    | K::Block { .. }
                    | K::Record(_)
                    | K::RecordUpdate { .. }
                    | K::Array(_)
                    | K::List(_)
                    | K::Tuple(_)
                    | K::ListTail(..)
                    | K::NewLiteral(_)
                    | K::Field(..)
                    | K::Index(..)
                    | K::Slice { .. }
                    | K::Length(_)
                    | K::StringLength(_)
                    | K::Borrow(..)
                    | K::BorrowOperand(_)
                    | K::Dereference(_)
                    | K::ReferenceOperand(_)
                    | K::Assign(..)
                    | K::Cast(_)
                    | K::SaturatingIndex(_)
                    | K::FromEnd { .. }
                    | K::Construct { .. }
                    | K::UnionTag(_)
                    | K::UnionPayload { .. }
                    | K::Checked(_)
                    | K::Try(_)
                    | K::RaisedException
                    | K::Reraise
                    | K::CoverageCounter(_) => None,
                }
            };
            if let Some(found) = found
                && effect
                    .as_ref()
                    .is_none_or(|(_, span)| position(expression.span) < position(*span))
            {
                effect = Some((found, expression.span));
            }
            // A21: the conditions of contract lines are checked by `contracts::validate_purity`
            // (`E1033`); a `pure def` does not report them again.
            if let TypedExprKind::Call(callee, _) = &expression.kind
                && contract_check(self.module, callee)
            {
                continue;
            }
            if !matches!(expression.kind, TypedExprKind::Lambda(..)) {
                pending.extend(expression.children());
            } else if matches!(expression.ty, Type::Once(_))
                && let TypedExprKind::Lambda(lam) = &expression.kind
            {
                pending.push(&lam.body);
            }
        }
        edges.sort_by_key(|(id, span)| (position(*span), *id));
        edges.dedup();
        Ok(Scanned { effect, edges })
    }

    fn value_witness(
        &mut self,
        expression: &'a TypedExpr,
        aliases: &BTreeMap<usize, &'a TypedExpr>,
    ) -> Result<Option<(Effect, Impurity)>, LimitExceeded> {
        let TypedExprKind::Lambda(lam) = &expression.kind else {
            unreachable!("template value roots are lambdas")
        };
        let (parameters, captures) = (&lam.parameters, &lam.captures);
        let types = self.module.types();
        let invalid = parameters.iter().any(|parameter| {
            opaque_input(
                &parameter.ty,
                &types,
                matches!(parameter.ty, Type::Reference(_, false)),
            ) || (!matches!(parameter.ty, Type::Reference(..))
                && own_violation_with(&parameter.ty, &types, true).is_some())
        }) || captures.iter().any(|capture| {
            !is_while_let_flag_local(capture)
                && (!types.stored_all(&capture.ty, |part| !part.has_user_drop(&types))
                    || (!matches!(capture.ty, Type::Reference(..))
                        && capture.ty.function_purity().is_none()
                        && own_violation_with(&capture.ty, &types, true).is_some()))
        });
        let flag_locals = captures
            .iter()
            .filter(|capture| is_while_let_flag_local(capture))
            .map(|capture| capture.id)
            .collect();
        let mut effect = invalid.then_some((Effect::Unresolved, expression.span));
        let mut pending = Vec::new();
        let targets = closed_callable(
            self.module,
            expression,
            aliases,
            &BTreeSet::new(),
            true,
            &mut self.nodes,
            self.limits.nodes,
            &mut pending,
            None,
        )?;
        let mut edges = Vec::new();
        if !targets.is_some_and(|targets| self.targets(targets, None, &mut edges, expression.span))
        {
            effect = Some((Effect::Unresolved, expression.span));
        }
        self.nodes += aliases.len();
        if self.nodes > self.limits.nodes {
            return Err(LimitExceeded);
        }
        let mut scanned = self.scan_body(
            pending,
            aliases.clone(),
            BTreeSet::new(),
            effect,
            None,
            flag_locals,
        )?;
        scanned.edges.extend(edges);
        // An isolated value root must not replace its enclosing function in the call-graph cache.
        self.witness_from(self.module.functions.len(), Some(scanned))
    }

    fn witness(&mut self, root: usize) -> Result<Option<(Effect, Impurity)>, LimitExceeded> {
        let function = &self.module.functions[root];
        if function
            .signature
            .parameters
            .iter()
            .skip(if self.trusted.contains(&root) {
                function.capture_count
            } else {
                0
            })
            .any(|ty| {
                opaque_input(
                    ty,
                    &self.module.types(),
                    matches!(ty, Type::Reference(_, false)),
                )
            })
        {
            let effect = Effect::Unresolved;
            return Ok(Some((
                effect.clone(),
                Impurity {
                    reason: effect.reason(),
                    chain: String::new(),
                    span: function.span,
                },
            )));
        }
        self.witness_from(root, None)
    }

    fn witness_from(
        &mut self,
        root: usize,
        initial: Option<Scanned>,
    ) -> Result<Option<(Effect, Impurity)>, LimitExceeded> {
        let mut pending = VecDeque::from([root]);
        let mut parents = BTreeMap::from([(root, None)]);
        while let Some(id) = pending.pop_front() {
            let scanned = if id == root
                && let Some(scanned) = &initial
            {
                scanned
            } else {
                self.scan(id)?;
                &self.scanned[&id]
            };
            if let Some((effect, span)) = &scanned.effect {
                let mut path = Vec::new();
                let mut current = id;
                while let Some((parent, edge)) = parents[&current] {
                    path.push((current, edge));
                    current = parent;
                }
                path.reverse();
                let outside = path
                    .iter()
                    .find(|(function, _)| !self.family(*function, root));
                let span = outside.map_or(*span, |(_, span)| *span);
                let chain = path
                    .iter()
                    .take(4)
                    .map(|(function, _)| {
                        crate::check::effects::display_name(&self.module.functions, *function)
                    })
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Ok(Some((
                    effect.clone(),
                    Impurity {
                        reason: effect.reason(),
                        chain,
                        span,
                    },
                )));
            }
            for &(target, span) in &scanned.edges {
                if let std::collections::btree_map::Entry::Vacant(entry) = parents.entry(target) {
                    entry.insert(Some((id, span)));
                    pending.push_back(target);
                }
            }
        }
        Ok(None)
    }

    fn family(&self, mut id: usize, root: usize) -> bool {
        for _ in 0..self.module.functions.len() {
            if id == root {
                return true;
            }
            let Some(parent) = self.module.functions[id].origin.parent else {
                return false;
            };
            id = parent;
        }
        false
    }
}

// D-53's query boundary is shared with B10 and F15, independently of `pure def` roots.
pub(crate) fn reachable_effect(
    module: &CheckedModule,
    root: usize,
) -> Result<Option<Effect>, LimitExceeded> {
    Scanner::new(module, LIMITS)
        .witness(root)
        .map(|witness| witness.map(|(effect, _)| effect))
}

/// `reachable_effect` for the body of a `Parallel.for_each_chunk` callback (F15): its last parameter is the exclusive
/// chunk that the fork-join lends to that call alone, so writing it is the body's job and not an impure source. The
/// other parameters and the captures are checked as `witness` checks every parameter.
pub(crate) fn reachable_effect_of_chunk_body(
    module: &CheckedModule,
    root: usize,
) -> Result<Option<Effect>, LimitExceeded> {
    let parameters = &module.functions[root].signature.parameters;
    let types = module.types();
    if parameters
        .iter()
        .take(parameters.len().saturating_sub(1))
        .any(|ty| opaque_input(ty, &types, matches!(ty, Type::Reference(_, false))))
    {
        return Ok(Some(Effect::Unresolved));
    }
    Scanner::new(module, LIMITS)
        .witness_from(root, None)
        .map(|witness| witness.map(|(effect, _)| effect))
}

pub(crate) fn impurity_of_roots(
    module: &CheckedModule,
    roots: &[usize],
) -> BTreeMap<usize, Impurity> {
    let mut scanner = Scanner::new(module, LIMITS);
    roots
        .iter()
        .filter_map(|&root| match scanner.witness(root) {
            Ok(Some((_, impurity))) => Some((root, impurity)),
            Ok(None) => None,
            Err(_) => Some((
                root,
                Impurity {
                    reason: "cannot be proven pure within the analysis limits".into(),
                    chain: String::new(),
                    span: module.functions[root].span,
                },
            )),
        })
        .collect()
}

pub(super) fn validate(module: &CheckedModule) -> Vec<Diagnostic> {
    validate_with(module, LIMITS)
}

pub(super) fn callback_variables<'a>(
    module: &'a CheckedModule,
    values: Vec<&'a TypedExpr>,
    aliases: BTreeMap<usize, &'a TypedExpr>,
) -> Result<BTreeSet<String>, Diagnostic> {
    let mut variables = BTreeSet::new();
    let Some(value) = values.first() else {
        return Ok(variables);
    };
    let span = value.span;
    let mut scanner = Scanner::new(module, LIMITS);
    scanner.templates = true;
    let mut bodies = Vec::new();
    for value in values {
        closed_callable(
            scanner.module,
            value,
            &aliases,
            &BTreeSet::new(),
            true,
            &mut scanner.nodes,
            LIMITS.nodes,
            &mut bodies,
            None,
        )
        .map_err(|_| {
            Diagnostic::of(
                DiagnosticKind::PureCallbackProofLimit,
                "pure callback API proof exceeds the expression analysis limit; split the program",
                value.span,
            )
        })?;
    }
    scanner
        .scan_body(
            bodies,
            aliases,
            BTreeSet::new(),
            None,
            Some(&mut variables),
            BTreeSet::new(),
        )
        .map_err(|_| {
            Diagnostic::of(
                DiagnosticKind::PureCallbackProofLimit,
                "pure callback API proof exceeds the expression analysis limit; split the program",
                span,
            )
        })?;
    Ok(variables)
}

pub(super) fn validate_templates(module: &CheckedModule) -> Vec<Diagnostic> {
    validate_mode(module, LIMITS, true)
}

fn validate_with(module: &CheckedModule, limits: Limits) -> Vec<Diagnostic> {
    validate_mode(module, limits, false)
}

fn validate_mode(module: &CheckedModule, limits: Limits, templates: bool) -> Vec<Diagnostic> {
    let mut scanner = Scanner::new(module, limits);
    scanner.templates = templates;
    let mut diagnostics = Vec::new();
    let mut roots: BTreeMap<usize, Span> = module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, function)| {
            function.origin.purity.is_pure()
                && (!templates
                    || !function.type_parameters.is_empty()
                    || !function.constraints.is_empty())
        })
        .map(|(id, function)| (id, function.span))
        .collect();
    let value_nodes;
    {
        let mut nodes = 0;
        for function in module.functions.iter().filter(|function| {
            function.origin.pure_values
                && (!templates
                    || !function.type_parameters.is_empty()
                    || !function.constraints.is_empty())
        }) {
            let mut pending = vec![&function.body];
            let mut aliases = BTreeMap::new();
            while let Some(expression) = pending.pop() {
                nodes += 1;
                if nodes > limits.nodes {
                    diagnostics.push(Diagnostic::of(DiagnosticKind::PureValueValidationLimit, "pure function value validation exceeds the expression analysis limit; split the program", expression.span));
                    return diagnostics;
                }
                if let TypedExprKind::Block { bindings, .. } = &expression.kind {
                    aliases.extend(
                        bindings
                            .iter()
                            .filter(|(local, _)| !local.mutable)
                            .map(|(local, value)| (local.id, value)),
                    );
                }
                if expression.ty.function_purity() == Some(FnPurity::Pure) {
                    match &expression.kind {
                        TypedExprKind::Function(FunctionRef::User(id))
                        | TypedExprKind::Closure(id, _)
                        | TypedExprKind::GenericFunction(id, _) => {
                            let captures = match &expression.kind {
                                TypedExprKind::Closure(_, captures) => captures.len(),
                                _ => 0,
                            };
                            let mut qualified = &expression.ty;
                            while let Type::Reference(inner, false) = qualified {
                                qualified = inner;
                            }
                            if matches!(qualified, Type::Function(parameters, _) if parameters.len() + captures != module.functions[*id].signature.parameters.len())
                            {
                                diagnostics.push(failure(DiagnosticKind::PureReturnedFunctionContract, expression.span, "a returned function has a separate effect contract; qualify each call stage explicitly"));
                                continue;
                            }
                            let targets = closed_callable(
                                module,
                                expression,
                                &aliases,
                                &BTreeSet::new(),
                                templates,
                                &mut nodes,
                                limits.nodes,
                                &mut pending,
                                None,
                            );
                            let mut edges = Vec::new();
                            let captures_closed = match targets {
                                Ok(Some(targets)) => {
                                    scanner.targets(targets, None, &mut edges, expression.span)
                                }
                                _ => false,
                            };
                            if !captures_closed {
                                diagnostics.push(failure(DiagnosticKind::PureValueCapturesUnknownCallback, expression.span, "this pure function value captures a callback whose effects are unknown"));
                                continue;
                            }
                            roots.entry(*id).or_insert(expression.span);
                        }
                        TypedExprKind::Lambda { .. } if templates => {
                            match scanner.value_witness(expression, &aliases) {
                                Ok(None) => {}
                                Ok(Some((_, impurity))) => diagnostics.push(failure(DiagnosticKind::ImpurePureFunctionValue,
                                    impurity.span,
                                    format!("this pure function value is not pure: it {}", impurity.reason),
                                )),
                                Err(_) => diagnostics.push(failure(DiagnosticKind::PureValueUnprovable,
                                    expression.span,
                                    "this pure function value cannot be proven pure within the analysis limits",
                                )),
                            }
                        }
                        TypedExprKind::Function(FunctionRef::Builtin(instance)) => {
                            if let Some(category) = builtin_effect(instance.builtin) {
                                diagnostics.push(failure(DiagnosticKind::ImpureBuiltinForPureContract,
                                expression.span,
                                format!(
                                    "this builtin cannot satisfy a pure function contract: it {}",
                                    Effect::Builtin(instance.builtin, category).reason()
                                ),
                            ));
                            }
                        }
                        _ => {}
                    }
                }
                pending.extend(expression.children());
            }
        }
        value_nodes = nodes;
    }
    for (id, span) in roots {
        let function = &module.functions[id];
        if let Some((index, part)) = function
            .signature
            .parameters
            .iter()
            .enumerate()
            .filter(|(index, ty)| {
                !matches!(ty, Type::Reference(..))
                    && !(*index < function.capture_count && ty.function_purity().is_some())
            })
            .find_map(|(index, ty)| {
                own_violation_with(ty, &module.types(), templates).map(|part| (index, part))
            })
        {
            diagnostics.push(failure(
                DiagnosticKind::PureSpecializationOwnParameter,
                function.parameters[index].span,
                format!(
                    "an 'own' parameter of a pure specialization must be plain data; found {}",
                    what(&part, &module.types())
                ),
            ));
            continue;
        }
        match scanner.witness(id) {
            Ok(None) => {}
            Ok(Some((_, impurity))) => {
                let message = if impurity.chain.is_empty() {
                    format!(
                        "this operation is not allowed in a pure def: it {}; move it to a def",
                        impurity.reason
                    )
                } else {
                    format!(
                        "a reachable function is not pure: it {} (through {}); call a pure function or move this call to a def",
                        impurity.reason, impurity.chain
                    )
                };
                diagnostics.push(failure(
                    DiagnosticKind::ImpureOperationInPureDef,
                    impurity.span,
                    message,
                ));
            }
            Err(_) => {
                diagnostics.push(Diagnostic::of(DiagnosticKind::PureDefinitionReachLimit,
                    format!("a pure def reaches more than {} functions or {} expression nodes; split it", limits.functions, limits.nodes),
                    span,
                ));
                break;
            }
        }
    }
    // PB20: what this validation counted against its limits over the whole module.
    let (functions, nodes) = if templates {
        (
            crate::package_summary::Counter::PureTemplateFunctions,
            crate::package_summary::Counter::PureTemplateNodes,
        )
    } else {
        (
            crate::package_summary::Counter::PureFunctions,
            crate::package_summary::Counter::PureNodes,
        )
    };
    crate::package_summary::note(functions, scanner.scanned.len());
    crate::package_summary::note(nodes, value_nodes + scanner.nodes);
    diagnostics
}

/// Whether calling a value of type `ty` with `remaining_args` arguments executes at least one
/// `io` call stage (partial application before the stage saturates does not execute it).
pub(super) fn call_executes_io_stage(mut ty: &Type, mut remaining_args: usize) -> bool {
    loop {
        while let Type::Reference(inner, false) = ty {
            ty = inner;
        }
        let Type::Function(params, result) = ty else {
            return false;
        };
        if remaining_args < params.len() {
            return false;
        }
        if params.purity.is_io() {
            return true;
        }
        remaining_args -= params.len();
        if remaining_args == 0 {
            return false;
        }
        ty = result;
    }
}

/// The callee of `expr` when `expr` is a call or a pipe that executes an `io` call stage.
fn io_callee(expr: &TypedExpr) -> Option<&TypedExpr> {
    let (callee, arguments) = match &expr.kind {
        TypedExprKind::Call(callee, args) => (callee, args.len()),
        TypedExprKind::Binary(BinaryOp::Pipe, _, rhs) => match &rhs.kind {
            TypedExprKind::Call(callee, partial) if under_applied(&callee.ty, partial.len()) => {
                (callee, partial.len() + 1)
            }
            _ => (rhs, 1),
        },
        _ => return None,
    };
    call_executes_io_stage(&callee.ty, arguments).then_some(&**callee)
}

/// Whether the entry calls an `io def` (GE34), in its own statements or in the lambdas, builder
/// blocks and tzroutines that it writes. The check runs before and after specialization:
/// specialization removes the dead branch of a reflexive comparison (`if x != x`) with the calls
/// in it, and only a specialized body names the instance method of a class method.
pub(super) fn entry_calls_io(module: &CheckedModule) -> bool {
    let Some(entry) = module.entry else {
        return false;
    };
    let mut seen = BTreeSet::from([entry]);
    let mut pending = vec![&module.functions[entry].body];
    while let Some(node) = pending.pop() {
        if io_callee(node).is_some() {
            return true;
        }
        if let TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::Closure(id, _) =
            node.kind
        {
            let function = &module.functions[id];
            // The type of a class method does not show that its instance is an `io fn`, so no
            // later call does either: the reference counts as the call.
            if function.origin.purity.is_io() && !call_executes_io_stage(&node.ty, usize::MAX) {
                return true;
            }
            // An effect-polymorphic generic function (`BufIo`) is `io` when it reaches such a call.
            if (matches!(node.kind, TypedExprKind::Closure(..))
                || function.origin.effect_polymorphic)
                && seen.insert(id)
            {
                pending.push(&function.body);
            }
        }
        pending.extend(node.children());
    }
    false
}

fn is_std_sync_ce_op_name(module: &str, name: &str) -> bool {
    let base = name.split(".$mono.").next().unwrap_or(name);
    (matches!(module, "Result" | "Maybe")
        && matches!(
            base,
            "Run" | "Delay" | "Bind" | "BindReturn" | "Bind2" | "Combine" | "For" | "While"
        ))
        || (module == "Gen" && matches!(base, "for_all" | "for_all_where"))
}

fn is_std_io_thunk_expr(module: &CheckedModule, expr: &TypedExpr) -> bool {
    let mut cur = expr;
    while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &cur.kind {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            let f = &module.functions[*id];
            f.origin.module == ModuleOrigin::Std
                && f.module == "IO"
                && matches!(
                    f.name.split(".$mono.").next(),
                    Some(
                        "thunk"
                            | "Delay"
                            | "Bind"
                            | "For"
                            | "While"
                            | "Using"
                            | "Combine"
                            | "BindReturn"
                    )
                )
        }
        _ => false,
    }
}

fn is_std_sync_ce_expr(module: &CheckedModule, expr: &TypedExpr) -> bool {
    let mut cur = expr;
    while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &cur.kind {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            let f = &module.functions[*id];
            f.origin.module == ModuleOrigin::Std && is_std_sync_ce_op_name(&f.module, &f.name)
        }
        _ => false,
    }
}

fn is_owned_function_callee(module: &CheckedModule, expr: &TypedExpr) -> bool {
    let mut cur = expr;
    while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &cur.kind {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
            inst.builtin == Builtin::OwnedFunction
        }
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            let f = &module.functions[*id];
            crate::check::effects::wrapper_builtin(f) == Some(Builtin::OwnedFunction)
        }
        _ => false,
    }
}

fn is_std_spawn_owned_fn_expr(module: &CheckedModule, expr: &TypedExpr) -> bool {
    let mut cur = expr;
    while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &cur.kind {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => matches!(
            inst.builtin,
            Builtin::RoutineGo
                | Builtin::WaitGroupGo
                | Builtin::TimeAfterFunc
                | Builtin::MainThreadPost
                | Builtin::MainThreadAfter
                | Builtin::RoutineWithLockedThread
        ),
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            let f = &module.functions[*id];
            let base = f.name.split(".$mono.").next();
            matches!(
                crate::check::effects::wrapper_builtin(f),
                Some(
                    Builtin::RoutineGo
                        | Builtin::WaitGroupGo
                        | Builtin::TimeAfterFunc
                        | Builtin::MainThreadPost
                        | Builtin::MainThreadAfter
                        | Builtin::RoutineWithLockedThread
                )
            ) || (f.origin.module == ModuleOrigin::Std
                && matches!(
                    (f.module.as_str(), base),
                    ("Job", Some("spawn"))
                        | ("ErrGroup", Some("go"))
                        | ("Context", Some("after_func"))
                ))
        }
        TypedExprKind::Call(inner, _) => is_std_spawn_owned_fn_expr(module, inner),
        _ => false,
    }
}

/// Checks during lambda type-checking (before `CheckedModule` exists) whether `body` directly
/// executes an `io` call (ignoring nested lambdas and deferred `IO { ... }` thunks, while
/// looking through synchronous `std::Result` / `std::Maybe` CE continuations).
pub(super) fn expr_directly_calls_io(body: &TypedExpr, names: &Names) -> bool {
    let io_thunk_id = names
        .functions
        .get("IO.thunk")
        .filter(|_| names.origin("IO") == ModuleOrigin::Std)
        .map(|info| info.id);
    let sync_ce_ids: BTreeSet<usize> = ["Result", "Maybe"]
        .into_iter()
        .filter(|m| names.origin(m) == ModuleOrigin::Std)
        .flat_map(|m| {
            [
                "Run",
                "Delay",
                "Bind",
                "BindReturn",
                "Bind2",
                "Combine",
                "For",
                "While",
            ]
            .into_iter()
            .filter_map(move |op| names.functions.get(&format!("{m}.{op}")).map(|i| i.id))
        })
        .collect();

    fn target_user_id(mut expr: &TypedExpr) -> Option<usize> {
        while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &expr.kind {
            expr = inner;
        }
        match &expr.kind {
            TypedExprKind::Function(FunctionRef::User(id))
            | TypedExprKind::GenericFunction(id, _) => Some(*id),
            _ => None,
        }
    }

    let mut stack = vec![body];
    while let Some(expr) = stack.pop() {
        match &expr.kind {
            TypedExprKind::Lambda(_) => continue,
            TypedExprKind::Call(callee, args) => {
                if let Some(uid) = target_user_id(callee) {
                    if Some(uid) == io_thunk_id {
                        continue;
                    }
                    if sync_ce_ids.contains(&uid) {
                        for arg in args {
                            if let TypedExprKind::Lambda(lam) = &arg.kind {
                                stack.push(&lam.body);
                            } else {
                                stack.push(arg);
                            }
                        }
                        continue;
                    }
                }
                if io_callee(expr).is_some() {
                    return true;
                }
                stack.push(callee);
                stack.extend(args.iter());
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                if io_callee(expr).is_some() {
                    return true;
                }
                if let TypedExprKind::Call(callee, partial) = &rhs.kind
                    && under_applied(&callee.ty, partial.len())
                {
                    stack.push(callee);
                    stack.extend(partial.iter());
                    stack.push(lhs);
                } else {
                    stack.push(lhs);
                    stack.push(rhs);
                }
            }
            _ => stack.extend(expr.children()),
        }
    }
    false
}

fn io_callee_display_name(
    module: &CheckedModule,
    callee: &TypedExpr,
    local_names: &BTreeMap<usize, &str>,
) -> String {
    let mut cur = callee;
    while let TypedExprKind::Cast(inner)
    | TypedExprKind::Borrow(inner, _)
    | TypedExprKind::Dereference(inner) = &cur.kind
    {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Function(FunctionRef::User(id))
        | TypedExprKind::GenericFunction(id, _)
        | TypedExprKind::Closure(id, _) => format_io_fn_name(&module.functions[*id]),
        TypedExprKind::Local(id) => local_names
            .get(id)
            .copied()
            .unwrap_or("<io function>")
            .to_owned(),
        TypedExprKind::Call(inner, _) => io_callee_display_name(module, inner, local_names),
        _ => "<io function>".into(),
    }
}

fn format_io_fn_name(function: &CheckedFunction) -> String {
    let base = function
        .name
        .split(".$mono.")
        .next()
        .unwrap_or(&function.name);
    if let Some(rest) = base.strip_prefix("$instance.")
        && let Some((_, method)) = rest.split_once('.')
    {
        return method.to_owned();
    }
    base.to_owned()
}

fn io_boundary_error(name: &str, span: Span) -> Diagnostic {
    Diagnostic::of(
        DiagnosticKind::IoCallRequiresIoDef,
        format!(
            "cannot call io function '{name}' from a non-io function; declare the caller as 'io def' or defer the call inside 'IO {{ ... }}'"
        ),
        span,
    )
}

fn function_is_direct_io_root(module: &CheckedModule, id: usize) -> bool {
    let f = &module.functions[id];
    if f.origin.purity.is_pure() {
        return false;
    }
    f.origin.purity.is_io()
        || module.entry == Some(id)
        || f.name == "$entry"
        || f.origin.test.is_some()
        || f.origin.bench.is_some()
        || f.is_once
        || f.origin.is_drop_method
        || (f.origin.module == ModuleOrigin::Std && f.module == "IO")
}

/// Phase A (pre-specialization): checks generic/constrained templates so unused templates that
/// unconditionally call `io def` or `io (...)` values from a non-`io` boundary fail with `E1029`.
pub(super) fn validate_io_templates(module: &CheckedModule) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (id, function) in module.functions.iter().enumerate() {
        if function.type_parameters.is_empty() && function.constraints.is_empty() {
            continue;
        }
        if function.origin.module == ModuleOrigin::Std && function.module == "IO" {
            continue;
        }
        let allowed = function_is_direct_io_root(module, id);
        let mut local_names: BTreeMap<usize, &str> = function
            .parameters
            .iter()
            .map(|p| (p.id, p.name.as_str()))
            .collect();
        check_template_io_expr(
            module,
            &function.body,
            allowed,
            &mut local_names,
            &mut diagnostics,
        );
    }
    diagnostics
}

fn check_template_io_expr<'a>(
    module: &'a CheckedModule,
    expr: &'a TypedExpr,
    io_allowed: bool,
    local_names: &mut BTreeMap<usize, &'a str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut stack: Vec<(&'a TypedExpr, bool)> = vec![(expr, io_allowed)];
    while let Some((node, allowed)) = stack.pop() {
        match &node.kind {
            TypedExprKind::Block { bindings, result } => {
                for (local, _) in bindings {
                    local_names.insert(local.id, local.name.as_str());
                }
                stack.push((result, allowed));
                for (_, init) in bindings.iter().rev() {
                    stack.push((init, allowed));
                }
            }
            TypedExprKind::Lambda(lam) => {
                for p in &lam.parameters {
                    local_names.insert(p.id, p.name.as_str());
                }
                let inner_allowed = matches!(node.ty, Type::Once(_))
                    || node.ty.function_purity() == Some(FnPurity::Io);
                stack.push((&lam.body, inner_allowed));
            }
            TypedExprKind::Parallel(Builtin::RoutineScope, args) => {
                for arg in args {
                    if let TypedExprKind::Lambda(lam) = &arg.kind {
                        for p in &lam.parameters {
                            local_names.insert(p.id, p.name.as_str());
                        }
                        stack.push((&lam.body, allowed));
                    } else {
                        stack.push((arg, allowed));
                    }
                }
            }
            TypedExprKind::Call(callee, args) => {
                if is_std_io_thunk_expr(module, callee) {
                    // Explicit `IO { ... }` or implicit `IO` builder sealing boundary:
                    // lambda continuations are deferred inside `IO<T>`, while eager non-lambda
                    // arguments are still checked under the enclosing `allowed` context.
                    for arg in args {
                        if let TypedExprKind::Lambda(lam) = &arg.kind {
                            for p in &lam.parameters {
                                local_names.insert(p.id, p.name.as_str());
                            }
                            stack.push((&lam.body, true));
                        } else {
                            stack.push((arg, allowed));
                        }
                    }
                    continue;
                }
                if is_std_sync_ce_expr(module, callee) {
                    for arg in args {
                        if let TypedExprKind::Lambda(lam) = &arg.kind {
                            for p in &lam.parameters {
                                local_names.insert(p.id, p.name.as_str());
                            }
                            stack.push((&lam.body, allowed));
                        } else {
                            stack.push((arg, allowed));
                        }
                    }
                    continue;
                }
                if is_std_spawn_owned_fn_expr(module, callee) {
                    for arg in args {
                        if let TypedExprKind::Call(inner_callee, inner_args) = &arg.kind
                            && is_owned_function_callee(module, inner_callee)
                        {
                            for inner_arg in inner_args {
                                if let TypedExprKind::Lambda(lam) = &inner_arg.kind {
                                    for p in &lam.parameters {
                                        local_names.insert(p.id, p.name.as_str());
                                    }
                                    stack.push((&lam.body, allowed));
                                } else {
                                    stack.push((inner_arg, allowed));
                                }
                            }
                        } else if let TypedExprKind::Lambda(lam) = &arg.kind {
                            for p in &lam.parameters {
                                local_names.insert(p.id, p.name.as_str());
                            }
                            stack.push((&lam.body, allowed));
                        } else {
                            stack.push((arg, allowed));
                        }
                    }
                    continue;
                }
                if !allowed && io_callee(node).is_some() {
                    let name = io_callee_display_name(module, callee, local_names);
                    diagnostics.push(io_boundary_error(&name, node.span));
                }
                stack.push((callee, allowed));
                for arg in args.iter().rev() {
                    stack.push((arg, allowed));
                }
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                if !allowed && let Some(callee) = io_callee(node) {
                    let name = io_callee_display_name(module, callee, local_names);
                    diagnostics.push(io_boundary_error(&name, node.span));
                }
                if let TypedExprKind::Call(callee, partial) = &rhs.kind
                    && under_applied(&callee.ty, partial.len())
                {
                    stack.push((callee, allowed));
                    for arg in partial.iter().rev() {
                        stack.push((arg, allowed));
                    }
                    stack.push((lhs, allowed));
                } else {
                    stack.push((rhs, allowed));
                    stack.push((lhs, allowed));
                }
            }
            _ => {
                for child in node.children().into_iter().rev() {
                    stack.push((child, allowed));
                }
            }
        }
    }
}

fn unwrap_closure_target(expr: &TypedExpr) -> Option<usize> {
    let mut cur = expr;
    while let TypedExprKind::Cast(inner) | TypedExprKind::Borrow(inner, false) = &cur.kind {
        cur = inner;
    }
    match &cur.kind {
        TypedExprKind::Closure(id, _) | TypedExprKind::Function(FunctionRef::User(id)) => Some(*id),
        _ => None,
    }
}

/// Phase B (post-specialization & post-closure-lowering): enforces `E1029` (`io_call_requires_io_def`)
/// across all concrete functions, lifted closures, `IO { ... }` sealing boundaries, `Routine.scope` /
/// `Job.spawn` closures, RAII `Drop` destructors, and effect-polymorphic class-constrained generics.
pub(super) fn validate_io(module: &CheckedModule) -> Vec<Diagnostic> {
    let n = module.functions.len();
    let mut io_thunk_closures: BTreeSet<usize> = BTreeSet::new();
    // Lifted closures that inherit `io_allowed` from their caller (sync `Result`/`Maybe` CE
    // continuations, `Routine.scope` closures, `Job.spawn` `Owned.function` closures, and
    // internal lambdas lifted from `std::IO` builder operations such as `IO.Using`).
    let mut inherited_closures: Vec<(usize, usize)> = Vec::new();
    for (caller_id, function) in module.functions.iter().enumerate() {
        let caller_is_std_io =
            function.origin.module == ModuleOrigin::Std && function.module == "IO";
        let mut stack = vec![&function.body];
        while let Some(node) = stack.pop() {
            if caller_is_std_io && let TypedExprKind::Closure(cid, _) = &node.kind {
                io_thunk_closures.insert(*cid);
            }
            match &node.kind {
                TypedExprKind::Parallel(Builtin::RoutineScope, args) => {
                    for arg in args {
                        if let Some(cid) = unwrap_closure_target(arg) {
                            inherited_closures.push((cid, caller_id));
                        }
                        stack.push(arg);
                    }
                }
                TypedExprKind::Call(callee, args) => {
                    if is_std_io_thunk_expr(module, callee) {
                        for arg in args {
                            if let Some(cid) = unwrap_closure_target(arg) {
                                io_thunk_closures.insert(cid);
                            }
                        }
                    } else if is_std_sync_ce_expr(module, callee) {
                        for arg in args {
                            if let Some(cid) = unwrap_closure_target(arg) {
                                inherited_closures.push((cid, caller_id));
                            }
                        }
                    } else if is_std_spawn_owned_fn_expr(module, callee) {
                        for arg in args {
                            if let TypedExprKind::Call(inner_callee, inner_args) = &arg.kind
                                && is_owned_function_callee(module, inner_callee)
                            {
                                for inner_arg in inner_args {
                                    if let Some(cid) = unwrap_closure_target(inner_arg) {
                                        inherited_closures.push((cid, caller_id));
                                    }
                                }
                            } else if let Some(cid) = unwrap_closure_target(arg) {
                                inherited_closures.push((cid, caller_id));
                            }
                        }
                    }
                    stack.push(callee);
                    stack.extend(args.iter());
                }
                _ => stack.extend(node.children()),
            }
        }
    }

    // Compute `io_permitted[id]` via fixed point over inherited closures and closures nested
    // inside `std::IO` builder thunks (such as `IO.Using`'s inner continuation lambda).
    let mut io_thunk_work: Vec<usize> = io_thunk_closures.iter().copied().collect();
    while let Some(tid) = io_thunk_work.pop() {
        let f = &module.functions[tid];
        if f.origin.module == ModuleOrigin::Std {
            let mut stack = vec![&f.body];
            while let Some(node) = stack.pop() {
                if let TypedExprKind::Closure(cid, _) = &node.kind
                    && io_thunk_closures.insert(*cid)
                {
                    io_thunk_work.push(*cid);
                }
                stack.extend(node.children());
            }
        }
    }
    let mut io_permitted = vec![false; n];
    for (id, slot) in io_permitted.iter_mut().enumerate() {
        *slot = function_is_direct_io_root(module, id) || io_thunk_closures.contains(&id);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &(cid, caller_id) in &inherited_closures {
            if io_permitted[caller_id]
                && !io_permitted[cid]
                && !module.functions[cid].origin.purity.is_pure()
            {
                io_permitted[cid] = true;
                changed = true;
            }
        }
    }

    // Compute `requires_io[id]` (with witness callee name) via fixed point across
    // effect-polymorphic generic specializations (`ByteRead`/`ByteWrite` + `BufIo`).
    let mut requires_io: Vec<Option<String>> = vec![None; n];
    for (id, function) in module.functions.iter().enumerate() {
        if function.origin.purity.is_io() {
            requires_io[id] = Some(format_io_fn_name(function));
        }
    }
    let mut sync_ce_children: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(cid, caller_id) in &inherited_closures {
        sync_ce_children.entry(caller_id).or_default().push(cid);
    }
    // Helper: resolve saturated direct call target `(target_id, total_supplied)` through local aliases.
    fn resolve_direct_call<'a>(
        callee: &'a TypedExpr,
        arg_count: usize,
        aliases: &BTreeMap<usize, &'a TypedExpr>,
        module: &CheckedModule,
    ) -> Option<(usize, usize)> {
        let mut cur = callee;
        let mut extra = arg_count;
        let mut depth = 0;
        loop {
            depth += 1;
            if depth > 32 {
                return None;
            }
            match &cur.kind {
                TypedExprKind::Cast(inner)
                | TypedExprKind::Borrow(inner, _)
                | TypedExprKind::Dereference(inner) => cur = inner,
                TypedExprKind::Local(id) => {
                    cur = aliases.get(id)?;
                }
                TypedExprKind::Function(FunctionRef::User(id)) => {
                    return (extra >= module.functions[*id].signature.parameters.len())
                        .then_some((*id, extra));
                }
                TypedExprKind::Closure(id, caps) => {
                    let total = extra + caps.len();
                    return (total >= module.functions[*id].signature.parameters.len())
                        .then_some((*id, total));
                }
                TypedExprKind::Call(inner, partial) if under_applied(&inner.ty, partial.len()) => {
                    extra += partial.len();
                    cur = inner;
                }
                _ => return None,
            }
        }
    }

    // Collect direct calls from each effect-polymorphic function (and its sync CE closures).
    let mut poly_edges: Vec<(usize, usize)> = Vec::new();
    let mut is_poly_scope = vec![false; n];
    for (id, f) in module.functions.iter().enumerate() {
        if f.origin.effect_polymorphic {
            is_poly_scope[id] = true;
        }
    }
    changed = true;
    while changed {
        changed = false;
        for &(cid, caller_id) in &inherited_closures {
            if is_poly_scope[caller_id] && !is_poly_scope[cid] {
                is_poly_scope[cid] = true;
                changed = true;
            }
        }
    }
    for (id, function) in module.functions.iter().enumerate() {
        if !is_poly_scope[id] {
            continue;
        }
        let mut aliases: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
        let mut stack = vec![&function.body];
        while let Some(node) = stack.pop() {
            match &node.kind {
                TypedExprKind::Block { bindings, result } => {
                    for (local, init) in bindings {
                        if !local.mutable {
                            aliases.insert(local.id, init);
                        }
                    }
                    stack.push(result);
                    for (_, init) in bindings.iter().rev() {
                        stack.push(init);
                    }
                }
                TypedExprKind::Call(callee, args) => {
                    if is_std_io_thunk_expr(module, callee) {
                        continue;
                    }
                    if let Some((target_id, _)) =
                        resolve_direct_call(callee, args.len(), &aliases, module)
                    {
                        poly_edges.push((id, target_id));
                    }
                    stack.push(callee);
                    for arg in args.iter().rev() {
                        stack.push(arg);
                    }
                }
                TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                    if let TypedExprKind::Call(callee, partial) = &rhs.kind
                        && under_applied(&callee.ty, partial.len())
                    {
                        if let Some((target_id, _)) =
                            resolve_direct_call(callee, partial.len() + 1, &aliases, module)
                        {
                            poly_edges.push((id, target_id));
                        }
                        stack.push(callee);
                        for arg in partial.iter().rev() {
                            stack.push(arg);
                        }
                        stack.push(lhs);
                    } else {
                        if let Some((target_id, _)) = resolve_direct_call(rhs, 1, &aliases, module)
                        {
                            poly_edges.push((id, target_id));
                        }
                        stack.push(rhs);
                        stack.push(lhs);
                    }
                }
                _ => {
                    for child in node.children().into_iter().rev() {
                        stack.push(child);
                    }
                }
            }
        }
        if let Some(children) = sync_ce_children.get(&id) {
            for &cid in children {
                poly_edges.push((id, cid));
            }
        }
    }

    changed = true;
    while changed {
        changed = false;
        for &(from, to) in &poly_edges {
            if requires_io[from].is_none()
                && let Some(witness) = requires_io[to].clone()
            {
                requires_io[from] = Some(witness);
                changed = true;
            }
        }
    }

    // Finally, verify every non-`io_permitted`, non-`effect_polymorphic` function body.
    let mut diagnostics = Vec::new();
    for (id, function) in module.functions.iter().enumerate() {
        if io_permitted[id] || is_poly_scope[id] {
            continue;
        }
        let mut local_names: BTreeMap<usize, &str> = function
            .parameters
            .iter()
            .map(|p| (p.id, p.name.as_str()))
            .collect();
        let mut aliases: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
        let mut stack = vec![&function.body];
        while let Some(node) = stack.pop() {
            match &node.kind {
                TypedExprKind::Block { bindings, result } => {
                    for (local, init) in bindings {
                        local_names.insert(local.id, local.name.as_str());
                        if !local.mutable {
                            aliases.insert(local.id, init);
                        }
                    }
                    stack.push(result);
                    for (_, init) in bindings.iter().rev() {
                        stack.push(init);
                    }
                }
                TypedExprKind::Call(callee, args) => {
                    if is_std_io_thunk_expr(module, callee) {
                        continue;
                    }
                    let direct_io = resolve_direct_call(callee, args.len(), &aliases, module)
                        .and_then(|(tid, _)| requires_io[tid].as_deref());
                    if let Some(witness) = direct_io {
                        diagnostics.push(io_boundary_error(witness, node.span));
                    } else if io_callee(node).is_some() {
                        let name = io_callee_display_name(module, callee, &local_names);
                        diagnostics.push(io_boundary_error(&name, node.span));
                    }
                    stack.push(callee);
                    for arg in args.iter().rev() {
                        stack.push(arg);
                    }
                }
                TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                    if let TypedExprKind::Call(callee, partial) = &rhs.kind
                        && under_applied(&callee.ty, partial.len())
                    {
                        let direct_io =
                            resolve_direct_call(callee, partial.len() + 1, &aliases, module)
                                .and_then(|(tid, _)| requires_io[tid].as_deref());
                        if let Some(witness) = direct_io {
                            diagnostics.push(io_boundary_error(witness, node.span));
                        } else if io_callee(node).is_some() {
                            let name = io_callee_display_name(module, callee, &local_names);
                            diagnostics.push(io_boundary_error(&name, node.span));
                        }
                        stack.push(callee);
                        for arg in partial.iter().rev() {
                            stack.push(arg);
                        }
                        stack.push(lhs);
                    } else {
                        let direct_io = resolve_direct_call(rhs, 1, &aliases, module)
                            .and_then(|(tid, _)| requires_io[tid].as_deref());
                        if let Some(witness) = direct_io {
                            diagnostics.push(io_boundary_error(witness, node.span));
                        } else if io_callee(node).is_some() {
                            let name = io_callee_display_name(module, rhs, &local_names);
                            diagnostics.push(io_boundary_error(&name, node.span));
                        }
                        stack.push(rhs);
                        stack.push(lhs);
                    }
                }
                _ => {
                    for child in node.children().into_iter().rev() {
                        stack.push(child);
                    }
                }
            }
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_classification_covers_every_production_variant() {
        assert_eq!(
            Builtin::ALL
                .iter()
                .filter(|&&builtin| builtin_impure(builtin))
                .count(),
            233
        );
        assert!(builtin_impure(Builtin::RcNewCyclic));
        assert!(builtin_impure(Builtin::ArcNewCyclic));
        assert!(builtin_impure(Builtin::ObjcWithAutoreleasePool));
        assert!(builtin_impure(Builtin::ObjcLoadWeak));
        assert!(builtin_impure(Builtin::ComObject));
        assert!(!builtin_impure(Builtin::ComAnchorError));
        assert!(!builtin_impure(Builtin::ArrayUpdate));
        assert!(!builtin_impure(Builtin::ArrayReplaceIn));
        assert!(!builtin_impure(Builtin::ArrayTryReplaceIn));
        assert!(!builtin_impure(Builtin::BytesCastSlice));
        assert!(!builtin_impure(Builtin::BytesCastSliceMut));
        assert!(!builtin_impure(Builtin::BytesAsBytes));
        assert!(!builtin_impure(Builtin::BytesAsBytesMut));
        assert!(!builtin_impure(Builtin::ZUtf8StringLiteral));
        assert!(builtin_impure(Builtin::OsVersion));
        assert!(builtin_impure(Builtin::OsReadInto));
        assert!(builtin_impure(Builtin::OsWriteSlice));
        assert!(builtin_impure(Builtin::NetReadInto));
        assert!(builtin_impure(Builtin::NetOption));
        assert!(builtin_impure(Builtin::NetOpenCtx));
        assert!(builtin_impure(Builtin::NetAcceptCtx));
        assert!(builtin_impure(Builtin::NetReadCtx));
        assert!(builtin_impure(Builtin::NetReadIntoCtx));
        assert!(builtin_impure(Builtin::NetWriteCtx));
        assert!(builtin_impure(Builtin::NetWriteVectored));
        assert!(builtin_impure(Builtin::NetWriteVectoredCtx));
        assert!(builtin_impure(Builtin::NetOpenUnix));
        assert!(builtin_impure(Builtin::NetOpenUnixCtx));
        assert!(builtin_impure(Builtin::NetAcceptUnix));
        assert!(builtin_impure(Builtin::NetAcceptUnixCtx));
        assert!(builtin_impure(Builtin::NetSendFile));
        assert!(!builtin_impure(Builtin::BoolLikely));
        assert!(!builtin_impure(Builtin::BoolUnlikely));
        assert!(builtin_impure(Builtin::BumpArenaAllocBytes));
        assert!(builtin_impure(Builtin::BumpArenaAllocRecords));
        assert!(builtin_impure(Builtin::BumpArenaCopySlice));
        assert!(builtin_impure(Builtin::BumpArenaInitSlice));
        assert!(builtin_impure(Builtin::BumpArenaFillSlice));
        assert!(builtin_impure(Builtin::BumpArenaAlloc));
        assert!(builtin_impure(Builtin::BumpArenaAllocatedBytes));
        assert!(builtin_impure(Builtin::BumpArenaCapacity));
    }

    #[test]
    fn bounded_analysis_rejects_instead_of_assuming_purity() {
        let mut module = crate::analyze("def f :: i64 -> i64 = \\n -> n + 1\n").unwrap();
        module
            .functions
            .iter_mut()
            .find(|function| function.name == "f")
            .unwrap()
            .origin
            .purity = FnPurity::Pure;
        for limits in [
            Limits {
                functions: 0,
                nodes: 100,
            },
            Limits {
                functions: 100,
                nodes: 0,
            },
        ] {
            assert_eq!(validate_with(&module, limits)[0].code, "E1017");
        }
    }

    #[test]
    fn shared_queries_reject_opaque_callback_and_owned_function_inputs() {
        let module = crate::analyze(
            "def apply :: (i64 -> i64) -> i64 -> i64 = \\f n -> f n\n\
             def run :: own Owned.Function<unit, i64> -> i64 = \\job -> Owned.call (ref job) ()\n",
        )
        .unwrap();
        for name in ["apply", "run"] {
            let root = module
                .functions
                .iter()
                .position(|function| function.name == name)
                .unwrap();
            assert!(matches!(
                reachable_effect(&module, root),
                Ok(Some(Effect::Unresolved))
            ));
            assert!(impurity_of_roots(&module, &[root]).contains_key(&root));
        }
    }

    fn root(module: &CheckedModule, name: &str) -> usize {
        module
            .functions
            .iter()
            .position(|function| function.name == name)
            .unwrap()
    }

    #[test]
    fn reachable_effect_finds_the_print_builtin() {
        let module = crate::analyze(
            "def shout :: i64 -> i64\nfn shout value = { Debug.print (ref value); value }\n",
        )
        .unwrap();
        assert!(matches!(
            reachable_effect(&module, root(&module, "shout")),
            Ok(Some(Effect::Builtin(
                Builtin::DebugPrintString,
                Category::Debug
            )))
        ));
    }

    #[test]
    fn reachable_effect_accepts_a_pure_function() {
        let module = crate::analyze(
            "def square :: i64 -> i64\nfn square value = value * value\n\
             def total :: ref [i64] -> i64\nfn total values = Array.sum (ref (Array.map square values))\n",
        )
        .unwrap();
        for name in ["square", "total"] {
            assert!(matches!(
                reachable_effect(&module, root(&module, name)),
                Ok(None)
            ));
        }
    }

    #[test]
    fn reachable_effect_reports_the_limit() {
        let module =
            crate::analyze("def square :: i64 -> i64\nfn square value = value * value\n").unwrap();
        let id = root(&module, "square");
        for limits in [
            Limits {
                functions: 0,
                nodes: 100,
            },
            Limits {
                functions: 100,
                nodes: 0,
            },
        ] {
            assert!(Scanner::new(&module, limits).witness(id).is_err());
        }
    }

    #[test]
    fn a_chunk_body_may_write_its_chunk() {
        let module = crate::analyze(
            "def scale :: i64 -> ref mut [i64..] -> unit\n\
             fn scale start chunk =\n    for index in 0i64 ..< chunk.length do\n        Array.write index (start + index) chunk\n\
             def noisy :: i64 -> ref mut [i64..] -> unit\n\
             fn noisy start chunk = Debug.print (ref start)\n",
        )
        .unwrap();
        let scale = root(&module, "scale");
        assert!(matches!(
            reachable_effect(&module, scale),
            Ok(Some(Effect::Unresolved))
        ));
        assert!(matches!(
            reachable_effect_of_chunk_body(&module, scale),
            Ok(None)
        ));
        assert!(matches!(
            reachable_effect_of_chunk_body(&module, root(&module, "noisy")),
            Ok(Some(Effect::Builtin(Builtin::DebugPrintString, _)))
        ));
    }
}
