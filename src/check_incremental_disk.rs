//! Disk-persisted root incremental check snapshot (`PB56`).
//!
//! Persists a compact header + per-module elided header ASTs + declaration-level call graph and
//! `CallFacts` ownership summaries under `<cache>/frontend/rc-<selected>.tzrc`, paired with
//! per-module full AST slices (`rs-<parse_key>.tzs` or `p-<hash>.tzp`). On a non-resident CLI
//! `tsuzuri check` whose edit leaves every module's `Mode::Interface` and non-body declarations
//! unchanged, parses only modified files, skips type-checking/specializing/closure-lowering/
//! ownership-checking unchanged elided monomorphic user functions, verifies full fact-neutrality
//! (including GD18 `drop_environments`), and falls back cleanly to cold analysis whenever any
//! invariant does not hold.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::cache::Sha256;
use crate::ownership::{DiskOwnershipSnapshot, FnFactNeutral, SavedDeclOwnership};
use crate::syntax_codec::{self, Mode};

const DISK_ROOT_MAGIC: &[u8; 8] = b"TZRCHK\0\0";
const DISK_ROOT_FORMAT: u32 = 5;
const CHECKSUM_BYTES: usize = 32;

/// Input state supplied to `check_modules_collect` when running a disk-persisted root incremental
/// check (`PB56`).
pub(crate) struct DiskIncrementalRun<'a> {
    pub(crate) snap: &'a DiskRootSnapshot,
    pub(crate) changed_sources: BTreeSet<usize>,
    /// Per user declaration `0..user_decl_count`: `true` when this declaration's body was elided
    /// to `ExprKind::Unit` and must reuse saved metadata instead of running `check_one`.
    pub(crate) elided_user_decls: Vec<bool>,
    /// User declaration IDs (`< user_decl_count`) whose bodies actually changed in this edit.
    pub(crate) changed_user_decls: Vec<usize>,
    /// Whether this run wants a root KG splice (only when `capture.prev_kg_source_hash` matches).
    pub(crate) want_kg_splice: bool,
    /// Filled on success so the caller can update `rc-<selected>.tzrc` atomically.
    pub(crate) updated_record: Option<DiskRootRecord>,
}

/// Checked metadata captured at the end of a clean full or incremental check to persist into
/// `DiskRootSnapshot` (`rc-<selected>.tzrc`).
pub(crate) struct DiskRootRecord {
    pub(crate) user_count: usize,
    pub(crate) user_decl_count: usize,
    pub(crate) decl_owner_source: Vec<usize>,
    pub(crate) elidable_decls: Vec<bool>,
    /// Per user declaration `0..user_decl_count`: `true` if editing this monomorphic function's
    /// body is allowed on the incremental path (superset of `elidable_decls`: includes functions
    /// that carry a warning and therefore stay un-elided when unchanged, e.g. GD18 B1).
    pub(crate) editable_decls: Vec<bool>,
    pub(crate) call_targets: Vec<Vec<usize>>,
    pub(crate) fn_borrows_by_source: BTreeMap<usize, Vec<Span>>,
    pub(crate) fn_generic_layouts_by_source: BTreeMap<usize, Vec<String>>,
    pub(crate) ownership: DiskOwnershipSnapshot,
    pub(crate) summary_counts: [u64; crate::package_summary::COUNTERS],
    pub(crate) kg_source_hash: Option<String>,
}

/// Compact disk-persisted root incremental check header (`<cache>/frontend/rc-<selected>.tzrc`).
#[derive(Clone, Debug)]
pub(crate) struct DiskRootSnapshot {
    pub(crate) identity: [u8; 32],
    pub(crate) inputs_key: [u8; 32],
    pub(crate) user_count: usize,
    pub(crate) user_decl_count: usize,
    pub(crate) user_text_hashes: Vec<[u8; 32]>,
    pub(crate) user_parse_keys: Vec<[u8; 32]>,
    pub(crate) module_identities: Vec<(String, String, bool)>,
    pub(crate) module_hashes: Vec<([u8; 32], [u8; 32])>,
    /// `syntax_codec::encode(&header_prog, src, Mode::Full)` for each user module `0..user_count`,
    /// where every elidable monomorphic function's body is replaced by a 1-node `ExprKind::Unit`.
    pub(crate) header_programs: Vec<Vec<u8>>,
    /// Per user module `0..user_count`, per `program.functions[i]`: `true` if elidable.
    pub(crate) elidable_fn_masks: Vec<Vec<bool>>,
    pub(crate) decl_owner_source: Vec<usize>,
    pub(crate) elidable_decls: Vec<bool>,
    /// Per user declaration `0..user_decl_count`: `true` if editing this monomorphic function's
    /// body is allowed on the incremental path (superset of `elidable_decls`: includes functions
    /// that carry a warning and therefore stay un-elided when unchanged, e.g. GD18 B1).
    pub(crate) editable_decls: Vec<bool>,
    /// Per user declaration `0..user_decl_count`: SHA-256 of `Mode::Full` encoding of the
    /// `FunctionDecl` so edits can detect changed functions without loading full AST slices.
    pub(crate) fn_hashes: Vec<[u8; 32]>,
    pub(crate) call_targets: Vec<Vec<usize>>,
    pub(crate) fn_borrows_by_source: BTreeMap<usize, Vec<Span>>,
    pub(crate) fn_generic_layouts_by_source: BTreeMap<usize, Vec<String>>,
    pub(crate) ownership: DiskOwnershipSnapshot,
    pub(crate) summary_counts: [u64; crate::package_summary::COUNTERS],
    pub(crate) kg_source_hash: Option<String>,
}

pub(crate) fn type_expr_has_variable(ty: &crate::syntax::TypeExpr) -> bool {
    use crate::syntax::TypeExprKind;
    match &ty.kind {
        TypeExprKind::Variable(_) => true,
        TypeExprKind::Apply(_, args) => args.iter().any(type_expr_has_variable),
        TypeExprKind::Regions(inner, _)
        | TypeExprKind::Quantified(_, inner)
        | TypeExprKind::Array(inner)
        | TypeExprKind::ArrayView(inner)
        | TypeExprKind::List(inner)
        | TypeExprKind::Reference(inner, _)
        | TypeExprKind::Own(inner)
        | TypeExprKind::Mut(inner)
        | TypeExprKind::Pure(inner)
        | TypeExprKind::Io(inner) => type_expr_has_variable(inner),
        TypeExprKind::FixedArray(elem, _) => type_expr_has_variable(elem),
        TypeExprKind::Tuple(items) => items.iter().any(type_expr_has_variable),
        TypeExprKind::AnonymousUnion(items) => items.iter().any(type_expr_has_variable),
        TypeExprKind::Function(params, ret) => {
            params.iter().any(type_expr_has_variable) || type_expr_has_variable(ret)
        }
        TypeExprKind::Refined(_) => true,
        TypeExprKind::Named(_)
        | TypeExprKind::Length(_)
        | TypeExprKind::ConstExpr(_)
        | TypeExprKind::Dyn(_) => false,
    }
}

/// Whether `program` has a structure eligible for monomorphic body elision in header ASTs.
pub(crate) fn program_has_refinements_pub(prog: &Program) -> bool {
    program_has_refinements(prog)
}

/// Collects concrete parameterized `record`/`union` type instantiations referenced inside user
/// function bodies per source index, so root incremental KG splicing falls back whenever a body
/// edit adds or removes a generic layout instantiation (mirroring `src/kg/layout.rs`).
pub(crate) fn collect_source_generic_layouts(
    module: &CheckedModule,
    user_count: usize,
    filter_sources: Option<&BTreeSet<usize>>,
) -> BTreeMap<usize, Vec<String>> {
    fn concrete(ty: &Type) -> bool {
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Variable(_) | Type::Infer(_) | Type::Partial(_) | Type::Error => {
                    return false;
                }
                Type::Record(_, args) | Type::Union(_, args) => pending.extend(args.iter()),
                Type::Array(inner)
                | Type::ArrayView(inner)
                | Type::List(inner)
                | Type::Vec(inner)
                | Type::Once(inner)
                | Type::Reference(inner, _)
                | Type::Shared(inner, _) => pending.push(inner),
                Type::FixedPoint(_, scale) => pending.push(scale),
                Type::FixedArray(element, length) => {
                    pending.push(element);
                    pending.push(length);
                }
                Type::Tuple(elements) => pending.extend(elements.iter()),
                Type::Function(parameters, result) => {
                    pending.extend(parameters.iter());
                    pending.push(result);
                }
                Type::Application(..) => return false,
                _ => {}
            }
        }
        true
    }

    fn collect_types(ty: &Type, found: &mut BTreeSet<Type>) {
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Record(_, args) | Type::Union(_, args) => {
                    if !args.is_empty() && (!concrete(ty) || found.insert(ty.clone())) {
                        pending.extend(args.iter());
                    }
                }
                Type::Array(inner)
                | Type::ArrayView(inner)
                | Type::List(inner)
                | Type::Vec(inner)
                | Type::Once(inner)
                | Type::Reference(inner, _)
                | Type::Shared(inner, _) => pending.push(inner),
                Type::FixedPoint(_, scale) => pending.push(scale),
                Type::FixedArray(element, length) => {
                    pending.push(element);
                    pending.push(length);
                }
                Type::Tuple(elements) => pending.extend(elements.iter()),
                Type::Function(parameters, result) => {
                    pending.extend(parameters.iter());
                    pending.push(result);
                }
                Type::Application(head, arguments) => {
                    pending.push(head);
                    pending.extend(arguments.iter());
                }
                _ => {}
            }
        }
    }

    let mut per_source: BTreeMap<usize, BTreeSet<Type>> = BTreeMap::new();
    for function in &module.functions {
        let Some(src) = function.span.source.filter(|&s| s < user_count) else {
            continue;
        };
        if filter_sources.is_some_and(|filter| !filter.contains(&src)) {
            continue;
        }
        let found = per_source.entry(src).or_default();
        for ty in function
            .signature
            .parameters
            .iter()
            .chain([&function.signature.result])
            .chain(function.parameters.iter().map(|local| &local.ty))
        {
            collect_types(ty, found);
        }
        let mut stack: Vec<&TypedExpr> = vec![&function.body];
        while let Some(expr) = stack.pop() {
            collect_types(&expr.ty, found);
            stack.extend(expr.children());
        }
    }
    let ctx = module.types();
    let mut out = BTreeMap::new();
    for (src, found) in per_source {
        if found.is_empty() {
            continue;
        }
        let mut names: Vec<String> = found.iter().map(|ty| ty.display(&ctx)).collect();
        names.sort();
        names.dedup();
        out.insert(src, names);
    }
    out
}

pub(crate) fn module_structurally_elidable(prog: &Program) -> bool {
    !program_has_refinements(prog)
        && prog.classes.is_empty()
        && prog.instances.is_empty()
        && prog.extern_classes.is_empty()
        && prog.extern_protocols.is_empty()
        && prog.extern_interfaces.is_empty()
        && prog
            .records
            .iter()
            .all(|r| r.soa.is_none() && r.derives.is_empty())
        && prog.unions.iter().all(|u| u.derives.is_empty())
        && prog.active_patterns.is_empty()
        && prog.effect_attributes.is_empty()
        && prog.entry.is_none()
        && prog.extern_categories.is_empty()
        && prog.dyn_types.is_empty()
        && prog.cpu_attributes.is_empty()
}

/// Whether a single top-level function in an eligible module can have its body elided in header ASTs.
pub(crate) fn fn_syntactically_elidable(func: &FunctionDecl) -> bool {
    !func.constant
        && func.purity.is_normal()
        && func.contracts.is_empty()
        && func.type_parameters.is_empty()
        && func.constraints.is_empty()
        && func.regions.is_empty()
        && !func
            .parameters
            .iter()
            .any(|p| type_expr_has_variable(&p.ty))
        && !type_expr_has_variable(&func.result)
}

/// Whether `prog` declares any private type (record/union/type alias) whose unused-private check
/// needs bodies of sibling functions in the same module.
pub(crate) fn module_has_private_types(prog: &Program) -> bool {
    prog.records
        .iter()
        .any(|r| r.visibility == Visibility::Private)
        || prog
            .unions
            .iter()
            .any(|u| u.visibility == Visibility::Private)
        || prog
            .type_aliases
            .iter()
            .any(|a| a.visibility == Visibility::Private)
}

/// Encodes a module's header-only AST (temporarily swapping bodies of functions where `mask[i]`
/// is `true` with a 1-node `ExprKind::Unit`, encoding with zero cloning, then restoring).
pub(crate) fn encode_header_program(
    prog: &mut Program,
    source: usize,
    mask: &[bool],
) -> Option<Vec<u8>> {
    if mask.len() != prog.functions.len() {
        return None;
    }
    let mut saved: Vec<(usize, crate::syntax::Expr)> = Vec::new();
    for (idx, (func, &elide)) in prog.functions.iter_mut().zip(mask).enumerate() {
        if elide {
            let span = func.body.span;
            let body = std::mem::replace(
                &mut func.body,
                crate::syntax::Expr {
                    kind: crate::syntax::ExprKind::Unit,
                    span,
                    depth: 0,
                },
            );
            saved.push((idx, body));
        }
    }
    let encoded = syntax_codec::encode(prog, source, Mode::Full).ok();
    for (idx, body) in saved {
        prog.functions[idx].body = body;
    }
    encoded
}

pub(crate) fn compute_disk_inputs_key(
    inputs: &[crate::SourceInput<'_>],
    contract_mode: contracts::ContractMode,
) -> [u8; 32] {
    inputs_key(
        inputs,
        warnings::WarningOptions::default(),
        false,
        contract_mode,
    )
}

pub(crate) fn disk_source_text_hash(text: &str) -> [u8; 32] {
    source_text_hash(text)
}

pub(crate) fn disk_hash_user_program(prog: &Program, idx: usize) -> Option<([u8; 32], [u8; 32])> {
    hash_user_program(prog, idx)
}

pub(crate) fn disk_module_body_only_eligible(
    new_prog: &Program,
    old_prog: &Program,
    source: usize,
) -> bool {
    module_body_only_eligible(new_prog, old_prog, source)
}

pub(crate) fn disk_param_names_only_iface_match(
    new_prog: &Program,
    old_prog: &Program,
    source: usize,
    old_iface: [u8; 32],
) -> bool {
    param_names_only_iface_match(new_prog, old_prog, source, old_iface)
}

pub(crate) fn disk_fn_full_hash(func: &FunctionDecl, source: usize) -> Option<[u8; 32]> {
    let bytes = syntax_codec::encode_value(func, source, Mode::Full).ok()?;
    let mut h = Sha256::new();
    h.field("fn-full", &bytes);
    Some(h.finalize())
}

pub(crate) fn disk_test_encoded_eq(
    a: &crate::syntax::TestDecl,
    b: &crate::syntax::TestDecl,
    source: usize,
) -> bool {
    encoded_eq(a, b, source, Mode::Full)
}

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self {
            out: Vec::with_capacity(4096),
        }
    }

    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }

    fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    fn hash32(&mut self, h: &[u8; 32]) {
        self.out.extend_from_slice(h);
    }

    fn bytes(&mut self, b: &[u8]) {
        self.usize(b.len());
        self.out.extend_from_slice(b);
    }

    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(v) => {
                self.bool(true);
                self.str(v);
            }
            None => self.bool(false),
        }
    }

    fn span(&mut self, span: Span) {
        self.usize(span.start);
        self.usize(span.end);
        match span.source {
            Some(src) => {
                self.bool(true);
                self.usize(src);
            }
            None => self.bool(false),
        }
    }

    fn opt_bools(&mut self, v: Option<&[bool]>) {
        match v {
            Some(bits) => {
                self.bool(true);
                self.usize(bits.len());
                for &b in bits {
                    self.bool(b);
                }
            }
            None => self.bool(false),
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.u64()?).ok()
    }

    fn hash32(&mut self) -> Option<[u8; 32]> {
        self.take(32)?.try_into().ok()
    }

    fn bytes(&mut self) -> Option<Vec<u8>> {
        let len = self.usize()?;
        Some(self.take(len)?.to_vec())
    }

    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?).ok()
    }

    fn opt_string(&mut self) -> Option<Option<String>> {
        if self.bool()? {
            Some(Some(self.string()?))
        } else {
            Some(None)
        }
    }

    fn span(&mut self) -> Option<Span> {
        let start = self.usize()?;
        let end = self.usize()?;
        let source = if self.bool()? {
            Some(self.usize()?)
        } else {
            None
        };
        Some(Span { start, end, source })
    }

    fn opt_bools(&mut self) -> Option<Option<Vec<bool>>> {
        if self.bool()? {
            let len = self.usize()?;
            let mut out = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                out.push(self.bool()?);
            }
            Some(Some(out))
        } else {
            Some(None)
        }
    }
}

impl DiskRootSnapshot {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.out.extend_from_slice(DISK_ROOT_MAGIC);
        w.u32(DISK_ROOT_FORMAT);
        w.hash32(&self.identity);
        w.hash32(&self.inputs_key);
        w.usize(self.user_count);
        w.usize(self.user_decl_count);

        w.usize(self.user_text_hashes.len());
        for h in &self.user_text_hashes {
            w.hash32(h);
        }
        w.usize(self.user_parse_keys.len());
        for k in &self.user_parse_keys {
            w.hash32(k);
        }
        w.usize(self.module_identities.len());
        for (name, namespace, entry) in &self.module_identities {
            w.str(name);
            w.str(namespace);
            w.bool(*entry);
        }
        w.usize(self.module_hashes.len());
        for (full, iface) in &self.module_hashes {
            w.hash32(full);
            w.hash32(iface);
        }
        w.usize(self.header_programs.len());
        for bytes in &self.header_programs {
            w.bytes(bytes);
        }
        w.usize(self.elidable_fn_masks.len());
        for mask in &self.elidable_fn_masks {
            w.usize(mask.len());
            for &b in mask {
                w.bool(b);
            }
        }
        w.usize(self.decl_owner_source.len());
        for &owner in &self.decl_owner_source {
            w.usize(owner);
        }
        w.usize(self.elidable_decls.len());
        for &b in &self.elidable_decls {
            w.bool(b);
        }
        w.usize(self.editable_decls.len());
        for &b in &self.editable_decls {
            w.bool(b);
        }
        w.usize(self.fn_hashes.len());
        for h in &self.fn_hashes {
            w.hash32(h);
        }
        w.usize(self.call_targets.len());
        for targets in &self.call_targets {
            w.usize(targets.len());
            for &t in targets {
                w.usize(t);
            }
        }
        w.usize(self.fn_borrows_by_source.len());
        for (&src, spans) in &self.fn_borrows_by_source {
            w.usize(src);
            w.usize(spans.len());
            for &span in spans {
                w.span(span);
            }
        }
        w.usize(self.fn_generic_layouts_by_source.len());
        for (&src, layouts) in &self.fn_generic_layouts_by_source {
            w.usize(src);
            w.usize(layouts.len());
            for layout in layouts {
                w.str(layout);
            }
        }
        w.bool(self.ownership.has_user_drops);
        w.bool(self.ownership.drops_store);
        w.usize(self.ownership.by_decl.len());
        for (&decl_id, entry) in &self.ownership.by_decl {
            w.usize(decl_id);
            w.bool(entry.closed);
            w.opt_bools(entry.retained.as_deref());
            w.bool(entry.lending_facts);
            w.bool(entry.lending_reads);
            w.bool(entry.lending_opaque);
            w.bool(entry.revoked);
            w.opt_bools(entry.share_returns.as_deref());
            w.opt_bools(entry.direct_share_returns.as_deref());
            w.opt_bools(entry.contents_returns.as_deref());
            w.usize(entry.serial_callbacks.len());
            for &idx in &entry.serial_callbacks {
                w.usize(idx);
            }
            let n = &entry.neutral;
            let bits: u16 = u16::from(n.is_user_drop)
                | (u16::from(n.owned_body) << 1)
                | (u16::from(n.retention_applies_result) << 2)
                | (u16::from(n.calls_read_through) << 3)
                | (u16::from(n.lends_mutable_false) << 4)
                | (u16::from(n.lends_mutable_true) << 5)
                | (u16::from(n.opaque_direct) << 6)
                | (u16::from(n.opaque_environment) << 7)
                | (u16::from(n.opaque_has_callees) << 8)
                | (u16::from(n.has_closure_targets) << 9)
                | (u16::from(n.params_neutral) << 10)
                | (u16::from(n.has_loan_seed_or_retention_call) << 11);
            w.u32(u32::from(bits));
        }
        for &count in &self.summary_counts {
            w.u64(count);
        }
        w.opt_str(self.kg_source_hash.as_deref());

        let mut checksum = Sha256::new();
        checksum.update(&w.out);
        w.out.extend_from_slice(&checksum.finalize());
        w.out
    }

    pub(crate) fn decode(
        bytes: &[u8],
        expected_identity: &[u8; 32],
        expected_inputs_key: &[u8; 32],
    ) -> Option<Self> {
        if bytes.len() < 8 + 4 + 32 + 32 + CHECKSUM_BYTES {
            return None;
        }
        let payload_len = bytes.len() - CHECKSUM_BYTES;
        let (payload, trailer) = bytes.split_at(payload_len);
        let mut checksum = Sha256::new();
        checksum.update(payload);
        if checksum.finalize().as_slice() != trailer {
            return None;
        }
        let mut r = Reader::new(payload);
        if r.take(8)? != DISK_ROOT_MAGIC || r.u32()? != DISK_ROOT_FORMAT {
            return None;
        }
        let identity = r.hash32()?;
        let inputs_key = r.hash32()?;
        if &identity != expected_identity || &inputs_key != expected_inputs_key {
            return None;
        }
        let user_count = r.usize()?;
        let user_decl_count = r.usize()?;

        let n_hashes = r.usize()?;
        if n_hashes != user_count {
            return None;
        }
        let mut user_text_hashes = Vec::with_capacity(n_hashes);
        for _ in 0..n_hashes {
            user_text_hashes.push(r.hash32()?);
        }
        let n_keys = r.usize()?;
        if n_keys != user_count {
            return None;
        }
        let mut user_parse_keys = Vec::with_capacity(n_keys);
        for _ in 0..n_keys {
            user_parse_keys.push(r.hash32()?);
        }
        let n_ids = r.usize()?;
        if n_ids != user_count {
            return None;
        }
        let mut module_identities = Vec::with_capacity(n_ids);
        for _ in 0..n_ids {
            module_identities.push((r.string()?, r.string()?, r.bool()?));
        }
        let n_mod_hashes = r.usize()?;
        if n_mod_hashes != user_count {
            return None;
        }
        let mut module_hashes = Vec::with_capacity(n_mod_hashes);
        for _ in 0..n_mod_hashes {
            module_hashes.push((r.hash32()?, r.hash32()?));
        }
        let n_headers = r.usize()?;
        if n_headers != user_count {
            return None;
        }
        let mut header_programs = Vec::with_capacity(n_headers);
        for _ in 0..n_headers {
            header_programs.push(r.bytes()?);
        }
        let n_masks = r.usize()?;
        if n_masks != user_count {
            return None;
        }
        let mut elidable_fn_masks = Vec::with_capacity(n_masks);
        for _ in 0..n_masks {
            let len = r.usize()?;
            let mut mask = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                mask.push(r.bool()?);
            }
            elidable_fn_masks.push(mask);
        }
        let n_owners = r.usize()?;
        if n_owners != user_decl_count {
            return None;
        }
        let mut decl_owner_source = Vec::with_capacity(n_owners);
        for _ in 0..n_owners {
            decl_owner_source.push(r.usize()?);
        }
        let n_elidable = r.usize()?;
        if n_elidable != user_decl_count {
            return None;
        }
        let mut elidable_decls = Vec::with_capacity(n_elidable);
        for _ in 0..n_elidable {
            elidable_decls.push(r.bool()?);
        }
        let n_editable = r.usize()?;
        if n_editable != user_decl_count {
            return None;
        }
        let mut editable_decls = Vec::with_capacity(n_editable);
        for _ in 0..n_editable {
            editable_decls.push(r.bool()?);
        }
        let n_fn_hashes = r.usize()?;
        if n_fn_hashes != user_decl_count {
            return None;
        }
        let mut fn_hashes = Vec::with_capacity(n_fn_hashes);
        for _ in 0..n_fn_hashes {
            fn_hashes.push(r.hash32()?);
        }
        let n_calls = r.usize()?;
        if n_calls != user_decl_count {
            return None;
        }
        let mut call_targets = Vec::with_capacity(n_calls);
        for _ in 0..n_calls {
            let len = r.usize()?;
            let mut edges = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                edges.push(r.usize()?);
            }
            call_targets.push(edges);
        }
        let n_borrows = r.usize()?;
        let mut fn_borrows_by_source = BTreeMap::new();
        for _ in 0..n_borrows {
            let src = r.usize()?;
            let len = r.usize()?;
            let mut spans = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                spans.push(r.span()?);
            }
            fn_borrows_by_source.insert(src, spans);
        }
        let n_layouts = r.usize()?;
        let mut fn_generic_layouts_by_source = BTreeMap::new();
        for _ in 0..n_layouts {
            let src = r.usize()?;
            let len = r.usize()?;
            let mut layouts = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                layouts.push(r.string()?);
            }
            fn_generic_layouts_by_source.insert(src, layouts);
        }
        let has_user_drops = r.bool()?;
        let drops_store = r.bool()?;
        let n_own = r.usize()?;
        let mut by_decl = BTreeMap::new();
        for _ in 0..n_own {
            let decl_id = r.usize()?;
            let closed = r.bool()?;
            let retained = r.opt_bools()?;
            let lending_facts = r.bool()?;
            let lending_reads = r.bool()?;
            let lending_opaque = r.bool()?;
            let revoked = r.bool()?;
            let share_returns = r.opt_bools()?;
            let direct_share_returns = r.opt_bools()?;
            let contents_returns = r.opt_bools()?;
            let n_sc = r.usize()?;
            let mut serial_callbacks = Vec::with_capacity(n_sc.min(64));
            for _ in 0..n_sc {
                serial_callbacks.push(r.usize()?);
            }
            let bits = r.u32()?;
            let neutral = FnFactNeutral {
                is_user_drop: (bits & (1 << 0)) != 0,
                owned_body: (bits & (1 << 1)) != 0,
                retention_applies_result: (bits & (1 << 2)) != 0,
                calls_read_through: (bits & (1 << 3)) != 0,
                lends_mutable_false: (bits & (1 << 4)) != 0,
                lends_mutable_true: (bits & (1 << 5)) != 0,
                opaque_direct: (bits & (1 << 6)) != 0,
                opaque_environment: (bits & (1 << 7)) != 0,
                opaque_has_callees: (bits & (1 << 8)) != 0,
                has_closure_targets: (bits & (1 << 9)) != 0,
                params_neutral: (bits & (1 << 10)) != 0,
                has_loan_seed_or_retention_call: (bits & (1 << 11)) != 0,
            };
            by_decl.insert(
                decl_id,
                SavedDeclOwnership {
                    closed,
                    retained,
                    lending_facts,
                    lending_reads,
                    lending_opaque,
                    revoked,
                    share_returns,
                    direct_share_returns,
                    contents_returns,
                    serial_callbacks,
                    neutral,
                },
            );
        }
        let mut summary_counts = [0u64; crate::package_summary::COUNTERS];
        for slot in &mut summary_counts {
            *slot = r.u64()?;
        }
        let kg_source_hash = r.opt_string()?;
        if r.pos != payload.len() {
            return None;
        }
        Some(Self {
            identity,
            inputs_key,
            user_count,
            user_decl_count,
            user_text_hashes,
            user_parse_keys,
            module_identities,
            module_hashes,
            header_programs,
            elidable_fn_masks,
            decl_owner_source,
            elidable_decls,
            editable_decls,
            fn_hashes,
            call_targets,
            fn_borrows_by_source,
            fn_generic_layouts_by_source,
            ownership: DiskOwnershipSnapshot {
                has_user_drops,
                drops_store,
                by_decl,
            },
            summary_counts,
            kg_source_hash,
        })
    }
}
