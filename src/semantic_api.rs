use super::*;

type Key = (Option<usize>, usize, usize);

pub(crate) fn key(span: Span) -> Key {
    (span.source, span.start, span.end)
}

#[derive(Clone, Debug)]
pub(crate) struct ApiSignature {
    pub parameters: Vec<TypeExpr>,
    pub result: TypeExpr,
}

/// Resolved API facts captured before generic specialization, only when explicitly requested.
#[derive(Clone, Debug, Default)]
pub struct ResolvedApi {
    pub(crate) signatures: BTreeMap<Key, ApiSignature>,
    pub(crate) requirements: BTreeMap<Key, Vec<ConstraintExpr>>,
    pub(crate) display_requirements: BTreeMap<Key, Vec<ConstraintExpr>>,
    pub(crate) annotations: BTreeMap<Key, TypeExpr>,
    pub(crate) public_names: BTreeMap<String, String>,
    pub(crate) classes: BTreeMap<Key, String>,
    pub(crate) contracts: BTreeMap<Key, String>,
    pub(crate) purity_obligations: BTreeMap<Key, (bool, Vec<bool>)>,
    pub(crate) interface_bases: BTreeMap<String, Option<String>>,
    pub(crate) ownership_summaries: BTreeMap<Key, crate::ownership::EffectiveOwnershipSummary>,
    pub(crate) type_parameter_names: BTreeMap<Key, Vec<String>>,
    pub(crate) generic_functions: BTreeSet<Key>,
    pub(crate) extern_consumes: BTreeMap<Key, Vec<u32>>,
}

fn expression(ty: &Type, types: &TypeContext<'_>) -> TypeExpr {
    polymorph::type_expression(ty, types, Span::default())
}

fn signature(signature: &Signature, types: &TypeContext<'_>) -> ApiSignature {
    ApiSignature {
        parameters: signature
            .parameters
            .iter()
            .map(|ty| expression(ty, types))
            .collect(),
        result: expression(&signature.result, types),
    }
}

fn purity_obligations(module: &CheckedModule) -> Result<Vec<BTreeSet<String>>, Diagnostic> {
    let functions = &module.functions;
    let mut count = 0;
    let parameters: Vec<BTreeMap<_, _>> = functions
        .iter()
        .map(|function| {
            function
                .type_parameters
                .iter()
                .map(|name| {
                    let id = count;
                    count += 1;
                    (name.as_str(), id)
                })
                .collect()
        })
        .collect();
    let mut dependents = vec![Vec::new(); count];
    let mut required = vec![false; count];
    let mut pending = Vec::new();
    for (caller, function) in functions.iter().enumerate() {
        let mut seeds = BTreeSet::new();
        if function.origin.purity.is_pure() {
            seeds.extend(function.type_parameters.iter().cloned());
        }
        let mut callback_values = Vec::new();
        let mut aliases = BTreeMap::new();
        let mut expressions = vec![&function.body];
        while let Some(expression) = expressions.pop() {
            if let TypedExprKind::Block { bindings, .. } = &expression.kind {
                aliases.extend(
                    bindings
                        .iter()
                        .filter(|(local, _)| !local.mutable)
                        .map(|(local, value)| (local.id, value)),
                );
            }
            if expression.ty.function_purity() == Some(crate::syntax::FnPurity::Pure) {
                seeds.extend(polymorph::variables(&expression.ty));
                match &expression.kind {
                    TypedExprKind::Lambda(lam) => {
                        seeds.extend(
                            lam.captures
                                .iter()
                                .flat_map(|capture| polymorph::variables(&capture.ty)),
                        );
                        callback_values.push(expression);
                    }
                    TypedExprKind::GenericFunction(_, arguments) => {
                        seeds.extend(arguments.iter().flat_map(polymorph::variables))
                    }
                    TypedExprKind::Method(m) => {
                        seeds.extend(polymorph::variables(&m.2));
                    }
                    TypedExprKind::TypeFunction(tf) => {
                        seeds.extend(polymorph::variables(&tf.receiver));
                    }
                    _ => {}
                }
            }
            if let TypedExprKind::GenericFunction(callee, arguments) = &expression.kind {
                for (parameter, argument) in
                    functions[*callee].type_parameters.iter().zip(arguments)
                {
                    let callee = parameters[*callee][parameter.as_str()];
                    for variable in polymorph::variables(argument) {
                        if let Some(&caller) = parameters[caller].get(variable.as_str()) {
                            dependents[callee].push(caller);
                        }
                    }
                }
            }
            expressions.extend(expression.children());
        }
        if !function.origin.purity.is_pure() {
            seeds.extend(pure_rules::callback_variables(
                module,
                callback_values,
                aliases,
            )?);
        }
        for variable in seeds {
            if let Some(&id) = parameters[caller].get(variable.as_str()) {
                required[id] = true;
                pending.push(id);
            }
        }
    }
    // Each parameter enters the worklist once, including through mutually recursive helpers.
    while let Some(callee) = pending.pop() {
        for &caller in &dependents[callee] {
            if !required[caller] {
                required[caller] = true;
                pending.push(caller);
            }
        }
    }
    Ok(functions
        .iter()
        .enumerate()
        .map(|(id, function)| {
            function
                .type_parameters
                .iter()
                .filter(|name| required[parameters[id][name.as_str()]])
                .cloned()
                .collect()
        })
        .collect())
}

fn obligation_mask<'a>(
    types: impl IntoIterator<Item = &'a Type>,
    required: &BTreeSet<String>,
) -> Vec<bool> {
    // Signature occurrence order keeps the proof independent of type-parameter spelling.
    let mut mask = Vec::new();
    for ty in types {
        polymorph::map_type(ty, &mut |ty| {
            if let Type::Variable(name) = ty {
                mask.push(required.contains(name));
            }
            ty.clone()
        });
    }
    mask
}

impl ResolvedApi {
    fn constraints(
        &mut self,
        expressions: &[ConstraintExpr],
        module: &str,
        names: &Names,
        classes: &Classes,
        types: &TypeContext<'_>,
    ) -> Result<(), Diagnostic> {
        let kinds = classes.constraint_kinds(expressions, module, names)?;
        for constraint in expressions {
            if !constraint.extra_args.is_empty() {
                let it_ty = resolve_type_with_kinds(&constraint.ty, module, names, &kinds)?;
                self.annotations
                    .insert(key(constraint.ty.span), expression(&it_ty, types));
                for extra in &constraint.extra_args {
                    let extra_ty = resolve_type_with_kinds(extra, module, names, &kinds)?;
                    self.annotations
                        .insert(key(extra.span), expression(&extra_ty, types));
                }
            } else {
                let ty = classes.constraint_type(constraint, module, names, &kinds)?;
                self.annotations
                    .insert(key(constraint.ty.span), expression(&ty, types));
            }
            match &constraint.name {
                ConstraintName::Class(name) => {
                    self.classes.insert(
                        key(name.span),
                        key_path(classes.class_name(name, module, names)?),
                    );
                }
                ConstraintName::Function(_, Some(annotation)) => {
                    let ty = resolve_type_with_kinds(annotation, module, names, &kinds)?;
                    self.annotations
                        .insert(key(annotation.span), expression(&ty, types));
                }
                ConstraintName::Function(_, None) => {}
            }
        }
        Ok(())
    }
}

pub(in crate::check) fn collect(
    modules: &[ModuleInput<'_>],
    checked: &CheckedModule,
    names: &Names,
    classes: &Classes,
) -> Result<ResolvedApi, Diagnostic> {
    let functions = &checked.functions;
    let types = &checked.types();
    let mut result = ResolvedApi::default();
    // E30: what a name of a dependency package's module adds in what decides a change: the
    // package and the compatibility range of its version (`Version::series`), by the module's
    // owner. Two versions of a package write a type with one name, and a graph gives the
    // packages instance segments only while it holds both, so the name alone tells neither; a
    // newer version of the same range is no change. The report quotes the declarations as
    // written, which do not go through these names.
    let owners: BTreeMap<&str, String> = modules
        .iter()
        .filter_map(|module| {
            let package = &module.package?.name;
            let owner = match module.scope.and_then(|scope| scope.series) {
                Some((major, minor)) => format!(" (package {package} {major}.{minor})"),
                None => format!(" (package {package})"),
            };
            Some((module.name, owner))
        })
        .collect();
    let owner = |module: &str| owners.get(module).map_or("", String::as_str);
    for name in names
        .records
        .keys()
        .chain(names.unions.keys())
        .chain(names.handles.keys())
        .chain(&names.classes)
    {
        let shown = name.rsplit_once('.').map_or_else(
            || name.clone(),
            |(module, declared)| {
                type_name(&names.module_display(module), module, declared) + owner(module)
            },
        );
        result.public_names.insert(key_path(name), shown);
    }
    let obligations = purity_obligations(checked)?;
    let indexed_functions = functions;
    let mut instance_functions: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for (span, head, name, id, arguments) in classes.instance_functions() {
        instance_functions
            .entry(key(span))
            .or_default()
            .insert(name, (id, arguments, head));
    }
    let functions: BTreeMap<_, _> = functions
        .iter()
        .enumerate()
        .map(|(id, function)| (function.qualified_name(), (id, function)))
        .collect();
    let records: BTreeMap<_, _> = types
        .records
        .iter()
        .map(|record| (record.name.as_str(), record))
        .collect();
    let unions: BTreeMap<_, _> = types
        .unions
        .iter()
        .map(|union| (union.name.as_str(), union))
        .collect();
    let standard_root = modules
        .iter()
        .all(|module| module.origin == ModuleOrigin::Std);
    for module in modules
        .iter()
        .filter(|module| standard_root || module.origin == ModuleOrigin::User)
    {
        let program = module.program;
        let name = module.name;
        for declaration in &program.functions {
            let Some((id, function)) = functions.get(&format!("{name}.{}", declaration.name.text))
            else {
                return Err(Diagnostic::of(
                    DiagnosticKind::InternalEffectiveApiUnavailable,
                    "effective API signature is unavailable",
                    declaration.name.span,
                ));
            };
            result.signatures.insert(
                key(declaration.name.span),
                signature(&function.signature, types),
            );
            let specialization_obligation = function.origin.purity.is_pure()
                && (!function.type_parameters.is_empty() || !function.constraints.is_empty());
            // Generic purity adds a specialization proof, even when the resolved ABI is unchanged.
            result.contracts.insert(
                key(declaration.name.span),
                format!(
                    "{:?}:{:?}:{:?}",
                    function.region_sources, function.region_slots, function.callback_contracts,
                ),
            );
            result.purity_obligations.insert(
                key(declaration.name.span),
                (
                    specialization_obligation,
                    obligation_mask(
                        function
                            .signature
                            .parameters
                            .iter()
                            .chain([&function.signature.result]),
                        &obligations[*id],
                    ),
                ),
            );
            result.constraints(&declaration.constraints, name, names, classes, types)?;
            let decl_key = key(declaration.name.span);
            let copy_class = classes.names.get("Copy").copied();
            let mut required_copy_params = BTreeSet::new();
            let mut required_copy_vars: BTreeSet<String> = BTreeSet::new();
            let mut inferred_copy_params = BTreeSet::new();
            let mut inferred_copy_vars: BTreeSet<String> = BTreeSet::new();
            if !function.type_parameters.is_empty() {
                // E39: order type parameters by left-to-right appearance in the signature so
                // alpha-renaming `'a` -> `'z` keeps identical parameter ordinals in `api-diff`.
                fn collect_type_vars_in_order(
                    ty: &Type,
                    allowed: &BTreeSet<&str>,
                    seen: &mut BTreeSet<String>,
                    ordered: &mut Vec<String>,
                ) {
                    match ty {
                        Type::Variable(name) => {
                            if allowed.contains(name.as_str()) && seen.insert(name.clone()) {
                                ordered.push(name.clone());
                            }
                        }
                        Type::Array(inner)
                        | Type::ArrayView(inner)
                        | Type::List(inner)
                        | Type::Vec(inner)
                        | Type::Once(inner)
                        | Type::Shared(inner, _)
                        | Type::Reference(inner, _)
                        | Type::FnPtr(inner)
                        | Type::FixedPoint(_, inner) => {
                            collect_type_vars_in_order(inner, allowed, seen, ordered);
                        }
                        Type::FixedArray(inner, len) => {
                            collect_type_vars_in_order(inner, allowed, seen, ordered);
                            collect_type_vars_in_order(len, allowed, seen, ordered);
                        }
                        Type::Application(head, args) => {
                            collect_type_vars_in_order(head, allowed, seen, ordered);
                            for arg in args.iter() {
                                collect_type_vars_in_order(arg, allowed, seen, ordered);
                            }
                        }
                        Type::Tuple(elements) => {
                            for elem in elements {
                                collect_type_vars_in_order(elem, allowed, seen, ordered);
                            }
                        }
                        Type::Record(_, args) | Type::Union(_, args) => {
                            for arg in args.iter() {
                                collect_type_vars_in_order(arg, allowed, seen, ordered);
                            }
                        }
                        Type::Function(params, result) => {
                            for param in &params.types {
                                collect_type_vars_in_order(param, allowed, seen, ordered);
                            }
                            collect_type_vars_in_order(result, allowed, seen, ordered);
                        }
                        _ => {}
                    }
                }
                let allowed: BTreeSet<&str> = function
                    .type_parameters
                    .iter()
                    .map(String::as_str)
                    .collect();
                let mut seen = BTreeSet::new();
                let mut ordered_type_params = Vec::with_capacity(function.type_parameters.len());
                for ty in function
                    .signature
                    .parameters
                    .iter()
                    .chain([&function.signature.result])
                {
                    collect_type_vars_in_order(ty, &allowed, &mut seen, &mut ordered_type_params);
                }
                for var_name in &function.type_parameters {
                    if seen.insert(var_name.clone()) {
                        ordered_type_params.push(var_name.clone());
                    }
                }
                result.generic_functions.insert(decl_key);
                result
                    .type_parameter_names
                    .insert(decl_key, ordered_type_params.clone());
                if let Some(copy_class) = copy_class {
                    let mut declared_normalized = Vec::new();
                    for constraint in &function.declared_captures {
                        if let Ok(normalized) = classes.normalize(constraint, types) {
                            declared_normalized.extend(normalized);
                        }
                    }
                    for (ord, var_name) in ordered_type_params.iter().enumerate() {
                        let copy_constraint = Constraint {
                            class: copy_class,
                            ty: Type::Variable(var_name.clone()),
                            span: Span::default(),
                        };
                        let required = function
                            .constraints
                            .iter()
                            .any(|c| c.class == copy_class && c.ty == copy_constraint.ty);
                        if required {
                            required_copy_params.insert(ord);
                            required_copy_vars.insert(var_name.clone());
                            if !classes
                                .entails(&declared_normalized, &copy_constraint, types)
                                .unwrap_or(false)
                            {
                                inferred_copy_params.insert(ord);
                                inferred_copy_vars.insert(var_name.clone());
                            }
                        }
                    }
                }
            }
            if !required_copy_params.is_empty()
                || !inferred_copy_params.is_empty()
                || !function.type_parameters.is_empty()
            {
                result.ownership_summaries.insert(
                    decl_key,
                    crate::ownership::EffectiveOwnershipSummary {
                        required_copy_params,
                        inferred_copy_params,
                        ..crate::ownership::EffectiveOwnershipSummary::default()
                    },
                );
            }
            // Compare headers without bare type-parameter `Copy` constraints so promoting an
            // already-inferred `Copy<'a>` to explicit `where Copy<'a>` is a no-op; `required_copy_params`
            // compares the combined explicit + inferred `Copy` obligations directionally, while
            // `display_requirements` keeps explicit `Copy<'a>` for human-readable diffs.
            let compare_constraints: Vec<Constraint> = if required_copy_vars.is_empty() {
                function.constraints.clone()
            } else {
                function
                    .constraints
                    .iter()
                    .filter(|c| {
                        !(Some(c.class) == copy_class
                            && matches!(&c.ty, Type::Variable(v) if required_copy_vars.contains(v.as_str())))
                    })
                    .cloned()
                    .collect()
            };
            let display_filtered: Vec<Constraint> = if inferred_copy_vars.is_empty() {
                function.constraints.clone()
            } else {
                function
                    .constraints
                    .iter()
                    .filter(|c| {
                        !(Some(c.class) == copy_class
                            && matches!(&c.ty, Type::Variable(v) if inferred_copy_vars.contains(v.as_str())))
                    })
                    .cloned()
                    .collect()
            };
            let mut constraints = classes.constraint_expressions(&compare_constraints, types)?;
            let mut display_constraints =
                classes.constraint_expressions(&display_filtered, types)?;
            // Typed uses refine bare declarations; concrete receivers have already been solved.
            let typed_members: BTreeSet<_> = function
                .members
                .iter()
                .filter(|member| member.signature.is_some())
                .map(|member| (&member.receiver, member.name.as_str()))
                .collect();
            for member in &function.members {
                if !polymorph::is_unknown(&member.receiver)
                    || (member.signature.is_none()
                        && typed_members.contains(&(&member.receiver, member.name.as_str())))
                {
                    continue;
                }
                let member_constraint = ConstraintExpr {
                    name: ConstraintName::Function(
                        Ident {
                            text: member.name.clone(),
                            span: Span::default(),
                            provenance: Provenance::Generated,
                        },
                        member
                            .signature
                            .as_ref()
                            .map(|ty| Box::new(expression(ty, types))),
                    ),
                    ty: expression(&member.receiver, types),
                    extra_args: Vec::new(),
                };
                constraints.push(member_constraint.clone());
                display_constraints.push(member_constraint);
            }
            result
                .requirements
                .insert(key(declaration.name.span), constraints);
            result
                .display_requirements
                .insert(key(declaration.name.span), display_constraints);
        }
        for declaration in &program.externs {
            let parameters = declaration
                .parameters
                .iter()
                .map(|ty| {
                    let ty = match &ty.kind {
                        TypeExprKind::Own(inner) => inner.as_ref(),
                        _ => ty,
                    };
                    resolve_type(ty, name, names)
                })
                .collect::<Result<_, _>>()?;
            let resolved = Signature {
                parameters,
                result: resolve_type(&declaration.result, name, names)?,
            };
            if let Some(attribute) = program.consumes.iter().find(|attr| {
                attr.target.text == declaration.name.text
                    && attr.target.span.start == declaration.name.span.start
            }) {
                let mut positions: Vec<u32> = if attribute.positions.is_empty() {
                    resolved
                        .parameters
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, ty)| {
                            let inner = crate::abi::std_maybe_payload(ty, types).unwrap_or(ty);
                            match inner {
                                Type::Handle(
                                    handle_name,
                                    HandleKind::Owned | HandleKind::Local | HandleKind::Main,
                                ) if types.must_consume_handles.contains(handle_name.as_ref()) => {
                                    Some((idx + 1) as u32)
                                }
                                _ => None,
                            }
                        })
                        .collect()
                } else {
                    attribute.positions.iter().map(|(p, _)| *p).collect()
                };
                positions.sort_unstable();
                result
                    .extern_consumes
                    .insert(key(declaration.name.span), positions);
            }
            result
                .signatures
                .insert(key(declaration.name.span), signature(&resolved, types));
        }
        for declaration in &program.extern_interfaces {
            let base_ty = resolve_type(&declaration.base, name, names)?;
            result
                .annotations
                .insert(key(declaration.base.span), expression(&base_ty, types));
            // E30: as `public_names`, the package of a dependency's module.
            let shown_module = names.module_display(name);
            let resolved_parent = match &base_ty {
                Type::Handle(base_qname, HandleKind::Interface)
                    if &**base_qname != "Com.IUnknown" =>
                {
                    base_qname.rsplit_once('.').map(|(bmod, biface)| {
                        format!("{}.{biface}{}", names.module_display(bmod), owner(bmod))
                    })
                }
                _ => None,
            };
            result.interface_bases.insert(
                format!("{shown_module}.{}{}", declaration.name.text, owner(name)),
                resolved_parent,
            );
            for method in &declaration.methods {
                let parameters = method
                    .parameters
                    .iter()
                    .map(|ty| {
                        let ty = match &ty.kind {
                            TypeExprKind::Own(inner) => inner.as_ref(),
                            _ => ty,
                        };
                        resolve_type(ty, name, names)
                    })
                    .collect::<Result<_, _>>()?;
                let resolved = Signature {
                    parameters,
                    result: resolve_type(&method.result, name, names)?,
                };
                result
                    .signatures
                    .insert(key(method.name.span), signature(&resolved, types));
            }
        }
        for declaration in &program.records {
            let Some(record) = records.get(format!("{name}.{}", declaration.name.text).as_str())
            else {
                return Err(Diagnostic::of(
                    DiagnosticKind::InternalEffectiveApiUnavailable,
                    "effective API record is unavailable",
                    declaration.name.span,
                ));
            };
            for (position, (field, (_, ty))) in
                declaration.fields.iter().zip(&record.fields).enumerate()
            {
                result
                    .annotations
                    .insert(key(field.ty.span), expression(ty, types));
                result.contracts.insert(
                    key(field.name.span),
                    format!(
                        "{:?}:{:?}",
                        record.field_regions.get(position),
                        record.field_targets.get(position),
                    ),
                );
            }
        }
        for declaration in &program.unions {
            let Some(union) = unions.get(format!("{name}.{}", declaration.name.text).as_str())
            else {
                return Err(Diagnostic::of(
                    DiagnosticKind::InternalEffectiveApiUnavailable,
                    "effective API union is unavailable",
                    declaration.name.span,
                ));
            };
            for (position, (case, (_, ty))) in
                declaration.cases.iter().zip(&union.cases).enumerate()
            {
                if let (Some(source), Some(ty)) = (&case.payload, ty) {
                    result
                        .annotations
                        .insert(key(source.span), expression(ty, types));
                }
                result.contracts.insert(
                    key(case.name.span),
                    format!(
                        "{:?}:{:?}",
                        union.case_regions.get(position),
                        union.case_targets.get(position),
                    ),
                );
            }
        }
        for declaration in program
            .type_aliases
            .iter()
            .filter(|declaration| declaration.visibility != Visibility::Private)
        {
            let ty = resolve_type(&declaration.target, name, names)?;
            result
                .annotations
                .insert(key(declaration.target.span), expression(&ty, types));
            let constraints = classes.inline_constraints(&declaration.target, name, names)?;
            result.requirements.insert(
                key(declaration.name.span),
                classes.constraint_expressions(&constraints, types)?,
            );
        }
        for declaration in &program.constants {
            let ty = resolve_type(&declaration.ty, name, names)?;
            result
                .annotations
                .insert(key(declaration.ty.span), expression(&ty, types));
        }
        for declaration in &program.classes {
            result.constraints(&declaration.superclasses, name, names, classes, types)?;
            for method in &declaration.methods {
                let Some(resolved) = classes.method_signature(
                    &format!("{name}.{}", declaration.name.text),
                    &method.name.text,
                ) else {
                    return Err(Diagnostic::of(
                        DiagnosticKind::InternalEffectiveApiUnavailable,
                        "effective API class method is unavailable",
                        method.name.span,
                    ));
                };
                result
                    .signatures
                    .insert(key(method.name.span), signature(resolved, types));
                if let Some(id) = classes.default_function(
                    &format!("{name}.{}", declaration.name.text),
                    &method.name.text,
                ) {
                    let function = &indexed_functions[id];
                    let receiver = Type::Variable(declaration.variable.text.clone());
                    let mask = obligation_mask(
                        [&receiver].into_iter().chain(
                            function
                                .signature
                                .parameters
                                .iter()
                                .chain([&function.signature.result]),
                        ),
                        &obligations[id],
                    );
                    if mask.contains(&true) {
                        result
                            .contracts
                            .insert(key(method.name.span), format!("{mask:?}"));
                    }
                }
            }
        }
        for declaration in &program.instances {
            if let Some(methods) = instance_functions.get(&key(declaration.class.span)) {
                let mut masks = BTreeMap::new();
                for (name, (id, arguments, head)) in methods {
                    let function = &indexed_functions[*id];
                    let substitutions: BTreeMap<_, _> = function
                        .type_parameters
                        .iter()
                        .cloned()
                        .zip(arguments.iter().cloned())
                        .collect();
                    let required = obligations[*id]
                        .iter()
                        .flat_map(|name| {
                            substitutions
                                .get(name)
                                .map_or_else(|| vec![name.clone()], polymorph::variables)
                        })
                        .collect();
                    let signature =
                        polymorph::substitute(&function.signature.as_type(), &substitutions);
                    let mask = obligation_mask([*head, &signature], &required);
                    if mask.contains(&true) {
                        masks.insert(*name, mask);
                    }
                }
                if !masks.is_empty() {
                    result
                        .contracts
                        .insert(key(declaration.class.span), format!("{masks:?}"));
                }
            }
            let head = ConstraintExpr {
                name: ConstraintName::Class(declaration.class.clone()),
                ty: declaration.ty.clone(),
                extra_args: declaration.extra_args.clone(),
            };
            result.constraints(std::slice::from_ref(&head), name, names, classes, types)?;
            result.constraints(&declaration.constraints, name, names, classes, types)?;
        }
    }
    Ok(result)
}
