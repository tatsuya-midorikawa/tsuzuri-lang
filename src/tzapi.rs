//! `.tzapi`: closed-source package interface and verified metadata container (E45).
//!
//! A `.tzapi` holds the package's `Tsuzuri.toml`, sanitized public interface stubs (with
//! `private` declarations, `test`, `bench`, entry expressions, non-`@inlinable` function bodies,
//! and `@opaque` type fields/variants stripped), and compiler-verified metadata for every
//! precompiled monomorphic public function (`PrecompiledFnMeta`) and `@opaque` type
//! (`OpaqueTypeLayout`). All integers are little-endian without padding:
//!
//! ```text
//! offset  size  field
//! 0       8     magic b"TZAPI\0\0\x01"
//! 8       4     format version, u32 (1)
//! 12      32    api_sha256: deterministic SHA-256 of target_key, flags, files, functions, opaque_types
//! 44      4+N   target_key_len u32 + target_key (UTF-8: "any" or TargetProfile::cache_key())
//! ...     2     package_build_flags u16
//! ...     4     file_count u32
//! ...     ...   file TOC, paths strictly ascending in byte order:
//!                 path_len u32, path (UTF-8), offset u64, length u64
//! ...     ...   file payload: UTF-8 LF bytes in TOC order without gaps
//! ...     4     fn_meta_count u32
//! ...     ...   PrecompiledFnMeta entries, strictly ascending by (module, name)
//! ...     4     opaque_layout_count u32
//! ...     ...   OpaqueTypeLayout entries, strictly ascending by (module, name)
//! end-32  32    archive_sha256 of every byte before it
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::cache::Sha256;
use crate::check::{CheckedFunction, CheckedModule, ModuleOrigin, Type, TypeContext};
use crate::diagnostic::{Diagnostic, DiagnosticKind, Span};
use crate::driver::{Project, io_error};
use crate::ownership::{
    EffectiveOwnershipSummary, EffectiveStoreSummary, FnFactNeutral, Part, SavedDeclOwnership,
};
use crate::syntax::{
    DeriveClass, Documentation, Edition, Expr, ExprKind, FnPurity, FunctionDecl, InstanceDecl,
    Program, Provenance, SourceKind, TypeExpr, TypeExprKind, Visibility,
};

/// File header magic identifying a `.tzapi` container.
pub const MAGIC: &[u8; 8] = b"TZAPI\0\0\x01";
/// Supported container format version.
pub const FORMAT_VERSION: u32 = 1;
/// Canonical file extension, compared without ASCII case.
pub const EXTENSION: &str = "tzapi";
/// Maximum `.tzapi` archive size (64 MiB).
pub const MAX_ARCHIVE_BYTES: usize = 64 << 20;

const CHECKSUM_BYTES: usize = 32;
/// Minimum byte length:
/// magic(8) + version(4) + api_sha256(32) + target_key_len(4) + flags(2)
/// + file_count(4) + fn_meta_count(4) + opaque_count(4) + archive_sha256(32).
const MIN_ARCHIVE_BYTES: usize = 8 + 4 + 32 + 4 + 2 + 4 + 4 + 4 + CHECKSUM_BYTES;
const MAX_TARGET_KEY_BYTES: usize = 256;
const MAX_PATH_BYTES: usize = 1024;
const MAX_NAME_BYTES: usize = 4096;
const MAX_FILES: usize = 4097;
const MAX_FUNCTIONS: usize = 65_536;
const MAX_OPAQUE_TYPES: usize = 16_384;
const MAX_ABI_DEPTH: usize = 64;
const MAX_ABI_FIELDS: usize = 4096;
const MANIFEST: &str = "Tsuzuri.toml";

/// Whether `path` has the `.tzapi` extension (case-insensitive).
pub fn has_extension(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

/// Whether `path` is a `.tzapi` regular file.
pub fn is_archive(path: &Path) -> bool {
    has_extension(path) && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// The package store directory for fetched `.tzapi` files (`<cache>/packages/tzapi/`).
pub fn store() -> Option<PathBuf> {
    if crate::tzlib::in_memory_enabled() {
        return None;
    }
    crate::cache::open_package_store(&crate::cache::default_root()?, EXTENSION).ok()
}

/// Reads an embedded file from `<archive.tzapi>/<inner>` so diagnostics can show lines.
pub fn member_text(path: &Path) -> Option<String> {
    let archive = path.ancestors().skip(1).find(|file| is_archive(file))?;
    let inner = path
        .strip_prefix(archive)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    TzapiArchive::read(archive, Span::default())
        .ok()?
        .files
        .remove(&inner)
}

/// Anonymized structural LLVM ABI type used inside [`OpaqueTypeLayout`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpaqueAbiType {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    F16,
    F32,
    F64,
    F128,
    Ptr,
    TzString,
    TzUtf8String,
    TzArray,
    TzList,
    TzVec,
    TzClosure,
    TzDyn,
    FixedArray(Box<OpaqueAbiType>, u64),
    Struct(Vec<OpaqueAbiType>),
    PackedStruct(Vec<OpaqueAbiType>),
    Vector(Box<OpaqueAbiType>, u32),
}

impl OpaqueAbiType {
    /// Formats this anonymized ABI type as an LLVM IR type expression.
    pub fn llvm_name(&self) -> String {
        match self {
            Self::Bool => "i1".to_owned(),
            Self::I8 => "i8".to_owned(),
            Self::I16 => "i16".to_owned(),
            Self::I32 => "i32".to_owned(),
            Self::I64 => "i64".to_owned(),
            Self::I128 => "i128".to_owned(),
            Self::F16 => "half".to_owned(),
            Self::F32 => "float".to_owned(),
            Self::F64 => "double".to_owned(),
            Self::F128 => "fp128".to_owned(),
            Self::Ptr => "ptr".to_owned(),
            Self::TzString => "%tz.string".to_owned(),
            Self::TzUtf8String => "%tz.utf8string".to_owned(),
            Self::TzArray => "%tz.array".to_owned(),
            Self::TzList => "%tz.list".to_owned(),
            Self::TzVec => "%tz.vec".to_owned(),
            Self::TzClosure => "%tz.closure".to_owned(),
            Self::TzDyn => "%tz.dyn".to_owned(),
            Self::FixedArray(elem, len) => format!("[{len} x {}]", elem.llvm_name()),
            Self::Struct(fields) => {
                let inner = fields
                    .iter()
                    .map(Self::llvm_name)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{ {inner} }}")
            }
            Self::PackedStruct(fields) => {
                let inner = fields
                    .iter()
                    .map(Self::llvm_name)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("<{{ {inner} }}>")
            }
            Self::Vector(elem, lanes) => format!("<{lanes} x {}>", elem.llvm_name()),
        }
    }

    /// Computes `(size, align)` in bytes for the target pointer width (`wasm32`: 4-byte ptr, else 8).
    pub fn size_align(&self, wasm32: bool) -> (usize, usize) {
        self.size_align_with(wasm32, false)
    }

    /// Computes `(size, align)` in bytes, optionally capping wide SIMD vector alignment at 8 bytes
    /// to match `llvm_layout::compute_layout(..., cap_wide_align)`.
    pub fn size_align_with(&self, wasm32: bool, cap_wide_align: bool) -> (usize, usize) {
        let ptr = if wasm32 { 4 } else { 8 };
        match self {
            Self::Bool | Self::I8 => (1, 1),
            Self::I16 | Self::F16 => (2, 2),
            Self::I32 | Self::F32 => (4, 4),
            Self::I64 | Self::F64 => (8, 8),
            Self::I128 | Self::F128 => (16, 16),
            Self::Ptr => (ptr, ptr),
            Self::TzString | Self::TzUtf8String | Self::TzArray | Self::TzList => {
                // `{ ptr, i64 }`
                let align = 8usize.max(ptr);
                let offset = align_up(ptr, 8);
                (align_up(offset + 8, align), align)
            }
            Self::TzVec => {
                // `{ ptr, i64, i64 }`
                let align = 8usize.max(ptr);
                let offset = align_up(ptr, 8);
                (align_up(offset + 16, align), align)
            }
            Self::TzClosure | Self::TzDyn => (ptr * 2, ptr),
            Self::FixedArray(elem, len) => {
                let (esize, ealign) = elem.size_align_with(wasm32, cap_wide_align);
                let stride = align_up(esize, ealign);
                (stride.saturating_mul(*len as usize), ealign)
            }
            Self::Struct(fields) => struct_size_align(fields, wasm32, false, cap_wide_align),
            Self::PackedStruct(fields) => struct_size_align(fields, wasm32, true, cap_wide_align),
            Self::Vector(elem, lanes) => {
                let total = if matches!(elem.as_ref(), Self::Bool) {
                    (*lanes as usize).div_ceil(8).max(1)
                } else {
                    let (esize, _) = elem.size_align_with(wasm32, cap_wide_align);
                    esize.saturating_mul(*lanes as usize).max(1)
                };
                let natural = total.next_power_of_two().min(64);
                let align = if cap_wide_align {
                    natural.min(8)
                } else {
                    natural
                };
                (total, align)
            }
        }
    }

    /// Whether this ABI type references `%tz.dyn`.
    pub fn uses_dyn(&self) -> bool {
        match self {
            Self::TzDyn => true,
            Self::FixedArray(inner, _) | Self::Vector(inner, _) => inner.uses_dyn(),
            Self::Struct(fields) | Self::PackedStruct(fields) => fields.iter().any(Self::uses_dyn),
            _ => false,
        }
    }
}

fn align_up(offset: usize, align: usize) -> usize {
    let align = align.max(1);
    offset.div_ceil(align) * align
}

fn struct_size_align(
    fields: &[OpaqueAbiType],
    wasm32: bool,
    packed: bool,
    cap_wide_align: bool,
) -> (usize, usize) {
    let mut offset = 0usize;
    let mut align = 1usize;
    for field in fields {
        let (fsize, falign) = field.size_align_with(wasm32, cap_wide_align);
        let eff_align = if packed { 1 } else { falign };
        offset = align_up(offset, eff_align).saturating_add(fsize);
        align = align.max(eff_align);
    }
    (align_up(offset, align), align)
}

/// Top-level LLVM ABI representation of an `@opaque` record or union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpaqueAbiRepr {
    /// Named struct (`%tz.record.<Module>.<Name>` or `%"tz.union.<Module>.<Name>"`) with flattened
    /// anonymous field types.
    Struct(Vec<OpaqueAbiType>),
    /// Direct non-named LLVM type (for example `i8` for a tag-only/bool-niche union, `ptr` for a
    /// recursive union, or `%tz.string` for a negative-length niche union).
    Direct(OpaqueAbiType),
}

impl OpaqueAbiRepr {
    /// Computes `(size, align)` in bytes for the target pointer width.
    pub fn size_align(&self, wasm32: bool) -> (usize, usize) {
        self.size_align_with(wasm32, false)
    }

    /// Computes `(size, align)` in bytes, optionally capping wide SIMD alignment at 8 bytes.
    pub fn size_align_with(&self, wasm32: bool, cap_wide_align: bool) -> (usize, usize) {
        match self {
            Self::Struct(fields) => struct_size_align(fields, wasm32, false, cap_wide_align),
            Self::Direct(ty) => ty.size_align_with(wasm32, cap_wide_align),
        }
    }

    /// Formats the struct body `{ T0, T1, ... }` when this is `OpaqueAbiRepr::Struct`.
    pub fn struct_body(&self) -> Option<String> {
        let Self::Struct(fields) = self else {
            return None;
        };
        let inner = fields
            .iter()
            .map(OpaqueAbiType::llvm_name)
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("{{ {inner} }}"))
    }

    /// Whether this representation references `%tz.dyn`.
    pub fn uses_dyn(&self) -> bool {
        match self {
            Self::Struct(fields) => fields.iter().any(OpaqueAbiType::uses_dyn),
            Self::Direct(ty) => ty.uses_dyn(),
        }
    }
}

/// Verified ABI and ownership layout metadata for one `@opaque` public record or union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpaqueTypeLayout {
    /// Module name relative to the package (e.g. `"Vault"`).
    pub module: String,
    /// Unqualified type name (e.g. `"Secret"`).
    pub name: String,
    pub is_union: bool,
    pub is_copy: bool,
    pub is_send: bool,
    pub is_sync: bool,
    /// Effective transitive `@must_consume` property (`Type::is_must_consume`).
    pub must_consume: bool,
    /// Whether the declaring type itself has a user `Drop` instance (`user_drop`).
    pub user_drop: bool,
    /// Whether dropping this type transitively runs any user `Drop` instance.
    pub holds_user_drop: bool,
    /// Whether values of this type may carry loans (e.g. closure fields).
    pub carries_loans: bool,
    /// `Type::carries_loans_beside_owned_functions`.
    pub carries_loans_no_owned_fn: bool,
    /// `Type::reaches_unproven_function`.
    pub reaches_unproven_fn: bool,
    /// `Type::is_frozen`.
    pub is_frozen: bool,
    pub abi_repr: OpaqueAbiRepr,
    /// Hidden drop wrapper emitted in `.tzmod` (`"tz.opaque.drop.<Qualified>"`) when `needs_drop`.
    pub drop_symbol: Option<String>,
    /// Hidden clone wrapper emitted in `.tzmod` (`"tz.opaque.clone.<Qualified>"`) when `is_copy && needs_drop`.
    pub clone_symbol: Option<String>,
    /// Transitive `CapabilitySet` bitmask required by destructors running when this type is dropped.
    pub drop_capabilities: u16,
    /// Whether dropping this type transitively invokes an untrusted `extern` declaration (`W1010`).
    pub drop_untrusted_extern: bool,
    /// Transitive packed `effects::Bits` bitmask produced when values of this type are dropped.
    pub drop_effects: u32,
}

/// Deterministic store filename for a pinned `.tzmod` sidecar inside a `.tzapi` store directory.
pub fn stored_tzmod_path(package_root: &Path, tzmod_sha256: &str) -> PathBuf {
    package_root.join(format!("tzmod-{tzmod_sha256}.tzmod"))
}

/// Deterministic per-module function key (`"$inst_<hex16>.<method>"`) for a public monomorphic
/// type-class instance method (E45). Invariant to whether the declaring package is analyzed as a
/// root package (`pkg_prefix = None`) or under its dependency namespace (`pkg_prefix = Some("Ns.")`).
pub(crate) fn instance_method_key(
    class_name: &str,
    head: &Type,
    extra_args: &[&Type],
    method: &str,
    pkg_prefix: Option<&str>,
    types: &TypeContext<'_>,
) -> String {
    fn strip<'a>(name: &'a str, prefix: Option<&str>) -> &'a str {
        match prefix {
            Some(p) if !p.is_empty() => name.strip_prefix(p).unwrap_or(name),
            _ => name,
        }
    }
    fn write_type_key(ty: &Type, prefix: Option<&str>, types: &TypeContext<'_>, out: &mut String) {
        match ty {
            Type::Integer(bits, signed) => {
                out.push(if *signed { 'i' } else { 'u' });
                out.push_str(&bits.to_string());
            }
            Type::Binary(bits) => {
                out.push('f');
                out.push_str(&bits.to_string());
            }
            Type::Decimal(bits) => {
                out.push('d');
                out.push_str(&bits.to_string());
            }
            Type::Rational(bits) => {
                out.push('r');
                out.push_str(&bits.to_string());
            }
            Type::FixedPoint(bits, scale) => {
                out.push_str("fix");
                out.push_str(&bits.to_string());
                out.push('<');
                write_type_key(scale, prefix, types, out);
                out.push('>');
            }
            Type::Bool => out.push_str("bool"),
            Type::Char => out.push_str("char"),
            Type::Utf8Char => out.push_str("utf8char"),
            Type::Unit => out.push_str("unit"),
            Type::String => out.push_str("string"),
            Type::Utf8String => out.push_str("utf8string"),
            Type::Length(n) => {
                out.push('#');
                out.push_str(&n.to_string());
            }
            Type::Array(elem) => {
                out.push('[');
                write_type_key(elem, prefix, types, out);
                out.push(']');
            }
            Type::FixedArray(elem, len) => {
                out.push('[');
                write_type_key(elem, prefix, types, out);
                out.push(';');
                write_type_key(len, prefix, types, out);
                out.push(']');
            }
            Type::List(elem) => {
                out.push_str("List<");
                write_type_key(elem, prefix, types, out);
                out.push('>');
            }
            Type::Vec(elem) => {
                out.push_str("Vec<");
                write_type_key(elem, prefix, types, out);
                out.push('>');
            }
            Type::Shared(elem, kind) => {
                out.push_str(&format!("Shared<{kind:?},"));
                write_type_key(elem, prefix, types, out);
                out.push('>');
            }
            Type::Tuple(elems) => {
                out.push('(');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_type_key(e, prefix, types, out);
                }
                out.push(')');
            }
            Type::Reference(inner, mutable) => {
                out.push_str(if *mutable { "refmut(" } else { "ref(" });
                write_type_key(inner, prefix, types, out);
                out.push(')');
            }
            Type::Record(id, args) => {
                out.push_str("R:");
                out.push_str(strip(&types.records[*id].name, prefix));
                if !args.is_empty() {
                    out.push('<');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        write_type_key(a, prefix, types, out);
                    }
                    out.push('>');
                }
            }
            Type::Union(id, args) => {
                out.push_str("U:");
                out.push_str(strip(&types.unions[*id].name, prefix));
                if !args.is_empty() {
                    out.push('<');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        write_type_key(a, prefix, types, out);
                    }
                    out.push('>');
                }
            }
            Type::Handle(name, kind) => {
                out.push_str(&format!("H:{kind:?}:"));
                out.push_str(strip(name, prefix));
            }
            Type::Function(params, ret) => {
                out.push_str("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_type_key(p, prefix, types, out);
                }
                out.push_str(")->");
                write_type_key(ret, prefix, types, out);
            }
            _ => out.push_str(&ty.display(types)),
        }
    }

    let mut hash = Sha256::new();
    hash.field("class", strip(class_name, pkg_prefix).as_bytes());
    let mut buf = String::new();
    write_type_key(head, pkg_prefix, types, &mut buf);
    hash.field("head", buf.as_bytes());
    for extra in extra_args {
        buf.clear();
        write_type_key(extra, pkg_prefix, types, &mut buf);
        hash.field("extra", buf.as_bytes());
    }
    let digest = hash.finalize();
    let hex = crate::cache::hex_encode(&digest[..8]);
    format!("$inst_{hex}.{method}")
}

/// Hidden package-level runtime requirements preserved in `TzapiArchive::package_build_flags`.
pub const PKG_FLAG_DOMAIN: u16 = 1 << 0;
pub const PKG_FLAG_ALLOC_COUNTER: u16 = 1 << 1;
pub const PKG_FLAG_SPAWNS: u16 = 1 << 2;

/// Verified ownership, effect, capability, and symbol metadata for one precompiled monomorphic
/// public function whose body was stripped from the `.tzapi` stub source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrecompiledFnMeta {
    /// Module name relative to the package (e.g. `"Vault"`).
    pub module: String,
    /// Function name (e.g. `"open"`).
    pub name: String,
    /// Emitted LLVM symbol name without leading `@` (e.g. `"tz.fn.Vault.open"`).
    pub symbol: String,
    pub(crate) ownership_saved: SavedDeclOwnership,
    pub(crate) ownership_effective: EffectiveOwnershipSummary,
    /// Packed `EffectSet` (low 16 bits) + incomplete flags (bits 16..20).
    pub effect_summary: u32,
    /// Bitset of parameters (`0..64`) invoked as callbacks by this function (`Summary::calls_params`).
    pub effect_param_calls: u64,
    /// Raw `CapabilitySet` bitmask.
    pub capabilities: u16,
    /// Whether the compiled body transitively calls an untrusted `extern` declaration (`W1010`).
    pub has_untrusted_extern: bool,
}

/// A verified `.tzapi` closed-source package interface archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TzapiArchive {
    pub api_sha256: [u8; 32],
    /// `"any"` when the package has no target-conditional `[sources]` or `@cfg`, else `TargetProfile::cache_key()`.
    pub target_key: String,
    pub package_build_flags: u16,
    /// `Tsuzuri.toml` and public stub sources by `/`-separated path (LF line endings).
    pub files: BTreeMap<String, String>,
    /// Precompiled monomorphic public functions sorted strictly ascending by `(module, name)`.
    pub functions: Vec<PrecompiledFnMeta>,
    /// Public `@opaque` records/unions sorted strictly ascending by `(module, name)`.
    pub opaque_types: Vec<OpaqueTypeLayout>,
    /// Sorted, deduplicated `@link("lib")` system libraries needed by the package's `.tzmod` (including stripped private externs).
    pub link_libraries: Vec<String>,
    /// Sorted, deduplicated `@link(framework = "Name")` macOS frameworks needed by the package's `.tzmod`.
    pub link_frameworks: Vec<String>,
}

type Refusal = (DiagnosticKind, String);

fn invalid(detail: impl Into<String>) -> Refusal {
    (DiagnosticKind::TzapiInvalid, detail.into())
}

fn too_large(detail: impl Into<String>) -> Refusal {
    (DiagnosticKind::TzapiTooLarge, detail.into())
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        let slice = self.bytes.get(self.position..end)?;
        self.position = end;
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

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn digest(&mut self) -> Option<[u8; 32]> {
        self.take(32)?.try_into().ok()
    }

    fn string(&mut self, max_len: usize) -> Result<String, Refusal> {
        let len =
            self.u32()
                .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))? as usize;
        if len == 0 || len > max_len {
            return Err(invalid(format!(
                "string length {len} is out of range (1..={max_len})"
            )));
        }
        let slice = self
            .take(len)
            .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))?;
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| invalid("metadata string is not valid UTF-8"))
    }

    fn opt_bool_vec(&mut self) -> Result<Option<Vec<bool>>, Refusal> {
        let tag = self
            .u8()
            .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))?;
        match tag {
            0 => Ok(None),
            1 => {
                let len = self
                    .u32()
                    .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))?
                    as usize;
                if len > MAX_ABI_FIELDS {
                    return Err(too_large("boolean mask exceeds metadata limit"));
                }
                let mut out = Vec::with_capacity(len);
                for _ in 0..len {
                    out.push(
                        self.bool()
                            .ok_or_else(|| invalid("invalid boolean byte in .tzapi metadata"))?,
                    );
                }
                Ok(Some(out))
            }
            _ => Err(invalid("invalid option tag in .tzapi metadata")),
        }
    }

    fn usize_vec(&mut self) -> Result<Vec<usize>, Refusal> {
        let len =
            self.u32()
                .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))? as usize;
        if len > MAX_ABI_FIELDS {
            return Err(too_large("index list exceeds metadata limit"));
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let value = self
                .u32()
                .ok_or_else(|| invalid("unexpected end of .tzapi metadata"))?
                as usize;
            out.push(value);
        }
        Ok(out)
    }

    fn usize_set(&mut self) -> Result<BTreeSet<usize>, Refusal> {
        Ok(self.usize_vec()?.into_iter().collect())
    }
}

fn push_string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn push_opt_bool_vec(out: &mut Vec<u8>, values: &Option<Vec<bool>>) {
    match values {
        None => out.push(0),
        Some(list) => {
            out.push(1);
            out.extend_from_slice(&(list.len() as u32).to_le_bytes());
            for &b in list {
                out.push(u8::from(b));
            }
        }
    }
}

fn push_usize_iter(out: &mut Vec<u8>, len: usize, iter: impl Iterator<Item = usize>) {
    out.extend_from_slice(&(len as u32).to_le_bytes());
    for value in iter {
        out.extend_from_slice(&(value as u32).to_le_bytes());
    }
}

fn encode_abi_type(ty: &OpaqueAbiType, out: &mut Vec<u8>, depth: usize) -> Result<(), Refusal> {
    if depth > MAX_ABI_DEPTH {
        return Err(too_large("opaque ABI type nesting exceeds limit"));
    }
    match ty {
        OpaqueAbiType::Bool => out.push(0),
        OpaqueAbiType::I8 => out.push(1),
        OpaqueAbiType::I16 => out.push(2),
        OpaqueAbiType::I32 => out.push(3),
        OpaqueAbiType::I64 => out.push(4),
        OpaqueAbiType::I128 => out.push(5),
        OpaqueAbiType::F16 => out.push(6),
        OpaqueAbiType::F32 => out.push(7),
        OpaqueAbiType::F64 => out.push(8),
        OpaqueAbiType::F128 => out.push(9),
        OpaqueAbiType::Ptr => out.push(10),
        OpaqueAbiType::TzString => out.push(11),
        OpaqueAbiType::TzUtf8String => out.push(12),
        OpaqueAbiType::TzArray => out.push(13),
        OpaqueAbiType::TzList => out.push(14),
        OpaqueAbiType::TzVec => out.push(15),
        OpaqueAbiType::TzClosure => out.push(16),
        OpaqueAbiType::TzDyn => out.push(17),
        OpaqueAbiType::FixedArray(inner, len) => {
            out.push(18);
            out.extend_from_slice(&len.to_le_bytes());
            encode_abi_type(inner, out, depth + 1)?;
        }
        OpaqueAbiType::Struct(fields) => {
            if fields.len() > MAX_ABI_FIELDS {
                return Err(too_large("opaque ABI struct exceeds field limit"));
            }
            out.push(19);
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for field in fields {
                encode_abi_type(field, out, depth + 1)?;
            }
        }
        OpaqueAbiType::PackedStruct(fields) => {
            if fields.len() > MAX_ABI_FIELDS {
                return Err(too_large("opaque ABI struct exceeds field limit"));
            }
            out.push(20);
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for field in fields {
                encode_abi_type(field, out, depth + 1)?;
            }
        }
        OpaqueAbiType::Vector(inner, lanes) => {
            out.push(21);
            out.extend_from_slice(&lanes.to_le_bytes());
            encode_abi_type(inner, out, depth + 1)?;
        }
    }
    Ok(())
}

fn decode_abi_type(reader: &mut Reader<'_>, depth: usize) -> Result<OpaqueAbiType, Refusal> {
    if depth > MAX_ABI_DEPTH {
        return Err(too_large("opaque ABI type nesting exceeds limit"));
    }
    let tag = reader
        .u8()
        .ok_or_else(|| invalid("unexpected end of opaque ABI type"))?;
    Ok(match tag {
        0 => OpaqueAbiType::Bool,
        1 => OpaqueAbiType::I8,
        2 => OpaqueAbiType::I16,
        3 => OpaqueAbiType::I32,
        4 => OpaqueAbiType::I64,
        5 => OpaqueAbiType::I128,
        6 => OpaqueAbiType::F16,
        7 => OpaqueAbiType::F32,
        8 => OpaqueAbiType::F64,
        9 => OpaqueAbiType::F128,
        10 => OpaqueAbiType::Ptr,
        11 => OpaqueAbiType::TzString,
        12 => OpaqueAbiType::TzUtf8String,
        13 => OpaqueAbiType::TzArray,
        14 => OpaqueAbiType::TzList,
        15 => OpaqueAbiType::TzVec,
        16 => OpaqueAbiType::TzClosure,
        17 => OpaqueAbiType::TzDyn,
        18 => {
            let len = reader
                .u64()
                .ok_or_else(|| invalid("truncated fixed array length in opaque ABI type"))?;
            let inner = decode_abi_type(reader, depth + 1)?;
            OpaqueAbiType::FixedArray(Box::new(inner), len)
        }
        19 | 20 => {
            let count = reader
                .u32()
                .ok_or_else(|| invalid("truncated struct field count in opaque ABI type"))?
                as usize;
            if count > MAX_ABI_FIELDS {
                return Err(too_large("opaque ABI struct exceeds field limit"));
            }
            let mut fields = Vec::with_capacity(count);
            for _ in 0..count {
                fields.push(decode_abi_type(reader, depth + 1)?);
            }
            if tag == 19 {
                OpaqueAbiType::Struct(fields)
            } else {
                OpaqueAbiType::PackedStruct(fields)
            }
        }
        21 => {
            let lanes = reader
                .u32()
                .ok_or_else(|| invalid("truncated vector lane count in opaque ABI type"))?;
            let inner = decode_abi_type(reader, depth + 1)?;
            OpaqueAbiType::Vector(Box::new(inner), lanes)
        }
        other => {
            return Err(invalid(format!("unknown opaque ABI type tag {other}")));
        }
    })
}

fn encode_fn_meta(meta: &PrecompiledFnMeta, out: &mut Vec<u8>) {
    push_string(out, &meta.module);
    push_string(out, &meta.name);
    push_string(out, &meta.symbol);
    let saved = &meta.ownership_saved;
    let flags: u8 = u8::from(saved.closed)
        | (u8::from(saved.lending_facts) << 1)
        | (u8::from(saved.lending_reads) << 2)
        | (u8::from(saved.lending_opaque) << 3)
        | (u8::from(saved.revoked) << 4);
    out.push(flags);
    push_opt_bool_vec(out, &saved.retained);
    push_opt_bool_vec(out, &saved.share_returns);
    push_opt_bool_vec(out, &saved.direct_share_returns);
    push_opt_bool_vec(out, &saved.contents_returns);
    push_usize_iter(
        out,
        saved.serial_callbacks.len(),
        saved.serial_callbacks.iter().copied(),
    );
    let n = &saved.neutral;
    let neutral_bits: u16 = u16::from(n.is_user_drop)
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
    out.extend_from_slice(&neutral_bits.to_le_bytes());

    let eff = &meta.ownership_effective;
    let eff_flags: u8 = u8::from(eff.closed_return)
        | (u8::from(eff.store_facts.top) << 1)
        | (u8::from(eff.store_facts.drop_environments) << 2);
    out.push(eff_flags);
    push_usize_iter(
        out,
        eff.retained_params.len(),
        eff.retained_params.iter().copied(),
    );
    out.extend_from_slice(&(eff.store_facts.stores.len() as u32).to_le_bytes());
    for &(from, part, to) in &eff.store_facts.stores {
        out.extend_from_slice(&(from as u32).to_le_bytes());
        out.push(match part {
            Part::Value => 0,
            Part::Contents => 1,
        });
        out.extend_from_slice(&(to as u32).to_le_bytes());
    }
    push_usize_iter(
        out,
        eff.required_copy_params.len(),
        eff.required_copy_params.iter().copied(),
    );
    push_usize_iter(
        out,
        eff.inferred_copy_params.len(),
        eff.inferred_copy_params.iter().copied(),
    );
    out.extend_from_slice(&meta.effect_summary.to_le_bytes());
    out.extend_from_slice(&meta.effect_param_calls.to_le_bytes());
    out.extend_from_slice(&meta.capabilities.to_le_bytes());
    out.push(u8::from(meta.has_untrusted_extern));
}

fn decode_fn_meta(reader: &mut Reader<'_>) -> Result<PrecompiledFnMeta, Refusal> {
    let module = reader.string(MAX_NAME_BYTES)?;
    let name = reader.string(MAX_NAME_BYTES)?;
    let symbol = reader.string(MAX_NAME_BYTES)?;
    let flags = reader
        .u8()
        .ok_or_else(|| invalid("truncated ownership flags in .tzapi"))?;
    if flags & !0x1f != 0 {
        return Err(invalid("unknown ownership flag bits in .tzapi"));
    }
    let retained = reader.opt_bool_vec()?;
    let share_returns = reader.opt_bool_vec()?;
    let direct_share_returns = reader.opt_bool_vec()?;
    let contents_returns = reader.opt_bool_vec()?;
    let serial_callbacks = reader.usize_vec()?;
    let neutral_bits = reader
        .u16()
        .ok_or_else(|| invalid("truncated neutrality bits in .tzapi"))?;
    if neutral_bits & !0x0fff != 0 {
        return Err(invalid("unknown neutrality flag bits in .tzapi"));
    }
    let ownership_saved = SavedDeclOwnership {
        closed: (flags & (1 << 0)) != 0,
        retained,
        lending_facts: (flags & (1 << 1)) != 0,
        lending_reads: (flags & (1 << 2)) != 0,
        lending_opaque: (flags & (1 << 3)) != 0,
        revoked: (flags & (1 << 4)) != 0,
        share_returns,
        direct_share_returns,
        contents_returns,
        serial_callbacks,
        neutral: FnFactNeutral {
            is_user_drop: (neutral_bits & (1 << 0)) != 0,
            owned_body: (neutral_bits & (1 << 1)) != 0,
            retention_applies_result: (neutral_bits & (1 << 2)) != 0,
            calls_read_through: (neutral_bits & (1 << 3)) != 0,
            lends_mutable_false: (neutral_bits & (1 << 4)) != 0,
            lends_mutable_true: (neutral_bits & (1 << 5)) != 0,
            opaque_direct: (neutral_bits & (1 << 6)) != 0,
            opaque_environment: (neutral_bits & (1 << 7)) != 0,
            opaque_has_callees: (neutral_bits & (1 << 8)) != 0,
            has_closure_targets: (neutral_bits & (1 << 9)) != 0,
            params_neutral: (neutral_bits & (1 << 10)) != 0,
            has_loan_seed_or_retention_call: (neutral_bits & (1 << 11)) != 0,
        },
    };

    let eff_flags = reader
        .u8()
        .ok_or_else(|| invalid("truncated effective ownership flags in .tzapi"))?;
    if eff_flags & !0x07 != 0 {
        return Err(invalid("unknown effective ownership flag bits in .tzapi"));
    }
    let retained_params = reader.usize_set()?;
    let store_count = reader
        .u32()
        .ok_or_else(|| invalid("truncated store edge count in .tzapi"))?
        as usize;
    if store_count > MAX_ABI_FIELDS {
        return Err(too_large("store edge list exceeds metadata limit"));
    }
    let mut stores = BTreeSet::new();
    for _ in 0..store_count {
        let from = reader
            .u32()
            .ok_or_else(|| invalid("truncated store edge in .tzapi"))? as usize;
        let part = match reader
            .u8()
            .ok_or_else(|| invalid("truncated store part in .tzapi"))?
        {
            0 => Part::Value,
            1 => Part::Contents,
            other => return Err(invalid(format!("unknown store part {other} in .tzapi"))),
        };
        let to = reader
            .u32()
            .ok_or_else(|| invalid("truncated store edge in .tzapi"))? as usize;
        stores.insert((from, part, to));
    }
    let required_copy_params = reader.usize_set()?;
    let inferred_copy_params = reader.usize_set()?;
    let ownership_effective = EffectiveOwnershipSummary {
        closed_return: (eff_flags & (1 << 0)) != 0,
        retained_params,
        store_facts: EffectiveStoreSummary {
            stores,
            top: (eff_flags & (1 << 1)) != 0,
            drop_environments: (eff_flags & (1 << 2)) != 0,
        },
        required_copy_params,
        inferred_copy_params,
    };

    let effect_summary = reader
        .u32()
        .ok_or_else(|| invalid("truncated effect summary in .tzapi"))?;
    let effect_param_calls = reader
        .u64()
        .ok_or_else(|| invalid("truncated effect_param_calls in .tzapi"))?;
    let capabilities = reader
        .u16()
        .ok_or_else(|| invalid("truncated capabilities bitmask in .tzapi"))?;
    let has_untrusted_extern = reader
        .bool()
        .ok_or_else(|| invalid("invalid untrusted_extern flag in .tzapi"))?;
    Ok(PrecompiledFnMeta {
        module,
        name,
        symbol,
        ownership_saved,
        ownership_effective,
        effect_summary,
        effect_param_calls,
        capabilities,
        has_untrusted_extern,
    })
}

fn encode_opaque_layout(layout: &OpaqueTypeLayout, out: &mut Vec<u8>) -> Result<(), Refusal> {
    push_string(out, &layout.module);
    push_string(out, &layout.name);
    let flags: u16 = u16::from(layout.is_union)
        | (u16::from(layout.is_copy) << 1)
        | (u16::from(layout.is_send) << 2)
        | (u16::from(layout.is_sync) << 3)
        | (u16::from(layout.must_consume) << 4)
        | (u16::from(layout.user_drop) << 5)
        | (u16::from(layout.holds_user_drop) << 6)
        | (u16::from(layout.carries_loans) << 7)
        | (u16::from(layout.carries_loans_no_owned_fn) << 8)
        | (u16::from(layout.reaches_unproven_fn) << 9)
        | (u16::from(layout.is_frozen) << 10);
    out.extend_from_slice(&flags.to_le_bytes());
    match &layout.abi_repr {
        OpaqueAbiRepr::Struct(fields) => {
            if fields.len() > MAX_ABI_FIELDS {
                return Err(too_large("opaque type ABI field list exceeds limit"));
            }
            out.push(0);
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for field in fields {
                encode_abi_type(field, out, 0)?;
            }
        }
        OpaqueAbiRepr::Direct(ty) => {
            out.push(1);
            encode_abi_type(ty, out, 0)?;
        }
    }
    match &layout.drop_symbol {
        None => out.push(0),
        Some(symbol) => {
            out.push(1);
            push_string(out, symbol);
        }
    }
    match &layout.clone_symbol {
        None => out.push(0),
        Some(symbol) => {
            out.push(1);
            push_string(out, symbol);
        }
    }
    out.extend_from_slice(&layout.drop_capabilities.to_le_bytes());
    out.push(u8::from(layout.drop_untrusted_extern));
    out.extend_from_slice(&layout.drop_effects.to_le_bytes());
    Ok(())
}

fn decode_opaque_layout(reader: &mut Reader<'_>) -> Result<OpaqueTypeLayout, Refusal> {
    let module = reader.string(MAX_NAME_BYTES)?;
    let name = reader.string(MAX_NAME_BYTES)?;
    let flags = reader
        .u16()
        .ok_or_else(|| invalid("truncated opaque type flags in .tzapi"))?;
    if flags & !0x07ff != 0 {
        return Err(invalid("unknown opaque type flag bits in .tzapi"));
    }
    let repr_tag = reader
        .u8()
        .ok_or_else(|| invalid("truncated opaque ABI repr tag in .tzapi"))?;
    let abi_repr = match repr_tag {
        0 => {
            let count = reader
                .u32()
                .ok_or_else(|| invalid("truncated opaque ABI field count in .tzapi"))?
                as usize;
            if count > MAX_ABI_FIELDS {
                return Err(too_large("opaque ABI field count exceeds limit"));
            }
            let mut fields = Vec::with_capacity(count);
            for _ in 0..count {
                fields.push(decode_abi_type(reader, 0)?);
            }
            OpaqueAbiRepr::Struct(fields)
        }
        1 => OpaqueAbiRepr::Direct(decode_abi_type(reader, 0)?),
        other => {
            return Err(invalid(format!(
                "unknown opaque ABI representation tag {other}"
            )));
        }
    };
    let drop_symbol = match reader
        .u8()
        .ok_or_else(|| invalid("truncated opaque drop_symbol tag in .tzapi"))?
    {
        0 => None,
        1 => Some(reader.string(MAX_NAME_BYTES)?),
        other => {
            return Err(invalid(format!(
                "invalid opaque drop_symbol option tag {other}"
            )));
        }
    };
    let clone_symbol = match reader
        .u8()
        .ok_or_else(|| invalid("truncated opaque clone_symbol tag in .tzapi"))?
    {
        0 => None,
        1 => Some(reader.string(MAX_NAME_BYTES)?),
        other => {
            return Err(invalid(format!(
                "invalid opaque clone_symbol option tag {other}"
            )));
        }
    };
    let drop_capabilities = reader
        .u16()
        .ok_or_else(|| invalid("truncated opaque drop_capabilities in .tzapi"))?;
    let drop_untrusted_extern = reader
        .bool()
        .ok_or_else(|| invalid("invalid opaque drop_untrusted_extern flag in .tzapi"))?;
    let drop_effects = reader
        .u32()
        .ok_or_else(|| invalid("truncated opaque drop_effects in .tzapi"))?;
    Ok(OpaqueTypeLayout {
        module,
        name,
        is_union: (flags & (1 << 0)) != 0,
        is_copy: (flags & (1 << 1)) != 0,
        is_send: (flags & (1 << 2)) != 0,
        is_sync: (flags & (1 << 3)) != 0,
        must_consume: (flags & (1 << 4)) != 0,
        user_drop: (flags & (1 << 5)) != 0,
        holds_user_drop: (flags & (1 << 6)) != 0,
        carries_loans: (flags & (1 << 7)) != 0,
        carries_loans_no_owned_fn: (flags & (1 << 8)) != 0,
        reaches_unproven_fn: (flags & (1 << 9)) != 0,
        is_frozen: (flags & (1 << 10)) != 0,
        abi_repr,
        drop_symbol,
        clone_symbol,
        drop_capabilities,
        drop_untrusted_extern,
        drop_effects,
    })
}

fn validate_archive_structure(archive: &TzapiArchive) -> Result<(), Refusal> {
    if archive.target_key.is_empty() || archive.target_key.len() > MAX_TARGET_KEY_BYTES {
        return Err(invalid(format!(
            "target_key must be 1 to {MAX_TARGET_KEY_BYTES} bytes"
        )));
    }
    if archive.files.is_empty() || archive.files.len() > MAX_FILES {
        return Err(too_large(format!("a .tzapi holds 1 to {MAX_FILES} files")));
    }
    if !archive.files.contains_key(MANIFEST) {
        return Err(invalid("the .tzapi does not contain Tsuzuri.toml"));
    }
    for path in archive.files.keys() {
        if path.is_empty()
            || path.len() > MAX_PATH_BYTES
            || path.contains('\\')
            || path.contains("..")
        {
            return Err(invalid(format!(
                "invalid file path '{}' in .tzapi",
                path.escape_default()
            )));
        }
    }
    if archive.functions.len() > MAX_FUNCTIONS {
        return Err(too_large(format!(
            "a .tzapi holds at most {MAX_FUNCTIONS} function metadata entries"
        )));
    }
    let mut last_fn: Option<(&str, &str)> = None;
    for meta in &archive.functions {
        if meta.module.is_empty()
            || meta.module.len() > MAX_NAME_BYTES
            || meta.name.is_empty()
            || meta.name.len() > MAX_NAME_BYTES
            || meta.symbol.is_empty()
            || meta.symbol.len() > MAX_NAME_BYTES
        {
            return Err(invalid("function metadata names must be non-empty"));
        }
        let key = (meta.module.as_str(), meta.name.as_str());
        if let Some(prev) = last_fn
            && key <= prev
        {
            return Err(invalid(format!(
                "function '{}.{}' does not follow '{}.{}' in byte order",
                key.0, key.1, prev.0, prev.1
            )));
        }
        last_fn = Some(key);
    }
    if archive.opaque_types.len() > MAX_OPAQUE_TYPES {
        return Err(too_large(format!(
            "a .tzapi holds at most {MAX_OPAQUE_TYPES} opaque type entries"
        )));
    }
    let mut last_opaque: Option<(&str, &str)> = None;
    for layout in &archive.opaque_types {
        if layout.module.is_empty()
            || layout.module.len() > MAX_NAME_BYTES
            || layout.name.is_empty()
            || layout.name.len() > MAX_NAME_BYTES
        {
            return Err(invalid("opaque type metadata names must be non-empty"));
        }
        let key = (layout.module.as_str(), layout.name.as_str());
        if let Some(prev) = last_opaque
            && key <= prev
        {
            return Err(invalid(format!(
                "opaque type '{}.{}' does not follow '{}.{}' in byte order",
                key.0, key.1, prev.0, prev.1
            )));
        }
        last_opaque = Some(key);
    }
    let check_sorted_names = |list: &[String], label: &str| -> Result<(), Refusal> {
        if list.len() > MAX_ABI_FIELDS {
            return Err(too_large(format!("{label} exceeds metadata limit")));
        }
        let mut last: Option<&str> = None;
        for name in list {
            if name.is_empty() || name.len() > MAX_NAME_BYTES {
                return Err(invalid(format!("{label} entries must be non-empty")));
            }
            if let Some(prev) = last
                && name.as_str() <= prev
            {
                return Err(invalid(format!(
                    "{label} entry '{name}' does not follow '{prev}' in byte order"
                )));
            }
            last = Some(name.as_str());
        }
        Ok(())
    };
    check_sorted_names(&archive.link_libraries, "link_libraries")?;
    check_sorted_names(&archive.link_frameworks, "link_frameworks")?;
    Ok(())
}

impl TzapiArchive {
    /// Computes the deterministic `api_sha256` from the archive's target key, flags, files,
    /// precompiled function metadata, and opaque type layouts.
    pub fn compute_api_sha256(&self) -> Result<[u8; 32], Refusal> {
        validate_archive_structure(self)?;
        let mut body = Vec::new();
        encode_body(self, &mut body)?;
        let mut hash = Sha256::new();
        hash.field("tzapi-format", &FORMAT_VERSION.to_le_bytes());
        hash.field("tzapi-body", &body);
        Ok(hash.finalize())
    }

    /// Lowercase hex encoding of `api_sha256` (used for URL dependency verification and lockfile).
    pub fn content_sha256(&self) -> String {
        crate::cache::hex_encode(&self.api_sha256)
    }

    /// Looks up precompiled metadata for `(module, name)`.
    pub fn function_meta(&self, module: &str, name: &str) -> Option<&PrecompiledFnMeta> {
        self.functions
            .binary_search_by(|entry| {
                (entry.module.as_str(), entry.name.as_str()).cmp(&(module, name))
            })
            .ok()
            .map(|idx| &self.functions[idx])
    }

    /// Looks up opaque type layout metadata for `(module, name)`.
    pub fn opaque_layout(&self, module: &str, name: &str) -> Option<&OpaqueTypeLayout> {
        self.opaque_types
            .binary_search_by(|entry| {
                (entry.module.as_str(), entry.name.as_str()).cmp(&(module, name))
            })
            .ok()
            .map(|idx| &self.opaque_types[idx])
    }

    /// Encodes this archive into its self-verifying binary format (computing `api_sha256` if zero).
    pub fn encode(&self) -> Result<Vec<u8>, Diagnostic> {
        let map_err = |(kind, detail): Refusal| {
            Diagnostic::of(
                kind,
                format!("the package cannot be a .tzapi: {detail}"),
                Span::default(),
            )
        };
        validate_archive_structure(self).map_err(map_err)?;
        let mut body = Vec::new();
        encode_body(self, &mut body).map_err(map_err)?;
        let mut api_hash = Sha256::new();
        api_hash.field("tzapi-format", &FORMAT_VERSION.to_le_bytes());
        api_hash.field("tzapi-body", &body);
        let computed_api_sha256 = api_hash.finalize();
        if self.api_sha256 != [0; 32] && self.api_sha256 != computed_api_sha256 {
            return Err(map_err(invalid(
                "api_sha256 does not match the archive contents",
            )));
        }
        let total = MAGIC.len() + 4 + 32 + body.len() + CHECKSUM_BYTES;
        if total > MAX_ARCHIVE_BYTES {
            return Err(map_err(too_large(format!(
                "a .tzapi has at most {MAX_ARCHIVE_BYTES} bytes"
            ))));
        }
        let mut bytes = Vec::with_capacity(total);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&computed_api_sha256);
        bytes.extend_from_slice(&body);
        let mut archive_hash = Sha256::new();
        archive_hash.update(&bytes);
        bytes.extend_from_slice(&archive_hash.finalize());
        debug_assert_eq!(bytes.len(), total);
        Ok(bytes)
    }

    /// Verifies and decodes a `.tzapi` archive from `bytes`, reporting failures at `span`.
    pub fn decode(bytes: &[u8], span: Span) -> Result<Self, Diagnostic> {
        let refuse = |(kind, detail): Refusal| {
            let message = if kind == DiagnosticKind::TzapiTooLarge {
                format!("the .tzapi exceeds a limit of this compiler: {detail}")
            } else {
                format!(
                    "the .tzapi is not valid: {detail}; build it again with tsuzuri build --emit tzapi"
                )
            };
            Diagnostic::of(kind, message, span)
        };
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(refuse(too_large(format!(
                "a .tzapi has at most {MAX_ARCHIVE_BYTES} bytes"
            ))));
        }
        if bytes.len() < MIN_ARCHIVE_BYTES {
            return Err(refuse(invalid("the file is shorter than its header")));
        }
        if &bytes[..MAGIC.len()] != MAGIC {
            return Err(refuse(invalid(
                "the file does not start with the .tzapi magic",
            )));
        }
        let (signed_body, checksum) = bytes.split_at(bytes.len() - CHECKSUM_BYTES);
        let mut reader = Reader {
            bytes: signed_body,
            position: MAGIC.len(),
        };
        let truncated = || refuse(invalid("the header or table of contents is truncated"));
        let version = reader.u32().ok_or_else(truncated)?;
        if version != FORMAT_VERSION {
            return Err(refuse(invalid(format!(
                "format version {version} is not supported; this compiler reads version {FORMAT_VERSION}"
            ))));
        }
        let mut hash = Sha256::new();
        hash.update(signed_body);
        if hash.finalize() != checksum {
            return Err(Diagnostic::of(
                DiagnosticKind::TzapiChecksumMismatch,
                "the .tzapi does not match its archive SHA-256: the file is damaged or was changed; build it again with tsuzuri build --emit tzapi",
                span,
            ));
        }

        let api_sha256 = reader.digest().ok_or_else(truncated)?;
        let body_start = reader.position;
        let mut api_hash = Sha256::new();
        api_hash.field("tzapi-format", &FORMAT_VERSION.to_le_bytes());
        api_hash.field("tzapi-body", &signed_body[body_start..]);
        if api_hash.finalize() != api_sha256 {
            return Err(Diagnostic::of(
                DiagnosticKind::TzapiChecksumMismatch,
                "the .tzapi header api_sha256 does not match its contents; build it again with tsuzuri build --emit tzapi",
                span,
            ));
        }

        let target_key = reader.string(MAX_TARGET_KEY_BYTES).map_err(refuse)?;
        let package_build_flags = reader.u16().ok_or_else(truncated)?;

        let file_count = reader.u32().ok_or_else(truncated)? as usize;
        if file_count == 0 || file_count > MAX_FILES {
            return Err(refuse(too_large(format!(
                "a .tzapi holds 1 to {MAX_FILES} files"
            ))));
        }
        let mut toc = Vec::with_capacity(file_count);
        let mut last_path: Option<String> = None;
        for _ in 0..file_count {
            let path = reader.string(MAX_PATH_BYTES).map_err(refuse)?;
            if path.contains('\\') || path.contains("..") {
                return Err(refuse(invalid(format!(
                    "invalid file path '{}' in .tzapi",
                    path.escape_default()
                ))));
            }
            if let Some(prev) = &last_path
                && path <= *prev
            {
                return Err(refuse(invalid(format!(
                    "file '{}' does not follow '{}' in byte order",
                    path.escape_default(),
                    prev.escape_default()
                ))));
            }
            let offset = reader.u64().ok_or_else(truncated)?;
            let length = reader.u64().ok_or_else(truncated)?;
            last_path = Some(path.clone());
            toc.push((path, offset, length));
        }
        let payload_len = toc
            .last()
            .and_then(|(_, off, len)| off.checked_add(*len))
            .unwrap_or(0) as usize;
        let payload = reader.take(payload_len).ok_or_else(truncated)?;
        let mut files = BTreeMap::new();
        let mut cursor = 0u64;
        for (path, offset, length) in toc {
            let next = offset
                .checked_add(length)
                .filter(|next| offset == cursor && *next <= payload.len() as u64)
                .ok_or_else(|| {
                    refuse(invalid(format!(
                        "the payload of '{}' is not contiguous or exceeds the archive",
                        path.escape_default()
                    )))
                })?;
            let text = std::str::from_utf8(&payload[cursor as usize..next as usize])
                .map_err(|_| refuse(invalid(format!("file '{}' is not valid UTF-8", path))))?
                .to_owned();
            files.insert(path, text);
            cursor = next;
        }
        if !files.contains_key(MANIFEST) {
            return Err(refuse(invalid("the .tzapi does not contain Tsuzuri.toml")));
        }

        let fn_count = reader.u32().ok_or_else(truncated)? as usize;
        if fn_count > MAX_FUNCTIONS {
            return Err(refuse(too_large(format!(
                "a .tzapi holds at most {MAX_FUNCTIONS} function metadata entries"
            ))));
        }
        let mut functions: Vec<PrecompiledFnMeta> = Vec::with_capacity(fn_count);
        for _ in 0..fn_count {
            let meta = decode_fn_meta(&mut reader).map_err(refuse)?;
            if let Some(prev) = functions.last()
                && (meta.module.as_str(), meta.name.as_str())
                    <= (prev.module.as_str(), prev.name.as_str())
            {
                return Err(refuse(invalid(format!(
                    "function '{}.{}' does not follow '{}.{}' in byte order",
                    meta.module, meta.name, prev.module, prev.name
                ))));
            }
            functions.push(meta);
        }

        let opaque_count = reader.u32().ok_or_else(truncated)? as usize;
        if opaque_count > MAX_OPAQUE_TYPES {
            return Err(refuse(too_large(format!(
                "a .tzapi holds at most {MAX_OPAQUE_TYPES} opaque type entries"
            ))));
        }
        let mut opaque_types: Vec<OpaqueTypeLayout> = Vec::with_capacity(opaque_count);
        for _ in 0..opaque_count {
            let layout = decode_opaque_layout(&mut reader).map_err(refuse)?;
            if let Some(prev) = opaque_types.last()
                && (layout.module.as_str(), layout.name.as_str())
                    <= (prev.module.as_str(), prev.name.as_str())
            {
                return Err(refuse(invalid(format!(
                    "opaque type '{}.{}' does not follow '{}.{}' in byte order",
                    layout.module, layout.name, prev.module, prev.name
                ))));
            }
            opaque_types.push(layout);
        }

        let decode_sorted_names =
            |reader: &mut Reader<'_>, label: &str| -> Result<Vec<String>, Refusal> {
                let count = reader
                    .u32()
                    .ok_or_else(|| invalid(format!("truncated {label} count in .tzapi")))?
                    as usize;
                if count > MAX_ABI_FIELDS {
                    return Err(too_large(format!("{label} exceeds metadata limit")));
                }
                let mut list: Vec<String> = Vec::with_capacity(count);
                for _ in 0..count {
                    let name = reader.string(MAX_NAME_BYTES)?;
                    if name.is_empty() {
                        return Err(invalid(format!("empty entry in {label}")));
                    }
                    if let Some(prev) = list.last()
                        && name <= *prev
                    {
                        return Err(invalid(format!(
                            "{label} entry '{name}' does not follow '{prev}' in byte order"
                        )));
                    }
                    list.push(name);
                }
                Ok(list)
            };
        let link_libraries = decode_sorted_names(&mut reader, "link_libraries").map_err(refuse)?;
        let link_frameworks =
            decode_sorted_names(&mut reader, "link_frameworks").map_err(refuse)?;

        if reader.position != signed_body.len() {
            return Err(refuse(invalid("trailing bytes follow the .tzapi metadata")));
        }

        Ok(Self {
            api_sha256,
            target_key,
            package_build_flags,
            files,
            functions,
            opaque_types,
            link_libraries,
            link_frameworks,
        })
    }

    /// Reads and verifies the `.tzapi` regular file at `path`; failures are reported at `span`.
    pub fn read(path: &Path, span: Span) -> Result<Self, Diagnostic> {
        let (file, _) = crate::driver::open_regular_file(path, "read .tzapi", false).map_err(
            |mut diagnostic| {
                diagnostic.span = span;
                diagnostic
            },
        )?;
        let mut bytes = Vec::new();
        file.take(MAX_ARCHIVE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                let mut diagnostic = io_error("read .tzapi", path, error);
                diagnostic.span = span;
                diagnostic
            })?;
        Self::decode(&bytes, span)
    }
}

fn encode_body(archive: &TzapiArchive, out: &mut Vec<u8>) -> Result<(), Refusal> {
    push_string(out, &archive.target_key);
    out.extend_from_slice(&archive.package_build_flags.to_le_bytes());
    out.extend_from_slice(&(archive.files.len() as u32).to_le_bytes());
    let mut offset = 0u64;
    for (path, text) in &archive.files {
        push_string(out, path);
        out.extend_from_slice(&offset.to_le_bytes());
        let len = text.len() as u64;
        out.extend_from_slice(&len.to_le_bytes());
        offset = offset
            .checked_add(len)
            .ok_or_else(|| too_large("archive size overflows"))?;
    }
    for text in archive.files.values() {
        out.extend_from_slice(text.as_bytes());
    }
    out.extend_from_slice(&(archive.functions.len() as u32).to_le_bytes());
    for meta in &archive.functions {
        encode_fn_meta(meta, out);
    }
    out.extend_from_slice(&(archive.opaque_types.len() as u32).to_le_bytes());
    for layout in &archive.opaque_types {
        encode_opaque_layout(layout, out)?;
    }
    out.extend_from_slice(&(archive.link_libraries.len() as u32).to_le_bytes());
    for lib in &archive.link_libraries {
        push_string(out, lib);
    }
    out.extend_from_slice(&(archive.link_frameworks.len() as u32).to_le_bytes());
    for fw in &archive.link_frameworks {
        push_string(out, fw);
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// Building a `.tzapi` from an analyzed package
// ------------------------------------------------------------------------------------------------

/// Builds a [`TzapiArchive`] for the root package of `project` (which has already been analyzed
/// into `module`). Rejects public generic functions, `const def` functions, and `.tc` builder
/// functions that are not marked `@inlinable` with `E1011` (`TzapiRequiresInlinable`).
pub fn build_archive(
    project: &Project,
    module: &CheckedModule,
) -> Result<TzapiArchive, Diagnostic> {
    let (root_package, raw_files) =
        crate::tzlib::validate_and_collect_package_files(project, "--emit tzapi")?;
    let manifest_text = raw_files
        .get(MANIFEST)
        .expect("validate_and_collect_package_files includes Tsuzuri.toml")
        .replace("\r\n", "\n");
    let manifest_index = project
        .manifests
        .iter()
        .position(|file| {
            file.relative_path == Path::new(MANIFEST) && file.package.as_ref() == Some(root_package)
        })
        .unwrap_or(0);
    let manifest =
        crate::package::parse_manifest(&manifest_text, project.sources.len() + manifest_index)?;
    let root_namespace = project
        .packages
        .get(&root_package.root)
        .map(|scope| scope.namespace.as_str())
        .unwrap_or("");

    let mut has_target_specialization =
        !manifest.sources.targets.is_empty() || !manifest.sources.excludes.is_empty();
    let mut parsed_root_sources: Vec<(usize, String, String, Edition, Program)> = Vec::new();
    for (source_idx, source) in project.sources.iter().enumerate() {
        if source.origin != ModuleOrigin::User || source.package.as_ref() != Some(root_package) {
            continue;
        }
        let rel_path = source
            .relative_path
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mut program =
            crate::parser::parse_with_source_all(&source.text, source_idx, source.edition)
                .map_err(|mut errors| errors.remove(0))?;
        program.source_kind = source
            .relative_path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(|ext| match ext {
                "tz" => Some(SourceKind::Code),
                "tt" => Some(SourceKind::TypeClass),
                "tc" => Some(SourceKind::Computation),
                _ => None,
            });
        if !program.cfg_attributes.is_empty() {
            has_target_specialization = true;
            program.filter_cfg(project.target);
        }
        parsed_root_sources.push((
            source_idx,
            rel_path,
            source.name.clone(),
            source.edition,
            program,
        ));
    }

    // 1. Validate `@inlinable` requirement on public generic functions, `const def`, and `.tc`
    //    builders, and reject mixed `@inlinable` / non-`@inlinable` mutual recursion `and` blocks.
    for &(source_idx, _, _, _, ref program) in &parsed_root_sources {
        let is_computation = program.source_kind == Some(SourceKind::Computation);
        let starts = &program.declaration_starts;
        let decl_start_of =
            |pos: usize| -> usize { starts.iter().copied().rfind(|&p| p <= pos).unwrap_or(pos) };
        let mut group_inlinable: BTreeMap<usize, Vec<&FunctionDecl>> = BTreeMap::new();
        for function in &program.functions {
            group_inlinable
                .entry(decl_start_of(function.name.span.start))
                .or_default()
                .push(function);
            if function.visibility != Visibility::Public {
                continue;
            }
            let needs_inlinable = is_computation
                || function.constant
                || !function.type_parameters.is_empty()
                || !function.regions.is_empty()
                || !function.constraints.is_empty();
            if needs_inlinable && function.inlinable.is_none() {
                let reason = if is_computation {
                    "computation builder operation in a '.tc' file"
                } else if function.constant {
                    "public 'const def' function"
                } else {
                    "public generic or constrained function"
                };
                let mut span = function.name.span;
                span.source = Some(source_idx);
                return Err(Diagnostic::of(
                    DiagnosticKind::TzapiRequiresInlinable,
                    format!(
                        "{reason} '{}' must be marked '@inlinable' to be distributed in a .tzapi package",
                        function.name.text
                    ),
                    span,
                ));
            }
        }
        for members in group_inlinable.values() {
            if members.len() > 1
                && members.iter().any(|f| f.inlinable.is_some())
                && members
                    .iter()
                    .any(|f| f.visibility != Visibility::Public || f.inlinable.is_none())
            {
                let offending = members
                    .iter()
                    .find(|f| f.visibility != Visibility::Public || f.inlinable.is_none())
                    .unwrap();
                let mut span = offending.name.span;
                span.source = Some(source_idx);
                return Err(Diagnostic::of(
                    DiagnosticKind::TzapiRequiresInlinable,
                    format!(
                        "mutually recursive function '{}' in an '@inlinable' group must be public and marked '@inlinable' for .tzapi",
                        offending.name.text
                    ),
                    span,
                ));
            }
        }
    }

    // 2. Collect ownership, effect, and capability summaries for every monomorphic public function.
    let ownership_meta = crate::ownership::extract_function_ownership_meta(module);
    let effect_summaries = crate::check::effects::precompiled_summaries(module);
    let cap_sources = project.source_infos();
    let cap_summaries = crate::capabilities::function_capability_summaries(module, &cap_sources)?;

    // Map `(module_key, fn_name)` -> index in `module.functions` for root monomorphic functions.
    let mut fn_by_key: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (id, func) in module.functions.iter().enumerate() {
        if func.origin.module == ModuleOrigin::User
            && func.origin.provenance == Provenance::User
            && func.visibility == Visibility::Public
            && func.type_parameters.is_empty()
        {
            fn_by_key.insert((func.module.as_str(), func.name.as_str()), id);
        }
    }

    let qualify_module = |mod_name: &str| -> String {
        if root_namespace.is_empty() || mod_name.starts_with(&format!("{root_namespace}.")) {
            mod_name.to_owned()
        } else {
            format!("{root_namespace}.{mod_name}")
        }
    };

    let mut files = BTreeMap::from([(MANIFEST.to_owned(), manifest_text)]);
    let mut functions = Vec::new();
    let mut opaque_types = Vec::new();
    let types = module.types();

    // 3. Collect opaque type layouts for every public `@opaque` record/union of the root package.
    let mut opaque_names_by_module: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, _, mod_name, _, program) in &parsed_root_sources {
        let mut set = BTreeSet::new();
        for rec in &program.records {
            if rec.visibility == Visibility::Public && rec.opaque.is_some() {
                set.insert(rec.name.text.clone());
            }
        }
        for union in &program.unions {
            if union.visibility == Visibility::Public && union.opaque.is_some() {
                set.insert(union.name.text.clone());
            }
        }
        if !set.is_empty() {
            opaque_names_by_module.insert(mod_name.clone(), set);
        }
    }

    let target_key_str = project.target.cache_key();
    let target_wasm = matches!(target_key_str, "wasm32" | "wasm64");
    let target_memory64 = target_key_str == "wasm64";
    let compute_opaque_repr = |ty: &Type, has_spec: &mut bool| -> OpaqueAbiRepr {
        let repr = {
            let _scope = crate::llvm::target_scope_for(target_wasm, target_memory64);
            crate::llvm::opaque_abi_repr_of(ty, module)
        };
        if !*has_spec {
            let native_repr = {
                let _scope = crate::llvm::target_scope_for(false, false);
                crate::llvm::opaque_abi_repr_of(ty, module)
            };
            let wasm_repr = {
                let _scope = crate::llvm::target_scope_for(true, false);
                crate::llvm::opaque_abi_repr_of(ty, module)
            };
            if native_repr != wasm_repr {
                *has_spec = true;
            }
        }
        repr
    };

    let mut opaque_must_consume: BTreeMap<(String, String), bool> = BTreeMap::new();
    for (rec_id, rec) in module.records.iter().enumerate() {
        if rec.origin != ModuleOrigin::User || !rec.user_opaque {
            continue;
        }
        let Some((mod_name, short_name)) = rec.name.rsplit_once('.') else {
            continue;
        };
        if !opaque_names_by_module
            .get(mod_name)
            .is_some_and(|set| set.contains(short_name))
        {
            continue;
        }
        let ty = Type::Record(rec_id, Box::default());
        let is_copy = ty.is_copy(&types);
        let is_send = ty.can_send(&types);
        let is_sync = ty.can_sync(&types);
        let needs_drop = ty.needs_drop(&types);
        let must_consume = ty.is_must_consume(&types);
        let (drop_caps, drop_untrusted, drop_effects) =
            opaque_drop_summary(&ty, module, &cap_summaries, &effect_summaries);
        let abi_repr = compute_opaque_repr(&ty, &mut has_target_specialization);
        let qualified_dep_name = format!("{}.{short_name}", qualify_module(mod_name));
        opaque_must_consume.insert((mod_name.to_owned(), short_name.to_owned()), must_consume);
        opaque_types.push(OpaqueTypeLayout {
            module: mod_name.to_owned(),
            name: short_name.to_owned(),
            is_union: false,
            is_copy,
            is_send,
            is_sync,
            must_consume,
            user_drop: rec.user_drop,
            holds_user_drop: ty.holds_user_drop(&types),
            carries_loans: ty.carries_loans(&types),
            carries_loans_no_owned_fn: ty.carries_loans_beside_owned_functions(&types),
            reaches_unproven_fn: ty.reaches_unproven_function(&types),
            is_frozen: ty.is_frozen(&types),
            abi_repr,
            drop_symbol: needs_drop.then(|| format!("tz.opaque.drop.{qualified_dep_name}")),
            clone_symbol: (is_copy && needs_drop)
                .then(|| format!("tz.opaque.clone.{qualified_dep_name}")),
            drop_capabilities: drop_caps.bits(),
            drop_untrusted_extern: drop_untrusted,
            drop_effects,
        });
    }
    for (union_id, union) in module.unions.iter().enumerate() {
        if union.origin != ModuleOrigin::User || !union.user_opaque {
            continue;
        }
        let Some((mod_name, short_name)) = union.name.rsplit_once('.') else {
            continue;
        };
        if !opaque_names_by_module
            .get(mod_name)
            .is_some_and(|set| set.contains(short_name))
        {
            continue;
        }
        let ty = Type::Union(union_id, Box::default());
        let is_copy = ty.is_copy(&types);
        let is_send = ty.can_send(&types);
        let is_sync = ty.can_sync(&types);
        let needs_drop = ty.needs_drop(&types);
        let must_consume = ty.is_must_consume(&types);
        let (drop_caps, drop_untrusted, drop_effects) =
            opaque_drop_summary(&ty, module, &cap_summaries, &effect_summaries);
        let abi_repr = compute_opaque_repr(&ty, &mut has_target_specialization);
        let qualified_dep_name = format!("{}.{short_name}", qualify_module(mod_name));
        opaque_must_consume.insert((mod_name.to_owned(), short_name.to_owned()), must_consume);
        opaque_types.push(OpaqueTypeLayout {
            module: mod_name.to_owned(),
            name: short_name.to_owned(),
            is_union: true,
            is_copy,
            is_send,
            is_sync,
            must_consume,
            user_drop: union.user_drop,
            holds_user_drop: ty.holds_user_drop(&types),
            carries_loans: ty.carries_loans(&types),
            carries_loans_no_owned_fn: ty.carries_loans_beside_owned_functions(&types),
            reaches_unproven_fn: ty.reaches_unproven_function(&types),
            is_frozen: ty.is_frozen(&types),
            abi_repr,
            drop_symbol: needs_drop.then(|| format!("tz.opaque.drop.{qualified_dep_name}")),
            clone_symbol: (is_copy && needs_drop)
                .then(|| format!("tz.opaque.clone.{qualified_dep_name}")),
            drop_capabilities: drop_caps.bits(),
            drop_untrusted_extern: drop_untrusted,
            drop_effects,
        });
    }
    opaque_types.sort_by(|a, b| (&a.module, &a.name).cmp(&(&b.module, &b.name)));

    // 4. Generate sanitized public stub files and collect `PrecompiledFnMeta`.
    let mut kept_instance_modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for &(source_idx, ref rel_path, ref mod_name, edition, ref program) in &parsed_root_sources {
        let source_text = &project.sources[source_idx].text;
        let opaque_here = opaque_names_by_module.get(mod_name);
        let (stub, private_types_here) = render_public_stub(
            source_idx,
            program,
            source_text,
            mod_name,
            edition,
            module,
            &fn_by_key,
            opaque_here,
            &opaque_must_consume,
        )?;
        // Verify every generated `.tzapi` stub parses cleanly before encoding.
        crate::parser::parse_with_source(&stub, 0, edition).map_err(|mut err| {
            err.span.source = Some(source_idx);
            Diagnostic::of(
                DiagnosticKind::TzapiInvalid,
                format!(
                    "generated .tzapi stub for '{rel_path}' failed to parse: {}",
                    err.message
                ),
                err.span,
            )
        })?;
        files.insert(rel_path.clone(), stub);
        kept_instance_modules.insert(mod_name.clone(), private_types_here);

        for decl in &program.functions {
            if decl.visibility != Visibility::Public || decl.inlinable.is_some() {
                continue;
            }
            let Some(&fn_id) = fn_by_key.get(&(mod_name.as_str(), decl.name.text.as_str())) else {
                continue;
            };
            let (ownership_saved, ownership_effective) =
                ownership_meta.get(&fn_id).cloned().unwrap_or_else(|| {
                    (
                        SavedDeclOwnership::default_plain(),
                        EffectiveOwnershipSummary::default(),
                    )
                });
            let (caps, has_untrusted_extern) = cap_summaries
                .get(fn_id)
                .copied()
                .unwrap_or((crate::capabilities::CapabilitySet::EMPTY, false));
            let (eff, eff_param_calls) = effect_summaries.get(fn_id).copied().unwrap_or((0, 0));
            let dep_mod = qualify_module(mod_name);
            functions.push(PrecompiledFnMeta {
                module: mod_name.clone(),
                name: decl.name.text.clone(),
                symbol: format!("tz.fn.{dep_mod}.{}", decl.name.text),
                ownership_saved,
                ownership_effective,
                effect_summary: eff,
                effect_param_calls: eff_param_calls,
                capabilities: caps.bits(),
                has_untrusted_extern,
            });
        }
    }
    // Export `PrecompiledFnMeta` for every public monomorphic type-class instance method (both
    // handwritten instances and derived instances on `@opaque` types).
    for (fn_id, func) in module.functions.iter().enumerate() {
        let Some(inst_key) = &func.tzapi_instance_key else {
            continue;
        };
        if func.origin.module != ModuleOrigin::User {
            continue;
        }
        let Some(private_types_here) = kept_instance_modules.get(&func.module) else {
            continue;
        };
        // Skip methods on private types or `@opaque` `Drop` instances (which use `tz.opaque.drop.*`).
        let opaque_here = opaque_names_by_module.get(&func.module);
        let touches_private = func
            .parameters
            .iter()
            .map(|p| &p.ty)
            .chain(std::iter::once(&func.signature.result))
            .any(|ty| {
                type_mentions_private_in_module(ty, &func.module, private_types_here, &types)
            });
        if touches_private {
            continue;
        }
        if func.origin.is_drop_method
            && func.parameters.first().is_some_and(|p| match &p.ty {
                Type::Record(rid, _) => {
                    types.records[*rid].user_opaque
                        && opaque_here.is_some_and(|set| {
                            let short = types.records[*rid]
                                .name
                                .rsplit('.')
                                .next()
                                .unwrap_or(&types.records[*rid].name);
                            set.contains(short)
                        })
                }
                Type::Union(uid, _) => {
                    types.unions[*uid].user_opaque
                        && opaque_here.is_some_and(|set| {
                            let short = types.unions[*uid]
                                .name
                                .rsplit('.')
                                .next()
                                .unwrap_or(&types.unions[*uid].name);
                            set.contains(short)
                        })
                }
                _ => false,
            })
        {
            continue;
        }
        let (ownership_saved, ownership_effective) =
            ownership_meta.get(&fn_id).cloned().unwrap_or_else(|| {
                (
                    SavedDeclOwnership::default_plain(),
                    EffectiveOwnershipSummary::default(),
                )
            });
        let (caps, has_untrusted_extern) = cap_summaries
            .get(fn_id)
            .copied()
            .unwrap_or((crate::capabilities::CapabilitySet::EMPTY, false));
        let (eff, eff_param_calls) = effect_summaries.get(fn_id).copied().unwrap_or((0, 0));
        let dep_mod = qualify_module(&func.module);
        if !functions
            .iter()
            .any(|existing| existing.module == func.module && existing.name == *inst_key)
        {
            functions.push(PrecompiledFnMeta {
                module: func.module.clone(),
                name: inst_key.clone(),
                symbol: format!("tz.fn.{dep_mod}.{inst_key}"),
                ownership_saved,
                ownership_effective,
                effect_summary: eff,
                effect_param_calls: eff_param_calls,
                capabilities: caps.bits(),
                has_untrusted_extern,
            });
        }
    }
    functions.sort_by(|a, b| (&a.module, &a.name).cmp(&(&b.module, &b.name)));

    let mut package_build_flags = 0u16;
    if crate::llvm::module_has_domain_calls(module) {
        package_build_flags |= PKG_FLAG_DOMAIN;
    }
    if crate::llvm::module_uses_alloc_counter(module) {
        package_build_flags |= PKG_FLAG_ALLOC_COUNTER;
    }
    if crate::llvm::spawns(module) {
        package_build_flags |= PKG_FLAG_SPAWNS;
    }

    let mut link_lib_set: BTreeSet<String> = BTreeSet::new();
    let mut link_fw_set: BTreeSet<String> = BTreeSet::new();
    for libs in module.link_libraries.values() {
        link_lib_set.extend(libs.iter().cloned());
    }
    for fws in module.link_frameworks.values() {
        link_fw_set.extend(fws.iter().cloned());
    }
    for dep in &module.tzapi_packages {
        link_lib_set.extend(dep.archive.link_libraries.iter().cloned());
        link_fw_set.extend(dep.archive.link_frameworks.iter().cloned());
    }

    let target_key = if has_target_specialization {
        project.target.cache_key().to_owned()
    } else {
        "any".to_owned()
    };
    let mut archive = TzapiArchive {
        api_sha256: [0; 32],
        target_key,
        package_build_flags,
        files,
        functions,
        opaque_types,
        link_libraries: link_lib_set.into_iter().collect(),
        link_frameworks: link_fw_set.into_iter().collect(),
    };
    archive.api_sha256 = archive.compute_api_sha256().map_err(|(kind, detail)| {
        Diagnostic::of(
            kind,
            format!("the package cannot be a .tzapi: {detail}"),
            Span::default(),
        )
    })?;
    Ok(archive)
}

/// Builds and encodes the `.tzapi` bytes for the root package of `project`.
pub fn package(project: &Project, module: &CheckedModule) -> Result<Vec<u8>, Diagnostic> {
    build_archive(project, module)?.encode()
}

/// Walks `ty` and every type stored inside it (not behind references or weak pointers) to compute
/// the union of destructor `(CapabilitySet, has_untrusted_extern, effect_bits)` summaries executed
/// when `ty` is dropped.
fn opaque_drop_summary(
    ty: &Type,
    module: &CheckedModule,
    cap_summaries: &[(crate::capabilities::CapabilitySet, bool)],
    effect_summaries: &[(u32, u64)],
) -> (crate::capabilities::CapabilitySet, bool, u32) {
    let mut visited = BTreeSet::new();
    let mut stack = vec![ty.clone()];
    let mut caps = crate::capabilities::CapabilitySet::EMPTY;
    let mut untrusted = false;
    let mut effects = 0u32;
    let user_drop_bit = crate::check::effects::user_drop_bit();
    let types = module.types();
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        if let Some(&drop_fn) = module.user_drops.get(&cur) {
            if let Some(&(c, u)) = cap_summaries.get(drop_fn) {
                caps = caps.union(c);
                untrusted |= u;
            }
            if let Some(&(eff_bits, _)) = effect_summaries.get(drop_fn) {
                effects |= eff_bits | user_drop_bit;
            } else {
                effects |= user_drop_bit;
            }
        }
        match &cur {
            Type::Reference(..)
            | Type::Function(..)
            | Type::Once(_)
            | Type::Shared(
                _,
                crate::check::SharedKind::RcWeak | crate::check::SharedKind::ArcWeak,
            ) => {}
            Type::Array(elem)
            | Type::List(elem)
            | Type::Vec(elem)
            | Type::FixedArray(elem, _)
            | Type::Shared(elem, _) => stack.push((**elem).clone()),
            Type::Tuple(elems) => stack.extend(elems.iter().cloned()),
            Type::Record(id, args) => {
                if let Some(layout) = &module.records[*id].opaque_layout {
                    caps = caps.union(crate::capabilities::CapabilitySet::from_bits(
                        layout.drop_capabilities,
                    ));
                    untrusted |= layout.drop_untrusted_extern;
                    effects |= layout.drop_effects;
                    if layout.user_drop || layout.holds_user_drop {
                        effects |= user_drop_bit;
                    }
                } else {
                    stack.extend(types.record_fields(*id, args));
                }
            }
            Type::Union(id, args) => {
                if let Some(layout) = &module.unions[*id].opaque_layout {
                    caps = caps.union(crate::capabilities::CapabilitySet::from_bits(
                        layout.drop_capabilities,
                    ));
                    untrusted |= layout.drop_untrusted_extern;
                    effects |= layout.drop_effects;
                    if layout.user_drop || layout.holds_user_drop {
                        effects |= user_drop_bit;
                    }
                } else {
                    stack.extend(types.union_payloads(*id, args).into_iter().flatten());
                }
            }
            _ => {}
        }
    }
    (caps, untrusted, effects)
}

fn type_mentions_private_in_module(
    ty: &Type,
    module_name: &str,
    private_types: &BTreeSet<String>,
    types: &TypeContext<'_>,
) -> bool {
    if private_types.is_empty() {
        return false;
    }
    let mut visited = BTreeSet::new();
    let mut stack = vec![ty.clone()];
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur.clone()) {
            continue;
        }
        match cur {
            Type::Record(id, args) => {
                if let Some((m, short)) = types.records[id].name.rsplit_once('.')
                    && m == module_name
                    && private_types.contains(short)
                {
                    return true;
                }
                stack.extend(args.iter().cloned());
            }
            Type::Union(id, args) => {
                if let Some((m, short)) = types.unions[id].name.rsplit_once('.')
                    && m == module_name
                    && private_types.contains(short)
                {
                    return true;
                }
                stack.extend(args.iter().cloned());
            }
            Type::Handle(ref name, _) => {
                if let Some((m, short)) = name.rsplit_once('.')
                    && m == module_name
                    && private_types.contains(short)
                {
                    return true;
                }
            }
            Type::Array(e)
            | Type::List(e)
            | Type::Vec(e)
            | Type::FixedArray(e, _)
            | Type::Shared(e, _)
            | Type::Reference(e, _) => stack.push(*e),
            Type::Tuple(es) => stack.extend(es),
            Type::Function(ps, r) => {
                stack.extend(ps.iter().cloned());
                stack.push(r.as_ref().clone());
            }
            _ => {}
        }
    }
    false
}

fn type_expr_mentions_any(ty: &TypeExpr, names: &BTreeSet<String>) -> bool {
    if names.is_empty() {
        return false;
    }
    match &ty.kind {
        TypeExprKind::Named(n) => names.contains(n),
        TypeExprKind::Apply(n, args) => {
            names.contains(&n.text) || args.iter().any(|a| type_expr_mentions_any(a, names))
        }
        TypeExprKind::Regions(inner, _)
        | TypeExprKind::Quantified(_, inner)
        | TypeExprKind::Array(inner)
        | TypeExprKind::ArrayView(inner)
        | TypeExprKind::List(inner)
        | TypeExprKind::Reference(inner, _)
        | TypeExprKind::Own(inner)
        | TypeExprKind::Mut(inner)
        | TypeExprKind::Pure(inner)
        | TypeExprKind::Io(inner) => type_expr_mentions_any(inner, names),
        TypeExprKind::FixedArray(e, l) => {
            type_expr_mentions_any(e, names) || type_expr_mentions_any(l, names)
        }
        TypeExprKind::Tuple(elems) => elems.iter().any(|e| type_expr_mentions_any(e, names)),
        TypeExprKind::AnonymousUnion(elems) => {
            elems.iter().any(|e| type_expr_mentions_any(e, names))
        }
        TypeExprKind::Function(params, result) => {
            params.iter().any(|p| type_expr_mentions_any(p, names))
                || type_expr_mentions_any(result, names)
        }
        TypeExprKind::Refined(refined) => type_expr_mentions_any(&refined.base, names),
        TypeExprKind::Dyn(_)
        | TypeExprKind::Variable(_)
        | TypeExprKind::Length(_)
        | TypeExprKind::ConstExpr(_) => false,
    }
}

fn type_expr_has_variables(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Variable(_) => true,
        TypeExprKind::Apply(_, args) => args.iter().any(type_expr_has_variables),
        TypeExprKind::Regions(inner, _)
        | TypeExprKind::Quantified(_, inner)
        | TypeExprKind::Array(inner)
        | TypeExprKind::ArrayView(inner)
        | TypeExprKind::List(inner)
        | TypeExprKind::Reference(inner, _)
        | TypeExprKind::Own(inner)
        | TypeExprKind::Mut(inner)
        | TypeExprKind::Pure(inner)
        | TypeExprKind::Io(inner) => type_expr_has_variables(inner),
        TypeExprKind::FixedArray(e, l) => type_expr_has_variables(e) || type_expr_has_variables(l),
        TypeExprKind::Tuple(elems) => elems.iter().any(type_expr_has_variables),
        TypeExprKind::AnonymousUnion(elems) => elems.iter().any(type_expr_has_variables),
        TypeExprKind::Function(params, result) => {
            params.iter().any(type_expr_has_variables) || type_expr_has_variables(result)
        }
        TypeExprKind::Refined(refined) => type_expr_has_variables(&refined.base),
        TypeExprKind::Named(_)
        | TypeExprKind::Dyn(_)
        | TypeExprKind::Length(_)
        | TypeExprKind::ConstExpr(_) => false,
    }
}

fn expr_mentions_private_or_opaque(
    expr: &Expr,
    private_names: &BTreeSet<String>,
    opaque_names: Option<&BTreeSet<String>>,
) -> Option<(String, Span)> {
    fn type_mentions_private(
        ty: &TypeExpr,
        private_names: &BTreeSet<String>,
        opaque_names: Option<&BTreeSet<String>>,
    ) -> Option<(String, Span)> {
        match &ty.kind {
            TypeExprKind::Named(name) if private_names.contains(name) => {
                Some((name.clone(), ty.span))
            }
            TypeExprKind::Apply(head, args) => {
                if private_names.contains(&head.text) {
                    return Some((head.text.clone(), head.span));
                }
                args.iter()
                    .find_map(|a| type_mentions_private(a, private_names, opaque_names))
            }
            TypeExprKind::Function(params, result) => params
                .iter()
                .find_map(|p| type_mentions_private(p, private_names, opaque_names))
                .or_else(|| type_mentions_private(result, private_names, opaque_names)),
            TypeExprKind::Tuple(elems) => elems
                .iter()
                .find_map(|e| type_mentions_private(e, private_names, opaque_names)),
            TypeExprKind::AnonymousUnion(elems) => elems
                .iter()
                .find_map(|e| type_mentions_private(e, private_names, opaque_names)),
            TypeExprKind::Reference(inner, _)
            | TypeExprKind::Own(inner)
            | TypeExprKind::Mut(inner)
            | TypeExprKind::Array(inner)
            | TypeExprKind::ArrayView(inner)
            | TypeExprKind::List(inner)
            | TypeExprKind::Pure(inner)
            | TypeExprKind::Io(inner)
            | TypeExprKind::Regions(inner, _)
            | TypeExprKind::Quantified(_, inner) => {
                type_mentions_private(inner, private_names, opaque_names)
            }
            TypeExprKind::FixedArray(inner, len) => {
                type_mentions_private(inner, private_names, opaque_names)
                    .or_else(|| type_mentions_private(len, private_names, opaque_names))
            }
            TypeExprKind::Refined(refined) => {
                type_mentions_private(&refined.base, private_names, opaque_names).or_else(|| {
                    expr_mentions_private_or_opaque(&refined.predicate, private_names, opaque_names)
                })
            }
            TypeExprKind::ConstExpr(expr) => {
                expr_mentions_private_or_opaque(expr, private_names, opaque_names)
            }
            _ => None,
        }
    }

    fn pattern_mentions_private_or_opaque(
        pat: &crate::syntax::Pattern,
        private_names: &BTreeSet<String>,
        opaque_names: Option<&BTreeSet<String>>,
    ) -> Option<(String, Span)> {
        use crate::syntax::PatternKind;
        match &pat.kind {
            PatternKind::Wildcard | PatternKind::Literal(_) => None,
            PatternKind::Binding(ident) => {
                if private_names.contains(&ident.text) {
                    Some((ident.text.clone(), ident.span))
                } else if let Some((head, _)) = ident.text.split_once('.')
                    && opaque_names.is_some_and(|set| set.contains(head))
                {
                    Some((ident.text.clone(), ident.span))
                } else {
                    None
                }
            }
            PatternKind::Apply(ident, pats) => {
                if private_names.contains(&ident.text)
                    || ident
                        .text
                        .split_once('.')
                        .is_some_and(|(head, _)| opaque_names.is_some_and(|set| set.contains(head)))
                {
                    return Some((ident.text.clone(), ident.span));
                }
                pats.iter().find_map(|p| {
                    pattern_mentions_private_or_opaque(p, private_names, opaque_names)
                })
            }
            PatternKind::Record(Some(ident), fields) => {
                if private_names.contains(&ident.text)
                    || opaque_names.is_some_and(|set| set.contains(&ident.text))
                {
                    return Some((ident.text.clone(), ident.span));
                }
                fields.iter().find_map(|f| {
                    pattern_mentions_private_or_opaque(&f.pattern, private_names, opaque_names)
                })
            }
            PatternKind::Record(None, fields) => fields.iter().find_map(|f| {
                pattern_mentions_private_or_opaque(&f.pattern, private_names, opaque_names)
            }),
            PatternKind::Tuple(pats) | PatternKind::Array(pats) | PatternKind::List(pats) => pats
                .iter()
                .find_map(|p| pattern_mentions_private_or_opaque(p, private_names, opaque_names)),
            PatternKind::ArrayRest(rest) => {
                rest.prefix.iter().chain(&rest.suffix).find_map(|p| {
                    pattern_mentions_private_or_opaque(p, private_names, opaque_names)
                })
            }
            PatternKind::Cons(a, b) | PatternKind::Or(a, b) | PatternKind::And(a, b) => {
                pattern_mentions_private_or_opaque(a, private_names, opaque_names)
                    .or_else(|| pattern_mentions_private_or_opaque(b, private_names, opaque_names))
            }
            PatternKind::As(inner, _) => {
                pattern_mentions_private_or_opaque(inner, private_names, opaque_names)
            }
            PatternKind::Annotated(inner, ty) => {
                type_mentions_private(ty, private_names, opaque_names).or_else(|| {
                    pattern_mentions_private_or_opaque(inner, private_names, opaque_names)
                })
            }
            PatternKind::TypeTest(ty, _, _) => {
                type_mentions_private(ty, private_names, opaque_names)
            }
            PatternKind::Argument(_, alt) => alt
                .as_deref()
                .and_then(|p| pattern_mentions_private_or_opaque(p, private_names, opaque_names)),
        }
    }

    fn comp_block_mentions_private_or_opaque(
        block: &crate::syntax::ComputationBlock,
        private_names: &BTreeSet<String>,
        opaque_names: Option<&BTreeSet<String>>,
    ) -> Option<(String, Span)> {
        use crate::syntax::ComputationStatementKind as K;
        for stmt in &block.statements {
            let hit = match &stmt.kind {
                K::Let(binding, _) => binding
                    .annotation
                    .as_ref()
                    .and_then(|ty| type_mentions_private(ty, private_names, opaque_names))
                    .or_else(|| {
                        binding.pattern.as_deref().and_then(|(pat, _)| {
                            pattern_mentions_private_or_opaque(pat, private_names, opaque_names)
                        })
                    }),
                K::LetAnd(bindings) => bindings.iter().find_map(|binding| {
                    binding
                        .annotation
                        .as_ref()
                        .and_then(|ty| type_mentions_private(ty, private_names, opaque_names))
                        .or_else(|| {
                            binding.pattern.as_deref().and_then(|(pat, _)| {
                                pattern_mentions_private_or_opaque(pat, private_names, opaque_names)
                            })
                        })
                }),
                K::Match(_, arms) => arms.iter().find_map(|arm| {
                    pattern_mentions_private_or_opaque(&arm.pattern, private_names, opaque_names)
                        .or_else(|| {
                            comp_block_mentions_private_or_opaque(
                                &arm.body,
                                private_names,
                                opaque_names,
                            )
                        })
                }),
                K::If(_, then_b, else_b) => {
                    comp_block_mentions_private_or_opaque(then_b, private_names, opaque_names)
                        .or_else(|| {
                            else_b.as_ref().and_then(|b| {
                                comp_block_mentions_private_or_opaque(
                                    b,
                                    private_names,
                                    opaque_names,
                                )
                            })
                        })
                }
                K::IfLet(if_let) => {
                    pattern_mentions_private_or_opaque(&if_let.pattern, private_names, opaque_names)
                        .or_else(|| {
                            comp_block_mentions_private_or_opaque(
                                &if_let.then_branch,
                                private_names,
                                opaque_names,
                            )
                        })
                        .or_else(|| {
                            if_let.else_branch.as_ref().and_then(|b| {
                                comp_block_mentions_private_or_opaque(
                                    b,
                                    private_names,
                                    opaque_names,
                                )
                            })
                        })
                }
                K::For(pat, _, body) => {
                    pattern_mentions_private_or_opaque(pat, private_names, opaque_names).or_else(
                        || comp_block_mentions_private_or_opaque(body, private_names, opaque_names),
                    )
                }
                K::While(_, body) => {
                    comp_block_mentions_private_or_opaque(body, private_names, opaque_names)
                }
                K::WhileLet(wl) => {
                    pattern_mentions_private_or_opaque(&wl.pattern, private_names, opaque_names)
                        .or_else(|| {
                            comp_block_mentions_private_or_opaque(
                                &wl.body,
                                private_names,
                                opaque_names,
                            )
                        })
                }
                K::Do(_) | K::Operation(_, _) | K::Expression(_) => None,
            };
            if hit.is_some() {
                return hit;
            }
        }
        None
    }

    let mut found: Option<(String, Span)> = None;
    expr.visit(&mut |cur| {
        if found.is_some() {
            return;
        }
        match &cur.kind {
            ExprKind::Name(ident) | ExprKind::QualifiedFunction(ident) => {
                if private_names.contains(&ident.text) {
                    found = Some((ident.text.clone(), ident.span));
                } else if let Some((head, _)) = ident.text.split_once('.')
                    && opaque_names.is_some_and(|set| set.contains(head))
                {
                    found = Some((ident.text.clone(), ident.span));
                }
            }
            ExprKind::TypeFunction(ty_ident, _) => {
                if private_names.contains(&ty_ident.text)
                    || opaque_names.is_some_and(|set| set.contains(&ty_ident.text))
                {
                    found = Some((ty_ident.text.clone(), ty_ident.span));
                }
            }
            ExprKind::Record { name, .. }
                if private_names.contains(&name.text)
                    || opaque_names.is_some_and(|set| set.contains(&name.text)) =>
            {
                found = Some((name.text.clone(), name.span));
            }
            ExprKind::Cast(_, ty) => {
                found = type_mentions_private(ty, private_names, opaque_names);
            }
            ExprKind::NewArray(ty, _, _) | ExprKind::NewList(ty, _, _) => {
                found = type_mentions_private(ty, private_names, opaque_names);
            }
            ExprKind::TypeApply(_, args) => {
                found = args
                    .iter()
                    .find_map(|ty| type_mentions_private(ty, private_names, opaque_names));
            }
            ExprKind::Block { bindings, .. } => {
                found = bindings.iter().find_map(|b| {
                    b.annotation
                        .as_ref()
                        .and_then(|ty| type_mentions_private(ty, private_names, opaque_names))
                        .or_else(|| {
                            b.pattern.as_deref().and_then(|(pat, _)| {
                                pattern_mentions_private_or_opaque(pat, private_names, opaque_names)
                            })
                        })
                });
            }
            ExprKind::ArenaCyclic(cyclic) => {
                found = cyclic.bindings.iter().find_map(|(_, ty, _)| {
                    ty.as_ref()
                        .and_then(|t| type_mentions_private(t, private_names, opaque_names))
                });
            }
            ExprKind::Match { arms, .. } => {
                found = arms.iter().find_map(|arm| {
                    pattern_mentions_private_or_opaque(&arm.pattern, private_names, opaque_names)
                });
            }
            ExprKind::Try(tried) => {
                found = tried.arms.iter().find_map(|arm| {
                    pattern_mentions_private_or_opaque(&arm.pattern, private_names, opaque_names)
                });
            }
            ExprKind::IfLet(if_let) => {
                found = pattern_mentions_private_or_opaque(
                    &if_let.pattern,
                    private_names,
                    opaque_names,
                );
            }
            ExprKind::WhileLet(while_let) => {
                found = pattern_mentions_private_or_opaque(
                    &while_let.pattern,
                    private_names,
                    opaque_names,
                );
            }
            ExprKind::For { pattern, .. } => {
                found = pattern_mentions_private_or_opaque(pattern, private_names, opaque_names);
            }
            ExprKind::Computation(_, block) => {
                found = comp_block_mentions_private_or_opaque(block, private_names, opaque_names);
            }
            _ => {}
        }
    });
    found
}

fn render_monomorphic_instance_stub(instance: &InstanceDecl) -> String {
    let mut out = String::new();
    out.push_str("instance ");
    out.push_str(&instance.class.text);
    out.push('<');
    out.push_str(&crate::docgen::type_text(&instance.ty));
    for extra in &instance.extra_args {
        out.push_str(", ");
        out.push_str(&crate::docgen::type_text(extra));
    }
    out.push_str("> {\n");
    for method in &instance.methods {
        if matches!(method.name.text.as_str(), "__order" | "__display_into") {
            continue;
        }
        out.push_str("    fn ");
        out.push_str(&method.name.text);
        for (idx, (param, _)) in method.parameters.iter().enumerate() {
            out.push(' ');
            if param.provenance == Provenance::Generated {
                out.push_str(&format!("p{idx}"));
            } else {
                out.push_str(&param.text);
            }
        }
        out.push_str(" = unreachable ()\n");
    }
    out.push('}');
    out
}

fn render_derived_opaque_instance_stub(class: DeriveClass, type_name: &str) -> String {
    let methods: &[(&str, &str)] = match class {
        DeriveClass::Eq => &[("eq", " a b"), ("ne", " a b")],
        DeriveClass::Ord => &[
            ("lt", " a b"),
            ("le", " a b"),
            ("gt", " a b"),
            ("ge", " a b"),
        ],
        DeriveClass::Display => &[("display", " x")],
        DeriveClass::Hash => &[("hash", " x")],
        DeriveClass::Default => &[("default", "")],
        DeriveClass::Encode => &[("encode", " x"), ("encode_into", " x out")],
        DeriveClass::Decode => &[("decode", " x"), ("decode_from", " bytes reader")],
        DeriveClass::Arbitrary => &[("arbitrary", "")],
    };
    let mut out = format!("instance {}<{type_name}> {{\n", class.name());
    for &(name, params) in methods {
        out.push_str(&format!("    fn {name}{params} = unreachable ()\n"));
    }
    out.push('}');
    out
}

/// Renders the sanitized public stub source of one parsed module for `.tzapi`.
///
/// Strips all `private` declarations, `test`, `bench`, entry expressions, non-`@inlinable`
/// function bodies, and `@opaque` type fields/variants while keeping `///` doc comments,
/// resolved type signatures, contracts, public non-opaque types, public instances, and
/// `@inlinable` bodies.
#[allow(clippy::too_many_arguments)]
fn render_public_stub(
    source_idx: usize,
    program: &Program,
    source_text: &str,
    module_name: &str,
    edition: Edition,
    checked: &CheckedModule,
    fn_by_key: &BTreeMap<(&str, &str), usize>,
    opaque_here: Option<&BTreeSet<String>>,
    opaque_must_consume: &BTreeMap<(String, String), bool>,
) -> Result<(String, BTreeSet<String>), Diagnostic> {
    let mut out = String::new();
    let starts = &program.declaration_starts;
    let decl_start_of = |token_start: usize| -> usize {
        starts
            .iter()
            .copied()
            .rfind(|&pos| pos <= token_start)
            .unwrap_or(token_start)
    };
    let slice_at = |decl_start: usize| -> &str {
        let decl_end = starts
            .iter()
            .copied()
            .find(|&pos| pos > decl_start)
            .unwrap_or(source_text.len());
        source_text.get(decl_start..decl_end).unwrap_or("").trim()
    };
    let slice_decl = |token_start: usize| -> &str { slice_at(decl_start_of(token_start)) };

    let mut private_types: BTreeSet<String> = BTreeSet::new();
    let mut private_names: BTreeSet<String> = BTreeSet::new();
    for rec in &program.records {
        if rec.visibility == Visibility::Private {
            private_types.insert(rec.name.text.clone());
            private_names.insert(rec.name.text.clone());
        }
    }
    for union in &program.unions {
        if union.visibility == Visibility::Private {
            private_types.insert(union.name.text.clone());
            private_names.insert(union.name.text.clone());
        }
    }
    for alias in &program.type_aliases {
        if alias.visibility == Visibility::Private {
            private_types.insert(alias.name.text.clone());
            private_names.insert(alias.name.text.clone());
        }
    }
    for et in &program.extern_types {
        if et.visibility == Visibility::Private {
            private_types.insert(et.name.text.clone());
            private_names.insert(et.name.text.clone());
        }
    }
    for func in &program.functions {
        if func.visibility == Visibility::Private {
            private_names.insert(func.name.text.clone());
        }
    }
    for constant in &program.constants {
        if constant.visibility == Visibility::Private {
            private_names.insert(constant.name.text.clone());
        }
    }
    for ext in &program.externs {
        if ext.visibility == Visibility::Private {
            private_names.insert(ext.name.text.clone());
        }
    }

    if let Some(ns) = &program.namespace {
        out.push_str(&format!("namespace {}\n\n", ns.path.text));
    }
    for u in &program.usings {
        out.push_str(&format!("using {}\n", u.path.text));
    }
    if !program.usings.is_empty() {
        out.push('\n');
    }
    for alias in &program.aliases {
        out.push_str(&format!("@alias {}\n", alias.text));
    }
    if !program.aliases.is_empty() {
        out.push('\n');
    }

    // Collect items keyed by `(decl_start, sub_order)` to preserve deterministic source order
    // while deduplicating shared `declaration_starts` slices (e.g., separate `def` / `fn` or `and` groups).
    let mut items: BTreeMap<(usize, usize), String> = BTreeMap::new();

    for alias in &program.type_aliases {
        if alias.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(alias.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for constant in &program.constants {
        if constant.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(constant.name.span.start);
        if expr_mentions_private_or_opaque(&constant.value, &private_names, opaque_here).is_none() {
            items.insert((start, 0), slice_at(start).to_owned());
        } else {
            let evaluated = checked.functions.iter().find(|f| {
                f.origin.module == ModuleOrigin::User
                    && f.module == module_name
                    && f.name == constant.name.text
                    && f.parameters.is_empty()
            });
            let Some(rendered) = evaluated.and_then(|f| {
                render_const_typed_expr(&f.body, module_name, checked, &private_types, opaque_here)
            }) else {
                let mut span = constant.name.span;
                span.source = Some(source_idx);
                return Err(Diagnostic::of(
                    DiagnosticKind::TzapiRequiresInlinable,
                    format!(
                        "public const '{}' references a private or '@opaque' item whose evaluated value cannot be exported in a .tzapi package; expose a function instead",
                        constant.name.text
                    ),
                    span,
                ));
            };
            let ty_str = evaluated
                .map(|f| format_resolved_type(&f.signature.result, module_name, checked))
                .unwrap_or_else(|| crate::docgen::type_text(&constant.ty));
            let mut stub = String::new();
            write_doc(&mut stub, constant.doc.as_ref());
            stub.push_str(&format!(
                "const {}: {ty_str} = {rendered}",
                constant.name.text
            ));
            items.insert((start, 0), stub);
        }
    }
    for ext in &program.externs {
        if ext.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(ext.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for et in &program.extern_types {
        if et.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(et.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for ei in &program.extern_interfaces {
        if ei.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(ei.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for ec in &program.extern_classes {
        if ec.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(ec.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for ep in &program.extern_protocols {
        if ep.visibility == Visibility::Private {
            continue;
        }
        let start = decl_start_of(ep.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for ecat in &program.extern_categories {
        let start = decl_start_of(ecat.class.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for class in &program.classes {
        for def in &class.defaults {
            if let Some((bad_name, mut span)) =
                expr_mentions_private_or_opaque(&def.body, &private_names, opaque_here)
            {
                span.source = Some(source_idx);
                return Err(Diagnostic::of(
                    DiagnosticKind::TzapiRequiresInlinable,
                    format!(
                        "class '{}' default method '{}' cannot reference private or '@opaque' item '{}' in a .tzapi package",
                        class.name.text, def.name.text, bad_name
                    ),
                    span,
                ));
            }
        }
        let start = decl_start_of(class.name.span.start);
        items.insert((start, 0), slice_at(start).to_owned());
    }
    for record in &program.records {
        if record.visibility == Visibility::Private
            || record.name.provenance == Provenance::Generated
        {
            continue;
        }
        let start = decl_start_of(record.name.span.start);
        if record.opaque.is_some() {
            let mut stub = String::new();
            write_doc(&mut stub, record.doc.as_ref());
            stub.push_str("@opaque\n");
            let effective_mc = record.must_consume.is_some()
                || opaque_must_consume
                    .get(&(module_name.to_owned(), record.name.text.clone()))
                    .copied()
                    .unwrap_or(false);
            if effective_mc {
                stub.push_str("@must_consume\n");
            }
            stub.push_str(&format!("record {} {{}}", record.name.text));
            items.insert((start, 0), stub);
            for (idx, &(derive_class, _)) in record.derives.iter().enumerate() {
                items.insert(
                    (start, idx + 1),
                    render_derived_opaque_instance_stub(derive_class, &record.name.text),
                );
            }
        } else {
            items.insert((start, 0), slice_at(start).to_owned());
        }
    }
    for union in &program.unions {
        if union.visibility == Visibility::Private || union.name.provenance == Provenance::Generated
        {
            continue;
        }
        let start = decl_start_of(union.name.span.start);
        if union.opaque.is_some() {
            let mut stub = String::new();
            write_doc(&mut stub, union.doc.as_ref());
            stub.push_str("@opaque\n");
            let effective_mc = union.must_consume.is_some()
                || opaque_must_consume
                    .get(&(module_name.to_owned(), union.name.text.clone()))
                    .copied()
                    .unwrap_or(false);
            if effective_mc {
                stub.push_str("@must_consume\n");
            }
            stub.push_str(&format!("union {} =", union.name.text));
            items.insert((start, 0), stub);
            for (idx, &(derive_class, _)) in union.derives.iter().enumerate() {
                items.insert(
                    (start, idx + 1),
                    render_derived_opaque_instance_stub(derive_class, &union.name.text),
                );
            }
        } else {
            items.insert((start, 0), slice_at(start).to_owned());
        }
    }
    for instance in &program.instances {
        // Omit instances targeting any private type of this module.
        if type_expr_mentions_any(&instance.ty, &private_types)
            || instance
                .extra_args
                .iter()
                .any(|arg| type_expr_mentions_any(arg, &private_types))
        {
            continue;
        }
        // Omit `Drop` instances on `@opaque` types (`tz.opaque.drop.*` + `OpaqueTypeLayout.user_drop`
        // and `drop_capabilities` handle them across the `.tzapi` boundary).
        let targets_opaque = opaque_here.is_some_and(
            |set| matches!(&instance.ty.kind, TypeExprKind::Named(name) if set.contains(name)),
        );
        if targets_opaque && instance.class.text == "Drop" {
            continue;
        }
        let start = decl_start_of(instance.class.span.start);
        let is_generic = type_expr_has_variables(&instance.ty)
            || instance.extra_args.iter().any(type_expr_has_variables);
        if is_generic {
            // Generic instances must remain in `.tzapi` source for consumer specialization, so
            // they cannot depend on stripped `private` declarations or `@opaque` internals.
            for method in &instance.methods {
                if let Some((bad_name, mut span)) =
                    expr_mentions_private_or_opaque(&method.body, &private_names, opaque_here)
                {
                    span.source = Some(source_idx);
                    return Err(Diagnostic::of(
                        DiagnosticKind::TzapiRequiresInlinable,
                        format!(
                            "generic instance '{}<{}>' method '{}' cannot reference private or '@opaque' item '{}' in a .tzapi package",
                            instance.class.text,
                            crate::docgen::type_text(&instance.ty),
                            method.name.text,
                            bad_name
                        ),
                        span,
                    ));
                }
            }
            items.insert((start, 0), slice_decl(instance.class.span.start).to_owned());
        } else {
            // Public monomorphic instances (on opaque or non-opaque types) export stub methods
            // backed by precompiled `.tzmod` symbols without exposing implementation bodies.
            items.insert((start, 0), render_monomorphic_instance_stub(instance));
        }
    }
    for function in &program.functions {
        if function.visibility == Visibility::Private {
            continue;
        }
        if let Some(inlinable_span) = function.inlinable {
            // Separate-signature syntax (`@inlinable def f :: T` + `fn f x = ...`) produces two
            // `declaration_starts` entries; include both (deduplicated for inline `def ... =`).
            let sig_start = decl_start_of(inlinable_span.start);
            let def_start = decl_start_of(function.name.span.start);
            items.insert((sig_start, 0), slice_at(sig_start).to_owned());
            if def_start != sig_start {
                items.insert((def_start, 0), slice_at(def_start).to_owned());
            }
        } else {
            for clause in &function.contracts {
                if let Some((bad_name, mut span)) =
                    expr_mentions_private_or_opaque(&clause.condition, &private_names, opaque_here)
                {
                    span.source = Some(source_idx);
                    return Err(Diagnostic::of(
                        DiagnosticKind::TzapiRequiresInlinable,
                        format!(
                            "contract on public function '{}' cannot reference private or '@opaque' item '{}' in a .tzapi package",
                            function.name.text, bad_name
                        ),
                        span,
                    ));
                }
            }
            let checked_fn = fn_by_key
                .get(&(module_name, function.name.text.as_str()))
                .map(|&id| &checked.functions[id]);
            let stub = render_precompiled_fn_stub(
                program,
                function,
                checked_fn,
                module_name,
                edition,
                checked,
            );
            let start = decl_start_of(function.name.span.start);
            items.insert((start, 0), stub);
        }
    }

    for text in items.into_values() {
        if !text.is_empty() {
            out.push_str(&text.replace("\r\n", "\n"));
            out.push_str("\n\n");
        }
    }
    Ok((out, private_types))
}

fn write_doc(out: &mut String, doc: Option<&Documentation>) {
    let Some(doc) = doc else {
        return;
    };
    for line in doc.text.lines() {
        if line.is_empty() {
            out.push_str("///\n");
        } else {
            out.push_str("/// ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn render_precompiled_fn_stub(
    program: &Program,
    decl: &FunctionDecl,
    checked_fn: Option<&CheckedFunction>,
    module_name: &str,
    edition: Edition,
    checked: &CheckedModule,
) -> String {
    let mut out = String::new();
    write_doc(&mut out, decl.doc.as_ref());
    for attr in &program.effect_attributes {
        if attr.function.text == decl.name.text {
            out.push('@');
            out.push_str(attr.kind.name());
            out.push('\n');
        }
    }
    if decl.exported {
        out.push_str("export ");
    }
    match decl.purity {
        FnPurity::Pure => out.push_str("pure "),
        FnPurity::Io => out.push_str("io "),
        FnPurity::Normal => {}
    }
    out.push_str("def ");
    out.push_str(&decl.name.text);
    out.push_str(" :: ");

    let types = checked.types();
    let is_zero_arg = checked_fn
        .map(|cf| cf.parameters.is_empty())
        .unwrap_or_else(|| decl.parameters.is_empty());
    if let Some(cf) = checked_fn {
        let borrows_default = edition.borrows_parameters() || decl.purity == FnPurity::Pure;
        for (i, param) in cf.parameters.iter().enumerate() {
            if i > 0 {
                out.push_str(" -> ");
            }
            let needs_own = borrows_default
                && cf.read_by_default.get(i).copied() == Some(false)
                && param.ty.needs_drop(&types)
                && !matches!(param.ty, Type::Reference(..));
            if needs_own {
                out.push_str("own ");
            }
            out.push_str(&format_resolved_type(&param.ty, module_name, checked));
        }
        if !cf.parameters.is_empty() {
            out.push_str(" -> ");
        }
        out.push_str(&format_resolved_type(
            &cf.signature.result,
            module_name,
            checked,
        ));
    } else {
        for (i, param) in decl.parameters.iter().enumerate() {
            if i > 0 {
                out.push_str(" -> ");
            }
            out.push_str(&crate::docgen::type_text(&param.ty));
        }
        if !decl.parameters.is_empty() {
            out.push_str(" -> ");
        }
        out.push_str(&crate::docgen::type_text(&decl.result));
    }

    if is_zero_arg {
        out.push_str(&format!("\nfn {} =\n", decl.name.text));
    } else {
        out.push_str(" = \\");
        if decl.parameters.len() == 1
            && checked_fn
                .and_then(|cf| cf.parameters.first())
                .is_some_and(|p| p.ty == Type::Unit)
            && decl.parameters[0].name.provenance == Provenance::Generated
        {
            out.push_str("()");
        } else {
            for (i, param) in decl.parameters.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                if param.name.provenance == Provenance::Generated || param.name.text == "_" {
                    out.push_str(&format!("_p{i}"));
                } else {
                    out.push_str(&param.name.text);
                }
            }
        }
        out.push_str(" ->\n");
    }
    for clause in &decl.contracts {
        out.push_str("    @");
        out.push_str(clause.kind.name());
        out.push(' ');
        if let Some(binder) = &clause.binder {
            out.push('\\');
            out.push_str(&binder.text);
            out.push_str(" -> ");
        }
        out.push_str(&clause.text);
        out.push('\n');
    }
    out.push_str("    unreachable ()");
    out
}

/// Formats a resolved [`Type`] as valid Tsuzuri source syntax relative to `current_module`.
fn format_resolved_type(ty: &Type, current_module: &str, checked: &CheckedModule) -> String {
    let qualify = |full: &str| -> String {
        if let Some((mod_name, short)) = full.rsplit_once('.') {
            if mod_name == current_module {
                return short.to_owned();
            }
            if mod_name.rsplit('.').next() == Some(short) {
                return mod_name.replace('.', "::");
            }
            return format!("{}.{short}", mod_name.replace('.', "::"));
        }
        full.to_owned()
    };
    match ty {
        Type::Integer(bits, signed) => {
            if *signed {
                format!("i{bits}")
            } else {
                format!("i{bits}u")
            }
        }
        Type::Binary(bits) => format!("f{bits}"),
        Type::Decimal(bits) => format!("d{bits}"),
        Type::Rational(bits) => format!("r{bits}"),
        Type::FixedPoint(bits, scale) => {
            let scale_str = format_resolved_type(scale, current_module, checked);
            if *bits == 64 {
                if scale_str == "2" {
                    "fix64".to_owned()
                } else {
                    format!("fix64<{scale_str}>")
                }
            } else if scale_str == "4" {
                "fix128".to_owned()
            } else {
                format!("fix128<{scale_str}>")
            }
        }
        Type::Bool => "bool".to_owned(),
        Type::Char => "char".to_owned(),
        Type::Utf8Char => "utf8char".to_owned(),
        Type::Unit => "unit".to_owned(),
        Type::String => "string".to_owned(),
        Type::Utf8String => "utf8string".to_owned(),
        Type::Array(elem) => format!("[{}]", format_resolved_type(elem, current_module, checked)),
        Type::List(elem) => format!(
            "[|{}|]",
            format_resolved_type(elem, current_module, checked)
        ),
        Type::Vec(elem) => format!(
            "Vec<{}>",
            format_resolved_type(elem, current_module, checked)
        ),
        Type::FixedArray(elem, len) => format!(
            "[{}; {}]",
            format_resolved_type(elem, current_module, checked),
            format_resolved_type(len, current_module, checked)
        ),
        Type::Length(n) => n.to_string(),
        Type::Tuple(elems) => format!(
            "({})",
            elems
                .iter()
                .map(|e| format_resolved_type(e, current_module, checked))
                .collect::<Vec<_>>()
                .join(" * ")
        ),
        Type::Record(id, args) => {
            let name = qualify(&checked.records[*id].name);
            if args.is_empty() {
                name
            } else {
                let rendered = args
                    .iter()
                    .map(|a| format_resolved_type(a, current_module, checked))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{name}<{rendered}>")
            }
        }
        Type::Union(id, args) => {
            let name = qualify(&checked.unions[*id].name);
            if args.is_empty() {
                name
            } else {
                let rendered = args
                    .iter()
                    .map(|a| format_resolved_type(a, current_module, checked))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{name}<{rendered}>")
            }
        }
        Type::Reference(inner, mutable) => {
            if let Some(elem) = ty.slice_element() {
                let kw = if *mutable { "ref mut" } else { "ref" };
                format!(
                    "{kw} [{}]",
                    format_resolved_type(elem, current_module, checked)
                )
            } else if *mutable {
                format!(
                    "ref mut {}",
                    format_resolved_type(inner, current_module, checked)
                )
            } else {
                format!(
                    "ref {}",
                    format_resolved_type(inner, current_module, checked)
                )
            }
        }
        Type::Function(params, ret) => {
            let ps = if params.is_empty() {
                "fn()".to_owned()
            } else {
                params
                    .iter()
                    .map(|p| format_resolved_type(p, current_module, checked))
                    .collect::<Vec<_>>()
                    .join(" -> ")
            };
            format!(
                "({ps} -> {})",
                format_resolved_type(ret, current_module, checked)
            )
        }
        _ => ty.display(&checked.types()),
    }
}

/// Renders an evaluated constant `TypedExpr` into self-contained Tsuzuri literal syntax without
/// referencing stripped `private` or `@opaque` declarations (R2-#9).
fn render_const_typed_expr(
    expr: &crate::check::TypedExpr,
    current_module: &str,
    checked: &CheckedModule,
    private_types: &BTreeSet<String>,
    opaque_here: Option<&BTreeSet<String>>,
) -> Option<String> {
    use crate::check::TypedExprKind;
    let qualify = |full: &str| -> String {
        if let Some((mod_name, short)) = full.rsplit_once('.') {
            if mod_name == current_module {
                return short.to_owned();
            }
            if mod_name.rsplit('.').next() == Some(short) {
                return mod_name.replace('.', "::");
            }
            return format!("{}.{short}", mod_name.replace('.', "::"));
        }
        full.to_owned()
    };
    let is_hidden_type = |full: &str| -> bool {
        if let Some((m, short)) = full.rsplit_once('.')
            && m == current_module
            && (private_types.contains(short) || opaque_here.is_some_and(|set| set.contains(short)))
        {
            return true;
        }
        false
    };
    match &expr.kind {
        TypedExprKind::Int(v) => match &expr.ty {
            Type::Integer(bits, signed) => {
                if *signed {
                    let max_pos = 1u128 << (*bits - 1);
                    if *v >= max_pos {
                        let neg = if *bits == 128 {
                            (*v as i128).to_string()
                        } else {
                            let mask = (1u128 << *bits) - 1;
                            let mag = ((!v).wrapping_add(1)) & mask;
                            format!("-{mag}")
                        };
                        Some(format!("{neg}i{bits}"))
                    } else {
                        Some(format!("{v}i{bits}"))
                    }
                } else {
                    Some(format!("{v}i{bits}u"))
                }
            }
            Type::Char => char::from_u32(*v as u32).map(|c| format!("'{}'", c.escape_default())),
            Type::Utf8Char => {
                char::from_u32(*v as u32).map(|c| format!("u8'{}'", c.escape_default()))
            }
            _ => Some(v.to_string()),
        },
        TypedExprKind::Float(s) => match &expr.ty {
            Type::Binary(bits) => Some(format!("{s}f{bits}")),
            Type::Decimal(bits) => Some(format!("{s}d{bits}")),
            _ => Some(s.clone()),
        },
        TypedExprKind::Bool(b) => Some(b.to_string()),
        TypedExprKind::Unit => Some("()".to_owned()),
        TypedExprKind::String(lit) => match lit {
            crate::syntax::StringLiteral::Utf8(s) => Some(format!("u8\"{}\"", s.escape_default())),
            crate::syntax::StringLiteral::Utf16(units) => {
                let s = String::from_utf16(units).ok()?;
                Some(format!("\"{}\"", s.escape_default()))
            }
        },
        TypedExprKind::ByteString(bytes) => {
            let mut out = String::from("\"");
            for &b in bytes.iter() {
                if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("\\x{b:02x}"));
                }
            }
            out.push_str("\"B");
            Some(out)
        }
        TypedExprKind::Unary(crate::syntax::UnaryOp::Negate, inner) => {
            let inner_s = render_const_typed_expr(
                inner,
                current_module,
                checked,
                private_types,
                opaque_here,
            )?;
            Some(format!("(-{inner_s})"))
        }
        TypedExprKind::Tuple(elems) => {
            let mut parts = Vec::with_capacity(elems.len());
            for elem in elems {
                parts.push(render_const_typed_expr(
                    elem,
                    current_module,
                    checked,
                    private_types,
                    opaque_here,
                )?);
            }
            Some(format!("({})", parts.join(", ")))
        }
        TypedExprKind::Array(elems) => {
            let mut parts = Vec::with_capacity(elems.len());
            for elem in elems {
                parts.push(render_const_typed_expr(
                    elem,
                    current_module,
                    checked,
                    private_types,
                    opaque_here,
                )?);
            }
            Some(format!("[{}]", parts.join(", ")))
        }
        TypedExprKind::List(elems) => {
            let mut parts = Vec::with_capacity(elems.len());
            for elem in elems {
                parts.push(render_const_typed_expr(
                    elem,
                    current_module,
                    checked,
                    private_types,
                    opaque_here,
                )?);
            }
            Some(format!("[|{}|]", parts.join(", ")))
        }
        TypedExprKind::Record(fields) => {
            let Type::Record(rec_id, _) = &expr.ty else {
                return None;
            };
            let rec = &checked.records[*rec_id];
            if rec.visibility == Visibility::Private
                || rec.is_layout_opaque()
                || is_hidden_type(&rec.name)
            {
                return None;
            }
            let mut parts = Vec::with_capacity(fields.len());
            for (field_idx, val) in fields {
                let (field_name, _) = rec.fields.get(*field_idx)?;
                let rendered_val = render_const_typed_expr(
                    val,
                    current_module,
                    checked,
                    private_types,
                    opaque_here,
                )?;
                parts.push(format!("{field_name}: {rendered_val}"));
            }
            Some(format!("{} {{ {} }}", qualify(&rec.name), parts.join(", ")))
        }
        TypedExprKind::Construct {
            union_id,
            case_id,
            payload,
        } => {
            let union = &checked.unions[*union_id];
            if union.visibility == Visibility::Private
                || union.is_layout_opaque()
                || is_hidden_type(&union.name)
            {
                return None;
            }
            let (case_name, _) = union.cases.get(*case_id)?;
            let head = format!("{}.{case_name}", qualify(&union.name));
            if let Some(p) = payload {
                let p_str = render_const_typed_expr(
                    p,
                    current_module,
                    checked,
                    private_types,
                    opaque_here,
                )?;
                Some(format!("{head} ({p_str})"))
            } else {
                Some(head)
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_archive() -> TzapiArchive {
        let mut files = BTreeMap::new();
        files.insert(
            "Tsuzuri.toml".to_owned(),
            "[package]\nname = \"vault\"\nversion = \"1.0.0\"\n".to_owned(),
        );
        files.insert(
            "Vault.tz".to_owned(),
            "@opaque\nrecord Secret {}\n\ndef open :: i64 -> Secret = \\k ->\n    unreachable()\n"
                .to_owned(),
        );
        let mut archive = TzapiArchive {
            api_sha256: [0; 32],
            target_key: "any".to_owned(),
            package_build_flags: 0,
            files,
            functions: vec![PrecompiledFnMeta {
                module: "Vault".to_owned(),
                name: "open".to_owned(),
                symbol: "tz.fn.Vault.open".to_owned(),
                ownership_saved: SavedDeclOwnership {
                    closed: true,
                    retained: Some(vec![false]),
                    lending_facts: false,
                    lending_reads: false,
                    lending_opaque: false,
                    revoked: false,
                    share_returns: None,
                    direct_share_returns: None,
                    contents_returns: None,
                    serial_callbacks: vec![0],
                    neutral: FnFactNeutral {
                        is_user_drop: false,
                        owned_body: true,
                        retention_applies_result: false,
                        calls_read_through: false,
                        lends_mutable_false: false,
                        lends_mutable_true: false,
                        opaque_direct: false,
                        opaque_environment: false,
                        opaque_has_callees: false,
                        has_closure_targets: false,
                        params_neutral: true,
                        has_loan_seed_or_retention_call: false,
                    },
                },
                ownership_effective: EffectiveOwnershipSummary {
                    closed_return: true,
                    retained_params: BTreeSet::from([0]),
                    store_facts: EffectiveStoreSummary {
                        stores: BTreeSet::from([(0, Part::Value, 1)]),
                        top: false,
                        drop_environments: false,
                    },
                    required_copy_params: BTreeSet::new(),
                    inferred_copy_params: BTreeSet::new(),
                },
                effect_summary: 0b101,
                effect_param_calls: 0b10,
                capabilities: 0b1001,
                has_untrusted_extern: true,
            }],
            opaque_types: vec![OpaqueTypeLayout {
                module: "Vault".to_owned(),
                name: "Secret".to_owned(),
                is_union: false,
                is_copy: false,
                is_send: true,
                is_sync: true,
                must_consume: false,
                user_drop: true,
                holds_user_drop: true,
                carries_loans: false,
                carries_loans_no_owned_fn: false,
                reaches_unproven_fn: false,
                is_frozen: true,
                abi_repr: OpaqueAbiRepr::Struct(vec![
                    OpaqueAbiType::I64,
                    OpaqueAbiType::TzString,
                    OpaqueAbiType::FixedArray(Box::new(OpaqueAbiType::I8), 16),
                ]),
                drop_symbol: Some("tz.opaque.drop.Vault.Secret".to_owned()),
                clone_symbol: None,
                drop_capabilities: 0b0010,
                drop_untrusted_extern: false,
                drop_effects: 0b101,
            }],
            link_libraries: vec!["m".to_owned()],
            link_frameworks: Vec::new(),
        };
        archive.api_sha256 = archive.compute_api_sha256().expect("api_sha256");
        archive
    }

    fn resign(bytes: &mut [u8]) {
        let split = bytes.len() - CHECKSUM_BYTES;
        let mut hash = Sha256::new();
        hash.update(&bytes[..split]);
        bytes[split..].copy_from_slice(&hash.finalize());
    }

    #[test]
    fn round_trip_encode_and_decode() {
        let archive = sample_archive();
        let encoded = archive.encode().expect("encode");
        let decoded = TzapiArchive::decode(&encoded, Span::default()).expect("decode");
        assert_eq!(decoded, archive);
        assert!(decoded.function_meta("Vault", "open").is_some());
        assert!(decoded.opaque_layout("Vault", "Secret").is_some());
        assert_eq!(decoded.content_sha256().len(), 64);
    }

    #[test]
    fn rejects_every_single_byte_flip_and_every_truncation() {
        let encoded = sample_archive().encode().expect("encode");
        for index in 0..encoded.len() {
            let mut mutated = encoded.clone();
            mutated[index] ^= 0x01;
            let error = TzapiArchive::decode(&mutated, Span::default())
                .expect_err(&format!("byte flip at {index} must fail"));
            assert_eq!(error.code, "E2007", "at {index}: {}", error.message);
            assert!(
                error.kind == Some(DiagnosticKind::TzapiInvalid.id())
                    || error.kind == Some(DiagnosticKind::TzapiChecksumMismatch.id()),
                "unexpected kind {:?} at {index}",
                error.kind
            );
        }
        for len in 0..encoded.len() {
            let error = TzapiArchive::decode(&encoded[..len], Span::default())
                .expect_err(&format!("truncation to {len} must fail"));
            assert_eq!(error.code, "E2007", "at len {len}: {}", error.message);
        }
    }

    #[test]
    fn rejects_archive_exceeding_max_size_with_e1017() {
        let oversized = vec![0u8; MAX_ARCHIVE_BYTES + 1];
        let error = TzapiArchive::decode(&oversized, Span::default()).unwrap_err();
        assert_eq!(error.code, "E1017");
        assert_eq!(error.kind, Some(DiagnosticKind::TzapiTooLarge.id()));
    }

    #[test]
    fn rejects_bad_magic_version_and_tampered_api_sha256() {
        let mut bad_magic = sample_archive().encode().expect("encode");
        bad_magic[0] = b'X';
        resign(&mut bad_magic);
        let err = TzapiArchive::decode(&bad_magic, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzapiInvalid.id()));

        let mut bad_ver = sample_archive().encode().expect("encode");
        bad_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
        resign(&mut bad_ver);
        let err = TzapiArchive::decode(&bad_ver, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzapiInvalid.id()));

        let mut bad_api_hash = sample_archive().encode().expect("encode");
        bad_api_hash[12] ^= 0xff;
        resign(&mut bad_api_hash);
        let err = TzapiArchive::decode(&bad_api_hash, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzapiChecksumMismatch.id()));
    }

    #[test]
    fn extension_check_is_case_insensitive() {
        assert!(has_extension(Path::new("vault.tzapi")));
        assert!(has_extension(Path::new("vendor/vault-1.0.0.TZAPI")));
        assert!(!has_extension(Path::new("vault.tzlib")));
        assert!(!has_extension(Path::new("tzapi")));
    }

    #[test]
    fn bool_mask_vector_size_align_uses_packed_bit_width() {
        let mask32 = OpaqueAbiType::Vector(Box::new(OpaqueAbiType::Bool), 32);
        assert_eq!(mask32.size_align(false), (4, 4));
        assert_eq!(mask32.size_align(true), (4, 4));
        let mask16 = OpaqueAbiType::Vector(Box::new(OpaqueAbiType::Bool), 16);
        assert_eq!(mask16.size_align(false), (2, 2));
        let mask4 = OpaqueAbiType::Vector(Box::new(OpaqueAbiType::Bool), 4);
        assert_eq!(mask4.size_align(false), (1, 1));
        let record = OpaqueAbiRepr::Struct(vec![mask32, OpaqueAbiType::I64]);
        assert_eq!(record.size_align(false), (16, 8));
        // Wide SIMD vector alignment respects `cap_wide_align`.
        let v256 = OpaqueAbiType::Vector(Box::new(OpaqueAbiType::I64), 4);
        assert_eq!(v256.size_align_with(false, false), (32, 32));
        assert_eq!(v256.size_align_with(true, true), (32, 8));
    }
}
