//! `.tzmod`: target-specific precompiled codegen unit sidecar for a `.tzlib` package (E44).
//!
//! A `.tzmod` holds compiled codegen units (native object files or ThinLTO LLVM bitcode) produced
//! for a single target, optimization level, and backend, bound to a `.tzlib` package by its
//! `content_sha256` and to the compiler/toolchain invocation by `unit_key_prefix`. All integers
//! are little-endian without padding:
//!
//! ```text
//! offset  size  field
//! 0       8     magic b"TZMOD\0\0\x01"
//! 8       4     format version, u32 (1)
//! 12      32    content_sha256: `package::content_digest` of the package's manifest and sources
//! 44      32    api_sha256: reserved for E45 (`[0; 32]` in E44)
//! 76      32    unit_key_prefix: `cache::unit_key_prefix` or `cache::fast_unit_key_prefix`
//! 108     4+N   target_len u32 + target (UTF-8)
//! ...     1     backend_kind u8 (0 = FastObject, 1 = ClangObject, 2 = ClangThinLtoBitcode)
//! ...     1     opt_level u8 (0 = O0, 1 = O1, 2 = O2, 3 = O3, 4 = Os, 5 = Oz)
//! ...     2     program_flags u16
//! ...     4     runtime_symbol_count u32
//! ...     ...   runtime_symbols, strictly ascending in byte order: (len u32, UTF-8)
//! ...     4     unit_count u32
//! ...     ...   TOC, unit names strictly ascending in byte order:
//!                 name_len u32, name (UTF-8), package_owned u8 (0 or 1),
//!                 unit_key [u8; 32], offset u64, length u64
//! ...     ...   payload: unit bytes in TOC order without gaps
//! end-32  32    archive_sha256 of every byte before it
//! ```

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

use crate::cache::Sha256;
use crate::diagnostic::{Diagnostic, DiagnosticKind, Span};
use crate::driver::{OptLevel, io_error};

/// File header magic identifying a `.tzmod` container.
pub const MAGIC: &[u8; 8] = b"TZMOD\0\0\x01";
/// Supported container format version.
pub const FORMAT_VERSION: u32 = 1;
/// Canonical file extension, compared without ASCII case.
pub const EXTENSION: &str = "tzmod";
/// Maximum `.tzmod` archive size (128 MiB).
pub const MAX_ARCHIVE_BYTES: usize = 128 << 20;

const CHECKSUM_BYTES: usize = 32;
/// Minimum byte length of an archive:
/// magic(8) + version(4) + content(32) + api(32) + prefix(32) + target_len(4)
/// + backend(1) + opt(1) + flags(2) + rt_count(4) + unit_count(4) + checksum(32).
const MIN_ARCHIVE_BYTES: usize = 8 + 4 + 32 + 32 + 32 + 4 + 1 + 1 + 2 + 4 + 4 + CHECKSUM_BYTES;
const MAX_TARGET_BYTES: usize = 256;
const MAX_NAME_BYTES: usize = 4096;
const MAX_RUNTIME_SYMBOLS: usize = 65_536;
const MAX_UNITS: usize = 65_536;

/// `program_flags` bit: compiled with the native small size-class allocator (`Allocator::Small`).
pub const PROGRAM_FLAG_SMALL_ALLOCATOR: u16 = 1 << 0;
/// `program_flags` bit: split and compiled for ThinLTO (`literal_structs` + target attributes).
pub const PROGRAM_FLAG_THIN_LTO: u16 = 1 << 1;
/// `program_flags` bit: compiled with `--cpu native`.
pub const PROGRAM_FLAG_CPU_NATIVE: u16 = 1 << 2;

/// Backend that produced the compiled bytes inside a `.tzmod`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    FastObject = 0,
    ClangObject = 1,
    ClangThinLtoBitcode = 2,
}

impl BackendKind {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::FastObject),
            1 => Some(Self::ClangObject),
            2 => Some(Self::ClangThinLtoBitcode),
            _ => None,
        }
    }
}

/// Encodes an [`OptLevel`] into its header `opt_level` byte.
pub const fn opt_level_code(level: OptLevel) -> u8 {
    match level {
        OptLevel::O0 => 0,
        OptLevel::O1 => 1,
        OptLevel::O2 => 2,
        OptLevel::O3 => 3,
        OptLevel::Os => 4,
        OptLevel::Oz => 5,
    }
}

/// Whether `path` has the `.tzmod` extension (case-insensitive).
pub fn has_extension(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

/// Metadata header of a `.tzmod` archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TzmodHeader {
    pub content_sha256: [u8; 32],
    pub api_sha256: [u8; 32],
    pub unit_key_prefix: [u8; 32],
    pub target: String,
    pub backend_kind: BackendKind,
    pub opt_level: u8,
    pub program_flags: u16,
    pub runtime_symbols: Vec<String>,
}

/// One precompiled codegen unit inside a `.tzmod` archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TzmodUnit {
    pub name: String,
    pub package_owned: bool,
    pub unit_key: [u8; 32],
    pub bytes: Vec<u8>,
}

/// A verified `.tzmod` precompiled module archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TzmodArchive {
    pub header: TzmodHeader,
    pub units: Vec<TzmodUnit>,
}

type Refusal = (DiagnosticKind, String);

fn invalid(detail: impl Into<String>) -> Refusal {
    (DiagnosticKind::TzmodInvalid, detail.into())
}

fn too_large(detail: impl Into<String>) -> Refusal {
    (DiagnosticKind::TzmodTooLarge, detail.into())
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
}

fn validate_encode_fields(archive: &TzmodArchive) -> Result<usize, Refusal> {
    let header = &archive.header;
    if header.target.is_empty() || header.target.len() > MAX_TARGET_BYTES {
        return Err(invalid(format!(
            "target name must be 1 to {MAX_TARGET_BYTES} bytes"
        )));
    }
    if header.opt_level > 5 {
        return Err(invalid(format!(
            "unsupported optimization level code {}",
            header.opt_level
        )));
    }
    if header.runtime_symbols.len() > MAX_RUNTIME_SYMBOLS {
        return Err(too_large(format!(
            "a .tzmod holds at most {MAX_RUNTIME_SYMBOLS} runtime symbols"
        )));
    }
    if archive.units.len() > MAX_UNITS {
        return Err(too_large(format!(
            "a .tzmod holds at most {MAX_UNITS} units"
        )));
    }

    let mut total = MIN_ARCHIVE_BYTES
        .checked_add(header.target.len())
        .ok_or_else(|| too_large("archive size overflows"))?;

    let mut last_symbol: Option<&str> = None;
    for symbol in &header.runtime_symbols {
        if symbol.is_empty() || symbol.len() > MAX_NAME_BYTES {
            return Err(invalid(format!(
                "runtime symbol name must be 1 to {MAX_NAME_BYTES} bytes"
            )));
        }
        if let Some(prev) = last_symbol
            && symbol.as_str() <= prev
        {
            return Err(invalid(format!(
                "runtime symbol '{}' does not follow '{}' in byte order",
                symbol.escape_default(),
                prev.escape_default()
            )));
        }
        last_symbol = Some(symbol.as_str());
        total = total
            .checked_add(4)
            .and_then(|size| size.checked_add(symbol.len()))
            .ok_or_else(|| too_large("archive size overflows"))?;
    }

    let mut last_unit: Option<&str> = None;
    for unit in &archive.units {
        if unit.name.is_empty() || unit.name.len() > MAX_NAME_BYTES {
            return Err(invalid(format!(
                "unit name must be 1 to {MAX_NAME_BYTES} bytes"
            )));
        }
        if let Some(prev) = last_unit
            && unit.name.as_str() <= prev
        {
            return Err(invalid(format!(
                "unit '{}' does not follow '{}' in byte order",
                unit.name.escape_default(),
                prev.escape_default()
            )));
        }
        last_unit = Some(unit.name.as_str());
        // TOC entry: name_len(4) + name + package_owned(1) + unit_key(32) + offset(8) + length(8)
        let entry_bytes = 4usize
            .checked_add(unit.name.len())
            .and_then(|size| size.checked_add(1 + 32 + 8 + 8))
            .and_then(|size| size.checked_add(unit.bytes.len()))
            .ok_or_else(|| too_large("archive size overflows"))?;
        total = total
            .checked_add(entry_bytes)
            .ok_or_else(|| too_large("archive size overflows"))?;
    }

    if total > MAX_ARCHIVE_BYTES {
        return Err(too_large(format!(
            "a .tzmod has at most {MAX_ARCHIVE_BYTES} bytes"
        )));
    }
    Ok(total)
}

impl TzmodArchive {
    /// Encodes this archive into its self-verifying binary format.
    pub fn encode(&self) -> Result<Vec<u8>, Diagnostic> {
        let total_size = validate_encode_fields(self).map_err(|(kind, detail)| {
            Diagnostic::of(
                kind,
                format!("the package cannot be a .tzmod: {detail}"),
                Span::default(),
            )
        })?;
        let header = &self.header;
        let mut bytes = Vec::with_capacity(total_size);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&header.content_sha256);
        bytes.extend_from_slice(&header.api_sha256);
        bytes.extend_from_slice(&header.unit_key_prefix);
        bytes.extend_from_slice(&(header.target.len() as u32).to_le_bytes());
        bytes.extend_from_slice(header.target.as_bytes());
        bytes.push(header.backend_kind.as_u8());
        bytes.push(header.opt_level);
        bytes.extend_from_slice(&header.program_flags.to_le_bytes());
        bytes.extend_from_slice(&(header.runtime_symbols.len() as u32).to_le_bytes());
        for symbol in &header.runtime_symbols {
            bytes.extend_from_slice(&(symbol.len() as u32).to_le_bytes());
            bytes.extend_from_slice(symbol.as_bytes());
        }
        bytes.extend_from_slice(&(self.units.len() as u32).to_le_bytes());

        let mut offset = 0u64;
        for unit in &self.units {
            bytes.extend_from_slice(&(unit.name.len() as u32).to_le_bytes());
            bytes.extend_from_slice(unit.name.as_bytes());
            bytes.push(u8::from(unit.package_owned));
            bytes.extend_from_slice(&unit.unit_key);
            bytes.extend_from_slice(&offset.to_le_bytes());
            let length = unit.bytes.len() as u64;
            bytes.extend_from_slice(&length.to_le_bytes());
            offset += length;
        }
        for unit in &self.units {
            bytes.extend_from_slice(&unit.bytes);
        }
        let mut hash = Sha256::new();
        hash.update(&bytes);
        bytes.extend_from_slice(&hash.finalize());
        debug_assert_eq!(bytes.len(), total_size);
        Ok(bytes)
    }

    /// Verifies and decodes a `.tzmod` archive from `bytes`, reporting failures at `span`.
    pub fn decode(bytes: &[u8], span: Span) -> Result<Self, Diagnostic> {
        let refuse = |(kind, detail): Refusal| {
            let message = if kind == DiagnosticKind::TzmodTooLarge {
                format!("the .tzmod exceeds a limit of this compiler: {detail}")
            } else {
                format!(
                    "the .tzmod is not valid: {detail}; build it again with tsuzuri build --emit tzmod"
                )
            };
            Diagnostic::of(kind, message, span)
        };
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(refuse(too_large(format!(
                "a .tzmod has at most {MAX_ARCHIVE_BYTES} bytes"
            ))));
        }
        if bytes.len() < MIN_ARCHIVE_BYTES {
            return Err(refuse(invalid("the file is shorter than its header")));
        }
        if &bytes[..MAGIC.len()] != MAGIC {
            return Err(refuse(invalid(
                "the file does not start with the .tzmod magic",
            )));
        }
        let (body, checksum) = bytes.split_at(bytes.len() - CHECKSUM_BYTES);
        let mut reader = Reader {
            bytes: body,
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
        hash.update(body);
        if hash.finalize() != checksum {
            return Err(Diagnostic::of(
                DiagnosticKind::TzmodChecksumMismatch,
                "the .tzmod does not match its archive SHA-256: the file is damaged or was changed; build it again with tsuzuri build --emit tzmod",
                span,
            ));
        }

        let content_sha256 = reader.digest().ok_or_else(truncated)?;
        let api_sha256 = reader.digest().ok_or_else(truncated)?;
        let unit_key_prefix = reader.digest().ok_or_else(truncated)?;

        let target_len = reader.u32().ok_or_else(truncated)? as usize;
        if target_len == 0 || target_len > MAX_TARGET_BYTES {
            return Err(refuse(invalid(format!(
                "target length {target_len} is out of range (1..={MAX_TARGET_BYTES})"
            ))));
        }
        let target = std::str::from_utf8(reader.take(target_len).ok_or_else(truncated)?)
            .map_err(|_| refuse(invalid("the target name is not UTF-8")))?
            .to_owned();

        let backend_byte = reader.u8().ok_or_else(truncated)?;
        let backend_kind = BackendKind::from_u8(backend_byte).ok_or_else(|| {
            refuse(invalid(format!(
                "unknown backend kind {backend_byte}; expected 0, 1, or 2"
            )))
        })?;
        let opt_level = reader.u8().ok_or_else(truncated)?;
        if opt_level > 5 {
            return Err(refuse(invalid(format!(
                "unknown optimization level {opt_level}"
            ))));
        }
        let program_flags = reader.u16().ok_or_else(truncated)?;

        let runtime_symbol_count = reader.u32().ok_or_else(truncated)? as usize;
        if runtime_symbol_count > MAX_RUNTIME_SYMBOLS {
            return Err(refuse(too_large(format!(
                "a .tzmod holds at most {MAX_RUNTIME_SYMBOLS} runtime symbols"
            ))));
        }
        let mut runtime_symbols: Vec<String> = Vec::with_capacity(runtime_symbol_count);
        for _ in 0..runtime_symbol_count {
            let len = reader.u32().ok_or_else(truncated)? as usize;
            if len == 0 || len > MAX_NAME_BYTES {
                return Err(refuse(invalid(format!(
                    "runtime symbol length {len} is out of range (1..={MAX_NAME_BYTES})"
                ))));
            }
            let symbol = std::str::from_utf8(reader.take(len).ok_or_else(truncated)?)
                .map_err(|_| refuse(invalid("a runtime symbol is not UTF-8")))?;
            if let Some(prev) = runtime_symbols.last()
                && symbol <= prev.as_str()
            {
                return Err(refuse(invalid(format!(
                    "runtime symbol '{}' does not follow '{}' in byte order",
                    symbol.escape_default(),
                    prev.escape_default()
                ))));
            }
            runtime_symbols.push(symbol.to_owned());
        }

        let unit_count = reader.u32().ok_or_else(truncated)? as usize;
        if unit_count > MAX_UNITS {
            return Err(refuse(too_large(format!(
                "a .tzmod holds at most {MAX_UNITS} units"
            ))));
        }
        struct TocEntry<'a> {
            name: &'a str,
            package_owned: bool,
            unit_key: [u8; 32],
            offset: u64,
            length: u64,
        }
        let mut toc = Vec::with_capacity(unit_count);
        let mut last_name: Option<&str> = None;
        for _ in 0..unit_count {
            let name_len = reader.u32().ok_or_else(truncated)? as usize;
            if name_len == 0 || name_len > MAX_NAME_BYTES {
                return Err(refuse(invalid(format!(
                    "unit name length {name_len} is out of range (1..={MAX_NAME_BYTES})"
                ))));
            }
            let name = std::str::from_utf8(reader.take(name_len).ok_or_else(truncated)?)
                .map_err(|_| refuse(invalid("a unit name is not UTF-8")))?;
            if let Some(prev) = last_name
                && name <= prev
            {
                return Err(refuse(invalid(format!(
                    "unit '{}' does not follow '{}' in byte order",
                    name.escape_default(),
                    prev.escape_default()
                ))));
            }
            last_name = Some(name);
            let owned_byte = reader.u8().ok_or_else(truncated)?;
            let package_owned = match owned_byte {
                0 => false,
                1 => true,
                other => {
                    return Err(refuse(invalid(format!(
                        "unit '{}' has invalid package_owned flag {other}; expected 0 or 1",
                        name.escape_default()
                    ))));
                }
            };
            let unit_key = reader.digest().ok_or_else(truncated)?;
            let offset = reader.u64().ok_or_else(truncated)?;
            let length = reader.u64().ok_or_else(truncated)?;
            toc.push(TocEntry {
                name,
                package_owned,
                unit_key,
                offset,
                length,
            });
        }

        let payload = &body[reader.position..];
        let mut units = Vec::with_capacity(toc.len());
        let mut end = 0u64;
        for entry in toc {
            let next = entry
                .offset
                .checked_add(entry.length)
                .filter(|next| entry.offset == end && *next <= payload.len() as u64)
                .ok_or_else(|| {
                    refuse(invalid(format!(
                        "the payload of unit '{}' is not contiguous or exceeds the archive",
                        entry.name.escape_default()
                    )))
                })?;
            let unit_bytes = payload[end as usize..next as usize].to_vec();
            units.push(TzmodUnit {
                name: entry.name.to_owned(),
                package_owned: entry.package_owned,
                unit_key: entry.unit_key,
                bytes: unit_bytes,
            });
            end = next;
        }
        if end != payload.len() as u64 {
            return Err(refuse(invalid("trailing bytes follow the last unit")));
        }

        Ok(Self {
            header: TzmodHeader {
                content_sha256,
                api_sha256,
                unit_key_prefix,
                target,
                backend_kind,
                opt_level,
                program_flags,
                runtime_symbols,
            },
            units,
        })
    }

    /// Reads and verifies the `.tzmod` regular file at `path`; a failure is reported at `span`.
    pub fn read(path: &Path, span: Span) -> Result<Self, Diagnostic> {
        let (file, _) = crate::driver::open_regular_file(path, "read .tzmod", false).map_err(
            |mut diagnostic| {
                diagnostic.span = span;
                diagnostic
            },
        )?;
        let mut bytes = Vec::new();
        file.take(MAX_ARCHIVE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                let mut diagnostic = io_error("read .tzmod", path, error);
                diagnostic.span = span;
                diagnostic
            })?;
        Self::decode(&bytes, span)
    }

    /// Module names owned by this package (unit names `m.<module>` with `package_owned == true`).
    pub fn owned_module_names(&self) -> impl Iterator<Item = &str> {
        self.units
            .iter()
            .filter(|unit| unit.package_owned)
            .filter_map(|unit| unit.name.strip_prefix("m."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_archive() -> TzmodArchive {
        TzmodArchive {
            header: TzmodHeader {
                content_sha256: [0x11; 32],
                api_sha256: [0x00; 32],
                unit_key_prefix: [0x22; 32],
                target: "aarch64-apple-darwin".to_owned(),
                backend_kind: BackendKind::ClangThinLtoBitcode,
                opt_level: opt_level_code(OptLevel::O3),
                program_flags: PROGRAM_FLAG_SMALL_ALLOCATOR | PROGRAM_FLAG_THIN_LTO,
                runtime_symbols: vec!["tz.alloc".to_owned(), "tz.rt.helper".to_owned()],
            },
            units: vec![
                TzmodUnit {
                    name: "g.0".to_owned(),
                    package_owned: false,
                    unit_key: [0x33; 32],
                    bytes: vec![0xde, 0xad, 0xbe, 0xef],
                },
                TzmodUnit {
                    name: "m.Demo.Math".to_owned(),
                    package_owned: true,
                    unit_key: [0x44; 32],
                    bytes: vec![1, 2, 3, 4, 5, 6, 7, 8],
                },
            ],
        }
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
        let decoded = TzmodArchive::decode(&encoded, Span::default()).expect("decode");
        assert_eq!(decoded, archive);
        assert_eq!(
            decoded.owned_module_names().collect::<Vec<_>>(),
            vec!["Demo.Math"]
        );
    }

    #[test]
    fn rejects_every_single_byte_flip_and_every_truncation() {
        let encoded = sample_archive().encode().expect("encode");
        for index in 0..encoded.len() {
            let mut mutated = encoded.clone();
            mutated[index] ^= 0x01;
            let error = TzmodArchive::decode(&mutated, Span::default())
                .expect_err(&format!("byte flip at {index} must fail"));
            assert_eq!(error.code, "E2007", "at {index}: {}", error.message);
            assert!(
                error.kind == Some(DiagnosticKind::TzmodInvalid.id())
                    || error.kind == Some(DiagnosticKind::TzmodChecksumMismatch.id()),
                "unexpected kind {:?} at {index}",
                error.kind
            );
        }
        for len in 0..encoded.len() {
            let error = TzmodArchive::decode(&encoded[..len], Span::default())
                .expect_err(&format!("truncation to {len} must fail"));
            assert_eq!(error.code, "E2007", "at len {len}: {}", error.message);
        }
    }

    #[test]
    fn rejects_archive_exceeding_max_size_with_e1017() {
        let oversized = vec![0u8; MAX_ARCHIVE_BYTES + 1];
        let error = TzmodArchive::decode(&oversized, Span::default()).unwrap_err();
        assert_eq!(error.code, "E1017");
        assert_eq!(error.kind, Some(DiagnosticKind::TzmodTooLarge.id()));

        let mut archive = sample_archive();
        archive.units[1].bytes = vec![0u8; MAX_ARCHIVE_BYTES];
        let encode_err = archive.encode().unwrap_err();
        assert_eq!(encode_err.code, "E1017");
        assert_eq!(encode_err.kind, Some(DiagnosticKind::TzmodTooLarge.id()));
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut bad_magic = sample_archive().encode().expect("encode");
        bad_magic[0] = b'X';
        resign(&mut bad_magic);
        let err = TzmodArchive::decode(&bad_magic, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        let mut bad_ver = sample_archive().encode().expect("encode");
        bad_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
        resign(&mut bad_ver);
        let err = TzmodArchive::decode(&bad_ver, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));
    }

    #[test]
    fn rejects_non_ascending_toc_and_runtime_symbols() {
        let mut bad_units = sample_archive();
        bad_units.units.swap(0, 1);
        let err = bad_units.encode().unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        let mut bad_syms = sample_archive();
        bad_syms.header.runtime_symbols.swap(0, 1);
        let err = bad_syms.encode().unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        // Manually craft a signed archive whose TOC entries are out of order.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 32]);
        bytes.extend_from_slice(&[0u8; 32]);
        bytes.extend_from_slice(&[0u8; 32]);
        let target = b"wasm32";
        bytes.extend_from_slice(&(target.len() as u32).to_le_bytes());
        bytes.extend_from_slice(target);
        bytes.push(BackendKind::ClangObject.as_u8());
        bytes.push(0);
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes()); // runtime_symbol_count
        bytes.extend_from_slice(&2u32.to_le_bytes()); // unit_count
        for (name, offset) in [("m.Z", 0u64), ("m.A", 2u64)] {
            bytes.extend_from_slice(&(name.len() as u32).to_le_bytes());
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0u8; 32]);
            bytes.extend_from_slice(&offset.to_le_bytes());
            bytes.extend_from_slice(&2u64.to_le_bytes());
        }
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        bytes.extend_from_slice(&[0u8; 32]);
        resign(&mut bytes);
        let err = TzmodArchive::decode(&bytes, Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));
        assert!(err.message.contains("byte order"), "{}", err.message);
    }

    #[test]
    fn rejects_invalid_package_owned_and_payload_gaps_or_overflow() {
        let build_raw = |owned: u8, offset: u64, length: u64, payload: &[u8]| {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(MAGIC);
            bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
            bytes.extend_from_slice(&[0u8; 32]);
            bytes.extend_from_slice(&[0u8; 32]);
            bytes.extend_from_slice(&[0u8; 32]);
            let target = b"wasm32";
            bytes.extend_from_slice(&(target.len() as u32).to_le_bytes());
            bytes.extend_from_slice(target);
            bytes.push(BackendKind::FastObject.as_u8());
            bytes.push(0);
            bytes.extend_from_slice(&0u16.to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&3u32.to_le_bytes());
            bytes.extend_from_slice(b"m.A");
            bytes.push(owned);
            bytes.extend_from_slice(&[0u8; 32]);
            bytes.extend_from_slice(&offset.to_le_bytes());
            bytes.extend_from_slice(&length.to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes.extend_from_slice(&[0u8; 32]);
            resign(&mut bytes);
            bytes
        };

        // package_owned > 1
        let err = TzmodArchive::decode(&build_raw(2, 0, 2, &[1, 2]), Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        // non-zero initial offset (gap)
        let err =
            TzmodArchive::decode(&build_raw(1, 1, 2, &[1, 2, 3]), Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        // offset + length overflow
        let err =
            TzmodArchive::decode(&build_raw(1, 0, u64::MAX, &[1, 2]), Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));

        // trailing bytes after payload
        let err = TzmodArchive::decode(&build_raw(1, 0, 1, &[1, 2]), Span::default()).unwrap_err();
        assert_eq!(err.kind, Some(DiagnosticKind::TzmodInvalid.id()));
    }

    #[test]
    fn extension_check_is_case_insensitive() {
        assert!(has_extension(Path::new("foo.tzmod")));
        assert!(has_extension(Path::new("vendor/foo-macos-aarch64.TZMOD")));
        assert!(!has_extension(Path::new("foo.tzlib")));
        assert!(!has_extension(Path::new("tzmod")));
    }
}
