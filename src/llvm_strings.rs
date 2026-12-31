//! Compact strings (PM03, PM15, PB44) and inline Small String Optimization (PM16): the canonical
//! internal representation of a `string`.
//!
//! A `string` is `{ ptr, i64 }` (16 bytes). Byte 15 (`word1 >> 56`) of the second field, the
//! length word, carries tags:
//! - bit 63 = 1 (`word1 < 0`): `Maybe<string>::None` niche (PM01, `{ ptr null, i64 -1 }`).
//! - bit 63 = 0, bit 61 = 0: heap/static pointer string (`bit 62 = 1` Latin-1, `bit 62 = 0` UTF-16;
//!   low 61 bits count units up to `2^53 - 1`, empty string is `{ ptr null, i64 0 }`).
//! - bit 63 = 0, bit 61 = 1 (PM16, 64-bit targets only — all native hosts and `wasm64`): inline
//!   SSO string whose bytes live contiguously from offset 0 inside the 16-byte descriptor itself
//!   (unused bytes are 0; `(word1 >> 56) & 15` is the unit count: `1..=15` Latin-1 bytes when
//!   `bit 62 = 1`, or `1..=7` UTF-16 code units when `bit 62 = 0`). `wasm32` has 4-byte `ptr` +
//!   4-byte struct padding in `{ ptr, i64 }` so it never sets bit 61 and stays on heap compact.
//!
//! Compact strings are the sole canonical representation (PB44 retired the legacy `utf16` escape
//! hatch and `TSUZURI_STRINGS`).
//!
//! The runtime of the compact form is an additive layer. The runtime files of the UTF-16 form are
//! included as they are, except that each definition that a function of this layer takes over is
//! renamed `<name>.utf16`; the layer defines the name again, looks at the length word, and calls
//! the original for a UTF-16 heap string. The renames only touch `define` lines (plus the internal
//! `@tz.string.new` call inside `@tz.string.to_well_formed.utf16`, which needs a mutable heap buffer).

use super::*;

/// Bit 62 of the length word: the string is Latin-1.
pub const LATIN1: u64 = 1 << 62;
/// Bit 61 of the length word: the string's bytes live inline inside the 16-byte `%tz.string`
/// descriptor (PM16, 64-bit targets only).
pub const INLINE: u64 = 1 << 61;
/// The bits of a heap string's length word that count the units (max length is `2^53 - 1`).
pub const MASK: u64 = INLINE - 1;
/// Bit 62 | Bit 61: either Latin-1 or inline SSO (requires a UTF-16 heap copy in `borrow_utf16`).
pub const COMPACT_FLAGS: u64 = LATIN1 | INLINE;
/// Maximum Latin-1 bytes stored inline in a 16-byte `%tz.string` (bytes `0..15`, tag in byte 15).
pub const INLINE_LATIN1_MAX: usize = 15;
/// Maximum UTF-16 code units stored inline in a 16-byte `%tz.string` (bytes `0..14`, tag in byte 15).
pub const INLINE_UTF16_MAX: usize = 7;

const KERNELS: &str = include_str!("runtime/string_latin1.ll");
/// The same kernels with a 128-bit vector form where they have one (generate_utf.py writes it).
const KERNELS_V128: &str = include_str!("runtime/string_latin1_v128.ll");
const STRING_LAYER: &str = include_str!("runtime/string_compact.ll");
const DISPLAY_LAYER: &str = include_str!("runtime/display_compact.ll");
const CHARACTER_LAYER: &str = include_str!("runtime/character_compact.ll");
const FORMAT_LAYER: &str = include_str!("runtime/format_compact.ll");
const INTEGER_LAYER: &str = include_str!("runtime/integer_compact.ll");

/// The definitions of the string runtime that `string_compact.ll` defines again. The original of
/// each is kept as `<name>.utf16`.
const STRING_TAKEN: &[&str] = &[
    "tz.string.new",
    "tz.string.concat",
    "tz.string.append",
    "tz.string.concat_into",
    "tz.string.to_ascii",
    "tz.string.equal",
    "tz.string.compare",
    "tz.utf8string.equal",
    "tz.utf8string.compare",
    "tz.string.from_utf8",
    "tz.string.from_valid_utf8",
    "tz.string.try_from_utf8",
    "tz.utf8string.from_string",
    "tz.string.is_well_formed",
    "tz.string.to_well_formed",
    "tz.string.slice",
    "tz.string.join",
];
/// The definitions that the layer replaces and nothing calls any more: ASCII text is Latin-1.
const STRING_DROPPED: &[&str] = &["tz.string.from_ascii"];
const DISPLAY_TAKEN: &[&str] = &["tz.display.join", "tz.display.quote"];
const CHARACTER_TAKEN: &[&str] = &["tz.character.display", "tz.character.parse"];
const INTEGER_TAKEN: &[&str] = &["tz.integer.parse", "tz.integer.parse128"];
/// The integer parsers that get a mechanical byte-reading copy (`tz.integer.parse.latin1` lives in
/// `integer_compact.ll` with the PR44 8-digit SWAR base-10 fast path).
const INTEGER_COPIED: &[&str] = &["tz.integer.scan", "tz.integer.parse128"];

/// `@tz.string.latin1_fits`, which `allocate_latin1` and the Latin-1 `append` call before they ask the heap
/// for a block. Where the heap refuses a block above a limit (WebAssembly, whose heap is part of the module),
/// a Latin-1 string must not be longer than the UTF-16 string of the same units could be: the length that
/// traps in the UTF-16 form traps here too, in the same call and as the same failure of the heap (the refused
/// request is the UTF-16 one), and `to_utf16` and `borrow_utf16` are never refused for the limit. The limit
/// is the heap's, on twice the length; `with_wasm_heap_limit` rewrites this line with the heap's three
/// (`--wasm-max-memory`), so the text of the line is the one that it matches.
const LATIN1_FITS_LIMITED: &str = "\
define internal void @tz.string.latin1_fits(i64 %length) nounwind {
entry:
  %size = shl i64 %length, 1
  %latin1_fits = icmp ule i64 %size, 16777184
  br i1 %latin1_fits, label %done, label %refuse
refuse:
  %block = call ptr @tz.alloc(i64 %size)
  call void @llvm.trap()
  unreachable
done:
  ret void
}
";
/// Without such a limit (native, and a WebAssembly module whose allocator is the host's) there is nothing
/// to check: the allocator gives what it can, and a Latin-1 string takes half of the bytes of a UTF-16 one.
const LATIN1_FITS_UNLIMITED: &str = "\
define internal void @tz.string.latin1_fits(i64 %length) nounwind alwaysinline {
entry:
  ret void
}
";

/// PM16 inline SSO helpers for 64-bit targets (all native hosts and `wasm64`), where `%tz.string`
/// `{ ptr, i64 }` is 16 contiguous bytes with no struct padding. Overlapping word copies avoid
/// byte-by-byte loops for `1..=15` bytes without needing `@llvm.memcpy` declarations.
const SSO_RUNTIME_ENABLED: &str = "\
define internal i1 @tz.string.sso_enabled() nounwind alwaysinline {
entry:
  ret i1 true
}

define internal i64 @tz.string.word_count(i64 %word) nounwind alwaysinline {
entry:
  %inl_bit = and i64 %word, 2305843009213693952
  %is_inl = icmp ne i64 %inl_bit, 0
  %heap_len = and i64 %word, 2305843009213693951
  %top = lshr i64 %word, 56
  %inl_len = and i64 %top, 15
  %len = select i1 %is_inl, i64 %inl_len, i64 %heap_len
  ret i64 %len
}

define internal void @tz.string.copy_short(ptr %dst, ptr %src, i64 %bytes) nounwind alwaysinline {
entry:
  %ge8 = icmp uge i64 %bytes, 8
  br i1 %ge8, label %w8, label %lt8
w8:
  %v0 = load i64, ptr %src, align 1
  store i64 %v0, ptr %dst, align 1
  %off8 = sub i64 %bytes, 8
  %s8 = getelementptr inbounds i8, ptr %src, i64 %off8
  %d8 = getelementptr inbounds i8, ptr %dst, i64 %off8
  %v1 = load i64, ptr %s8, align 1
  store i64 %v1, ptr %d8, align 1
  ret void
lt8:
  %ge4 = icmp uge i64 %bytes, 4
  br i1 %ge4, label %w4, label %lt4
w4:
  %u0 = load i32, ptr %src, align 1
  store i32 %u0, ptr %dst, align 1
  %off4 = sub i64 %bytes, 4
  %s4 = getelementptr inbounds i8, ptr %src, i64 %off4
  %d4 = getelementptr inbounds i8, ptr %dst, i64 %off4
  %u1 = load i32, ptr %s4, align 1
  store i32 %u1, ptr %d4, align 1
  ret void
lt4:
  %b0 = load i8, ptr %src, align 1
  store i8 %b0, ptr %dst, align 1
  %ge2 = icmp uge i64 %bytes, 2
  br i1 %ge2, label %w2, label %done
w2:
  %off2 = sub i64 %bytes, 2
  %s2 = getelementptr inbounds i8, ptr %src, i64 %off2
  %d2 = getelementptr inbounds i8, ptr %dst, i64 %off2
  %h1 = load i16, ptr %s2, align 1
  store i16 %h1, ptr %d2, align 1
  ret void
done:
  ret void
}

define internal %tz.string @tz.string.make_latin1(ptr %source, i64 %length) nounwind {
entry:
  %slot = alloca %tz.string, align 8
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %check_inline
zero:
  ret %tz.string zeroinitializer
check_inline:
  %small = icmp ule i64 %length, 15
  br i1 %small, label %inline, label %heap
inline:
  store %tz.string zeroinitializer, ptr %slot, align 8
  call void @tz.string.copy_short(ptr %slot, ptr %source, i64 %length)
  %len8 = trunc i64 %length to i8
  %tag = or i8 %len8, 96
  %tag_ptr = getelementptr inbounds i8, ptr %slot, i64 15
  store i8 %tag, ptr %tag_ptr, align 1
  %packed = load %tz.string, ptr %slot, align 8
  ret %tz.string %packed
heap:
  %result = call %tz.string @tz.string.allocate_latin1(i64 %length)
  %data = extractvalue %tz.string %result, 0
  call void @tz.string.copy_bytes(ptr %data, ptr %source, i64 %length)
  ret %tz.string %result
}

define internal %tz.string @tz.string.make_utf16(ptr %source, i64 %length) nounwind {
entry:
  %slot = alloca %tz.string, align 8
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %check_inline
zero:
  ret %tz.string zeroinitializer
check_inline:
  %small = icmp ule i64 %length, 7
  br i1 %small, label %inline, label %heap
inline:
  store %tz.string zeroinitializer, ptr %slot, align 8
  %bytes = shl i64 %length, 1
  call void @tz.string.copy_short(ptr %slot, ptr %source, i64 %bytes)
  %len8 = trunc i64 %length to i8
  %tag = or i8 %len8, 32
  %tag_ptr = getelementptr inbounds i8, ptr %slot, i64 15
  store i8 %tag, ptr %tag_ptr, align 1
  %packed = load %tz.string, ptr %slot, align 8
  ret %tz.string %packed
heap:
  %result = call %tz.string @tz.string.new.utf16(ptr %source, i64 %length)
  ret %tz.string %result
}
";

/// On `wasm32`, `%tz.string` `{ ptr, i64 }` has 4-byte `ptr` + 4-byte struct padding, so bit 61
/// inline SSO is disabled and every non-empty string stays in a heap buffer.
const SSO_RUNTIME_DISABLED: &str = "\
define internal i1 @tz.string.sso_enabled() nounwind alwaysinline {
entry:
  ret i1 false
}

define internal i64 @tz.string.word_count(i64 %word) nounwind alwaysinline {
entry:
  %len = and i64 %word, 4611686018427387903
  ret i64 %len
}

define internal %tz.string @tz.string.make_latin1(ptr %source, i64 %length) nounwind {
entry:
  %result = call %tz.string @tz.string.allocate_latin1(i64 %length)
  %data = extractvalue %tz.string %result, 0
  call void @tz.string.copy_bytes(ptr %data, ptr %source, i64 %length)
  ret %tz.string %result
}

define internal %tz.string @tz.string.make_utf16(ptr %source, i64 %length) nounwind {
entry:
  %result = call %tz.string @tz.string.new.utf16(ptr %source, i64 %length)
  ret %tz.string %result
}
";

/// PR44: zero-allocation 2-segment concatenation comparison (`(a0 + a1) == (b0 + b1)` and
/// `(a0 + a1) <=> (b0 + b1)`), with $O(1)$ length-mismatch and shared-buffer-pointer fast paths
/// plus 3-piece non-owning subview delegation to `@tz.string.equal` / `@tz.string.compare`.
const CONCAT_COMPARE_LAYER: &str = "\
define internal %tz.string @tz.string.subview(ptr %data, i1 %latin1, i64 %start, i64 %len) nounwind alwaysinline {
entry:
  %empty = icmp eq i64 %len, 0
  br i1 %empty, label %zero, label %nonempty
zero:
  ret %tz.string zeroinitializer
nonempty:
  br i1 %latin1, label %lat, label %u16
lat:
  %lp = getelementptr inbounds i8, ptr %data, i64 %start
  %lw = or i64 %len, 4611686018427387904
  %la = insertvalue %tz.string zeroinitializer, ptr %lp, 0
  %lb = insertvalue %tz.string %la, i64 %lw, 1
  ret %tz.string %lb
u16:
  %up = getelementptr inbounds i16, ptr %data, i64 %start
  %ua = insertvalue %tz.string zeroinitializer, ptr %up, 0
  %ub = insertvalue %tz.string %ua, i64 %len, 1
  ret %tz.string %ub
}

define internal i1 @tz.string.equal_concat2(ptr %a0_slot, ptr %a1_slot, ptr %b0_slot, ptr %b1_slot) nounwind {
entry:
  %a0 = load %tz.string, ptr %a0_slot, align 8
  %a1 = load %tz.string, ptr %a1_slot, align 8
  %b0 = load %tz.string, ptr %b0_slot, align 8
  %b1 = load %tz.string, ptr %b1_slot, align 8
  %a0_raw = extractvalue %tz.string %a0, 0
  %a0w = extractvalue %tz.string %a0, 1
  %a1_raw = extractvalue %tz.string %a1, 0
  %a1w = extractvalue %tz.string %a1, 1
  %b0_raw = extractvalue %tz.string %b0, 0
  %b0w = extractvalue %tz.string %b0, 1
  %b1_raw = extractvalue %tz.string %b1, 0
  %b1w = extractvalue %tz.string %b1, 1
  %a0n = call i64 @tz.string.word_count(i64 %a0w)
  %a1n = call i64 @tz.string.word_count(i64 %a1w)
  %b0n = call i64 @tz.string.word_count(i64 %b0w)
  %b1n = call i64 @tz.string.word_count(i64 %b1w)
  %an = add i64 %a0n, %a1n
  %bn = add i64 %b0n, %b1n
  %same_len = icmp eq i64 %an, %bn
  br i1 %same_len, label %check_prefix, label %ret_false
ret_false:
  ret i1 false
check_prefix:
  %a0_inl_b = and i64 %a0w, 2305843009213693952
  %a0_not_inl = icmp eq i64 %a0_inl_b, 0
  %same_w0 = icmp eq i64 %a0w, %b0w
  %same_p0 = icmp eq ptr %a0_raw, %b0_raw
  %same_01 = and i1 %a0_not_inl, %same_w0
  %same_seg0 = and i1 %same_01, %same_p0
  br i1 %same_seg0, label %eq_tail, label %check_suffix
eq_tail:
  %tail_res = call i1 @tz.string.equal(%tz.string %a1, %tz.string %b1)
  ret i1 %tail_res
check_suffix:
  %a1_inl_b = and i64 %a1w, 2305843009213693952
  %a1_not_inl = icmp eq i64 %a1_inl_b, 0
  %same_w1 = icmp eq i64 %a1w, %b1w
  %same_p1 = icmp eq ptr %a1_raw, %b1_raw
  %same_11 = and i1 %a1_not_inl, %same_w1
  %same_seg1 = and i1 %same_11, %same_p1
  br i1 %same_seg1, label %eq_head, label %pieces
eq_head:
  %head_res = call i1 @tz.string.equal(%tz.string %a0, %tz.string %b0)
  ret i1 %head_res
pieces:
  %a0_is_inl = icmp ne i64 %a0_inl_b, 0
  %a0d = select i1 %a0_is_inl, ptr %a0_slot, ptr %a0_raw
  %a1_is_inl = icmp ne i64 %a1_inl_b, 0
  %a1d = select i1 %a1_is_inl, ptr %a1_slot, ptr %a1_raw
  %b0_inl_b = and i64 %b0w, 2305843009213693952
  %b0_is_inl = icmp ne i64 %b0_inl_b, 0
  %b0d = select i1 %b0_is_inl, ptr %b0_slot, ptr %b0_raw
  %b1_inl_b = and i64 %b1w, 2305843009213693952
  %b1_is_inl = icmp ne i64 %b1_inl_b, 0
  %b1d = select i1 %b1_is_inl, ptr %b1_slot, ptr %b1_raw
  %a0_lat_b = and i64 %a0w, 4611686018427387904
  %a0_lat = icmp ne i64 %a0_lat_b, 0
  %a1_lat_b = and i64 %a1w, 4611686018427387904
  %a1_lat = icmp ne i64 %a1_lat_b, 0
  %b0_lat_b = and i64 %b0w, 4611686018427387904
  %b0_lat = icmp ne i64 %b0_lat_b, 0
  %b1_lat_b = and i64 %b1w, 4611686018427387904
  %b1_lat = icmp ne i64 %b1_lat_b, 0
  %a0_ge = icmp uge i64 %a0n, %b0n
  br i1 %a0_ge, label %left_longer, label %right_longer
left_longer:
  %ll_sa0 = call %tz.string @tz.string.subview(ptr %a0d, i1 %a0_lat, i64 0, i64 %b0n)
  %ll_eq1 = call i1 @tz.string.equal(%tz.string %ll_sa0, %tz.string %b0)
  br i1 %ll_eq1, label %ll_mid, label %ret_false
ll_mid:
  %ll_m = sub i64 %a0n, %b0n
  %ll_sam = call %tz.string @tz.string.subview(ptr %a0d, i1 %a0_lat, i64 %b0n, i64 %ll_m)
  %ll_sbm = call %tz.string @tz.string.subview(ptr %b1d, i1 %b1_lat, i64 0, i64 %ll_m)
  %ll_eq2 = call i1 @tz.string.equal(%tz.string %ll_sam, %tz.string %ll_sbm)
  br i1 %ll_eq2, label %ll_end, label %ret_false
ll_end:
  %ll_sbt = call %tz.string @tz.string.subview(ptr %b1d, i1 %b1_lat, i64 %ll_m, i64 %a1n)
  %ll_eq3 = call i1 @tz.string.equal(%tz.string %a1, %tz.string %ll_sbt)
  ret i1 %ll_eq3
right_longer:
  %rl_sb0 = call %tz.string @tz.string.subview(ptr %b0d, i1 %b0_lat, i64 0, i64 %a0n)
  %rl_eq1 = call i1 @tz.string.equal(%tz.string %a0, %tz.string %rl_sb0)
  br i1 %rl_eq1, label %rl_mid, label %ret_false
rl_mid:
  %rl_m = sub i64 %b0n, %a0n
  %rl_sam = call %tz.string @tz.string.subview(ptr %a1d, i1 %a1_lat, i64 0, i64 %rl_m)
  %rl_sbm = call %tz.string @tz.string.subview(ptr %b0d, i1 %b0_lat, i64 %a0n, i64 %rl_m)
  %rl_eq2 = call i1 @tz.string.equal(%tz.string %rl_sam, %tz.string %rl_sbm)
  br i1 %rl_eq2, label %rl_end, label %ret_false
rl_end:
  %rl_sat = call %tz.string @tz.string.subview(ptr %a1d, i1 %a1_lat, i64 %rl_m, i64 %b1n)
  %rl_eq3 = call i1 @tz.string.equal(%tz.string %rl_sat, %tz.string %b1)
  ret i1 %rl_eq3
}

define internal i32 @tz.string.compare_concat2(ptr %a0_slot, ptr %a1_slot, ptr %b0_slot, ptr %b1_slot) nounwind {
entry:
  %a0 = load %tz.string, ptr %a0_slot, align 8
  %a1 = load %tz.string, ptr %a1_slot, align 8
  %b0 = load %tz.string, ptr %b0_slot, align 8
  %b1 = load %tz.string, ptr %b1_slot, align 8
  %a0_raw = extractvalue %tz.string %a0, 0
  %a0w = extractvalue %tz.string %a0, 1
  %a1_raw = extractvalue %tz.string %a1, 0
  %a1w = extractvalue %tz.string %a1, 1
  %b0_raw = extractvalue %tz.string %b0, 0
  %b0w = extractvalue %tz.string %b0, 1
  %b1_raw = extractvalue %tz.string %b1, 0
  %b1w = extractvalue %tz.string %b1, 1
  %a0_inl_b = and i64 %a0w, 2305843009213693952
  %a0_not_inl = icmp eq i64 %a0_inl_b, 0
  %same_w0 = icmp eq i64 %a0w, %b0w
  %same_p0 = icmp eq ptr %a0_raw, %b0_raw
  %same_01 = and i1 %a0_not_inl, %same_w0
  %same_seg0 = and i1 %same_01, %same_p0
  br i1 %same_seg0, label %cmp_tail, label %pieces
cmp_tail:
  %tail_ord = call i32 @tz.string.compare(%tz.string %a1, %tz.string %b1)
  ret i32 %tail_ord
pieces:
  %a0n = call i64 @tz.string.word_count(i64 %a0w)
  %a1n = call i64 @tz.string.word_count(i64 %a1w)
  %b0n = call i64 @tz.string.word_count(i64 %b0w)
  %b1n = call i64 @tz.string.word_count(i64 %b1w)
  %a0_is_inl = icmp ne i64 %a0_inl_b, 0
  %a0d = select i1 %a0_is_inl, ptr %a0_slot, ptr %a0_raw
  %a1_inl_b = and i64 %a1w, 2305843009213693952
  %a1_is_inl = icmp ne i64 %a1_inl_b, 0
  %a1d = select i1 %a1_is_inl, ptr %a1_slot, ptr %a1_raw
  %b0_inl_b = and i64 %b0w, 2305843009213693952
  %b0_is_inl = icmp ne i64 %b0_inl_b, 0
  %b0d = select i1 %b0_is_inl, ptr %b0_slot, ptr %b0_raw
  %b1_inl_b = and i64 %b1w, 2305843009213693952
  %b1_is_inl = icmp ne i64 %b1_inl_b, 0
  %b1d = select i1 %b1_is_inl, ptr %b1_slot, ptr %b1_raw
  %a0_lat_b = and i64 %a0w, 4611686018427387904
  %a0_lat = icmp ne i64 %a0_lat_b, 0
  %a1_lat_b = and i64 %a1w, 4611686018427387904
  %a1_lat = icmp ne i64 %a1_lat_b, 0
  %b0_lat_b = and i64 %b0w, 4611686018427387904
  %b0_lat = icmp ne i64 %b0_lat_b, 0
  %b1_lat_b = and i64 %b1w, 4611686018427387904
  %b1_lat = icmp ne i64 %b1_lat_b, 0
  %a0_ge = icmp uge i64 %a0n, %b0n
  br i1 %a0_ge, label %left_longer, label %right_longer
left_longer:
  %ll_sa0 = call %tz.string @tz.string.subview(ptr %a0d, i1 %a0_lat, i64 0, i64 %b0n)
  %ll_c1 = call i32 @tz.string.compare(%tz.string %ll_sa0, %tz.string %b0)
  %ll_z1 = icmp eq i32 %ll_c1, 0
  br i1 %ll_z1, label %ll_mid, label %ll_r1
ll_r1:
  ret i32 %ll_c1
ll_mid:
  %ll_rem = sub i64 %a0n, %b0n
  %ll_short_b = icmp ult i64 %b1n, %ll_rem
  %ll_m = select i1 %ll_short_b, i64 %b1n, i64 %ll_rem
  %ll_sam = call %tz.string @tz.string.subview(ptr %a0d, i1 %a0_lat, i64 %b0n, i64 %ll_m)
  %ll_sbm = call %tz.string @tz.string.subview(ptr %b1d, i1 %b1_lat, i64 0, i64 %ll_m)
  %ll_c2 = call i32 @tz.string.compare(%tz.string %ll_sam, %tz.string %ll_sbm)
  %ll_z2 = icmp eq i32 %ll_c2, 0
  br i1 %ll_z2, label %ll_after_mid, label %ll_r2
ll_r2:
  ret i32 %ll_c2
ll_after_mid:
  br i1 %ll_short_b, label %ret_pos1, label %ll_end
ret_pos1:
  ret i32 1
ll_end:
  %ll_b1_rem = sub i64 %b1n, %ll_m
  %ll_sbt = call %tz.string @tz.string.subview(ptr %b1d, i1 %b1_lat, i64 %ll_m, i64 %ll_b1_rem)
  %ll_c3 = call i32 @tz.string.compare(%tz.string %a1, %tz.string %ll_sbt)
  ret i32 %ll_c3
right_longer:
  %rl_sb0 = call %tz.string @tz.string.subview(ptr %b0d, i1 %b0_lat, i64 0, i64 %a0n)
  %rl_c1 = call i32 @tz.string.compare(%tz.string %a0, %tz.string %rl_sb0)
  %rl_z1 = icmp eq i32 %rl_c1, 0
  br i1 %rl_z1, label %rl_mid, label %rl_r1
rl_r1:
  ret i32 %rl_c1
rl_mid:
  %rl_rem = sub i64 %b0n, %a0n
  %rl_short_a = icmp ult i64 %a1n, %rl_rem
  %rl_m = select i1 %rl_short_a, i64 %a1n, i64 %rl_rem
  %rl_sam = call %tz.string @tz.string.subview(ptr %a1d, i1 %a1_lat, i64 0, i64 %rl_m)
  %rl_sbm = call %tz.string @tz.string.subview(ptr %b0d, i1 %b0_lat, i64 %a0n, i64 %rl_m)
  %rl_c2 = call i32 @tz.string.compare(%tz.string %rl_sam, %tz.string %rl_sbm)
  %rl_z2 = icmp eq i32 %rl_c2, 0
  br i1 %rl_z2, label %rl_after_mid, label %rl_r2
rl_r2:
  ret i32 %rl_c2
rl_after_mid:
  br i1 %rl_short_a, label %ret_neg1, label %rl_end
ret_neg1:
  ret i32 -1
rl_end:
  %rl_a1_rem = sub i64 %a1n, %rl_m
  %rl_sat = call %tz.string @tz.string.subview(ptr %a1d, i1 %a1_lat, i64 %rl_m, i64 %rl_a1_rem)
  %rl_c3 = call i32 @tz.string.compare(%tz.string %rl_sat, %tz.string %b1)
  ret i32 %rl_c3
}
";

/// The canonical representation of `string` values (PM03, PM15, PM16, PB44).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StringForm {
    /// A string whose units are all at most 0xFF uses one byte per unit (Latin-1), and 64-bit
    /// targets store short strings inline inside the 16-byte descriptor (SSO).
    #[default]
    Compact,
}

impl StringForm {
    /// The canonical string form (PB44).
    pub const DEFAULT: Self = Self::Compact;

    pub fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        (text == "compact").then_some(Self::Compact)
    }

    /// The string runtime: `string.ll`, `utf8string.ll`, and the UTF-16 kernels that follow them,
    /// up to the heap, with the compact/SSO layer added on top. The Latin-1 kernels are the vector
    /// ones when `vector` is set, which is when the UTF-16 runtime is the vector one too: native,
    /// and WebAssembly with `simd128`. `limited` says that the heap refuses a block above a limit
    /// that the module has (WebAssembly, unless the allocator is the host's). `sso` enables PM16
    /// 16-byte inline SSO on 64-bit targets (native hosts and `wasm64`; disabled on `wasm32`).
    pub(crate) fn string_runtime(
        self,
        utf16: &str,
        vector: bool,
        limited: bool,
        sso: bool,
    ) -> Result<String, Diagnostic> {
        let Self::Compact = self;
        // `@tz.string.to_well_formed.utf16` mutates the buffer returned by `@tz.string.new`
        // in place to replace lone surrogates, so it must allocate a heap buffer directly.
        let utf16 = utf16.replace(
            "call %tz.string @tz.string.new(",
            "call %tz.string @tz.string.new.utf16(",
        );
        layered(
            &utf16,
            STRING_TAKEN,
            STRING_DROPPED,
            &[
                if vector { KERNELS_V128 } else { KERNELS },
                if limited {
                    LATIN1_FITS_LIMITED
                } else {
                    LATIN1_FITS_UNLIMITED
                },
                if sso {
                    SSO_RUNTIME_ENABLED
                } else {
                    SSO_RUNTIME_DISABLED
                },
                STRING_LAYER,
                CONCAT_COMPARE_LAYER,
            ],
        )
    }

    /// `display.ll` with the compact layer.
    pub(crate) fn display_runtime(self, utf16: &str) -> Result<String, Diagnostic> {
        let Self::Compact = self;
        layered(utf16, DISPLAY_TAKEN, &[], &[DISPLAY_LAYER])
    }

    /// `format.ll` with the compact helpers.
    pub(crate) fn format_runtime(self, utf16: &str) -> Result<String, Diagnostic> {
        let Self::Compact = self;
        layered(utf16, &[], &[], &[FORMAT_LAYER])
    }

    /// `character.ll` with the compact layer.
    pub(crate) fn character_runtime(self, utf16: &str) -> Result<String, Diagnostic> {
        let Self::Compact = self;
        layered(utf16, CHARACTER_TAKEN, &[], &[CHARACTER_LAYER])
    }

    /// `integer.ll` with the compact layer and Latin-1 parser copies.
    pub(crate) fn integer_runtime(self, utf16: &str) -> Result<String, Diagnostic> {
        let Self::Compact = self;
        let copies = latin1_integer_parsers(utf16)?;
        layered(utf16, INTEGER_TAKEN, &[], &[&copies, INTEGER_LAYER])
    }
}

/// What the emitter does with the length word of a string. With `utf16` these are the instructions that
/// the emitter always wrote, and the word is the length; with `compact` the word is taken apart.
impl FunctionEmitter<'_, '_> {
    /// Whether a value of `ty` can be a Latin-1 string.
    pub(super) fn marks_length(&self, ty: &Type) -> bool {
        *ty == Type::String && self.globals.strings == StringForm::Compact
    }

    /// Whether `Type::String` may hold bit-61 inline SSO bytes (PM16: 64-bit Compact targets only).
    pub(super) fn uses_sso(&self) -> bool {
        self.globals.strings == StringForm::Compact && (!self.globals.wasm || self.globals.memory64)
    }

    /// The length word of the string `value`, which is its length only in the UTF-16 form.
    pub(super) fn string_word(&mut self, ty: &Type, value: &str) -> String {
        self.value(format!("extractvalue {} {value}, 1", self.ty(ty)))
    }

    /// Whether the length word `word` has bit 61 (`INLINE` SSO) set (an `i1`).
    pub(super) fn string_is_inline(&mut self, word: &str) -> String {
        let marked = self.value(format!("and i64 {word}, {INLINE}"));
        self.value(format!("icmp ne i64 {marked}, 0"))
    }

    /// Whether `borrow_utf16` allocated a temporary UTF-16 heap copy for a string with length word
    /// `word` (any Latin-1 or inline SSO string).
    pub(super) fn string_needs_utf16_copy(&mut self, word: &str) -> String {
        let flags = if self.uses_sso() {
            COMPACT_FLAGS
        } else {
            LATIN1
        };
        let marked = self.value(format!("and i64 {word}, {flags}"));
        self.value(format!("icmp ne i64 {marked}, 0"))
    }

    /// The readable data pointer of `value` (whose length word is `word`): for an inline SSO
    /// `Type::String` or `Type::Utf8String`, spills `value` into an entry-block slot (strictly
    /// scoped to this function — S3) and selects that address; otherwise returns field 0.
    pub(super) fn string_data(&mut self, ty: &Type, value: &str, word: &str) -> String {
        let llvm = self.ty(ty);
        let raw = self.value(format!("extractvalue {llvm} {value}, 0"));
        if (*ty == Type::String || *ty == Type::Utf8String) && self.uses_sso() {
            let slot = self.fresh();
            self.allocas
                .push(format!("{slot} = alloca {llvm}, align 8"));
            self.instruction(format!("store {llvm} {value}, ptr {slot}, align 8"));
            let inline = self.string_is_inline(word);
            self.value(format!("select i1 {inline}, ptr {slot}, ptr {raw}"))
        } else {
            raw
        }
    }

    /// PM32: resolves an owned `%tz.utf8string` stored at `slot_ptr` into an untagged
    /// `ref utf8string` descriptor `{ ptr data, i64 byte_len }` (bit 61 always clear) once at the
    /// borrow boundary so all `ref utf8string` consumers stay branchless.
    pub(super) fn resolve_utf8_ref_from_ptr(&mut self, slot_ptr: &str) -> String {
        let val = self.value(format!("load %tz.utf8string, ptr {slot_ptr}"));
        if !self.uses_sso() {
            return val;
        }
        let raw_ptr = self.value(format!("extractvalue %tz.utf8string {val}, 0"));
        let raw_word = self.value(format!("extractvalue %tz.utf8string {val}, 1"));
        let is_inl = self.string_is_inline(&raw_word);
        let data = self.value(format!("select i1 {is_inl}, ptr {slot_ptr}, ptr {raw_ptr}"));
        let top = self.value(format!("lshr i64 {raw_word}, 56"));
        let small = self.value(format!("and i64 {top}, 15"));
        let len = self.value(format!("select i1 {is_inl}, i64 {small}, i64 {raw_word}"));
        let r0 = self.value(format!(
            "insertvalue %tz.utf8string zeroinitializer, ptr {data}, 0"
        ));
        self.value(format!("insertvalue %tz.utf8string {r0}, i64 {len}, 1"))
    }

    /// Same as `string_data` when `slot_ptr` already points to the `%tz.string` in memory (e.g. a
    /// borrowed `ref string` parameter), avoiding an extra stack spill.
    pub(super) fn string_data_from_ptr(
        &mut self,
        slot_ptr: &str,
        value: &str,
        word: &str,
    ) -> String {
        let raw = self.value(format!("extractvalue %tz.string {value}, 0"));
        if self.uses_sso() {
            let inline = self.string_is_inline(word);
            self.value(format!("select i1 {inline}, ptr {slot_ptr}, ptr {raw}"))
        } else {
            raw
        }
    }

    /// The number of units that the length word `word` of a string of type `ty` counts.
    pub(super) fn string_count(&mut self, ty: &Type, word: &str) -> String {
        if *ty == Type::String && self.uses_sso() {
            let inline = self.string_is_inline(word);
            let heap = self.value(format!("and i64 {word}, {MASK}"));
            let top = self.value(format!("lshr i64 {word}, 56"));
            let small = self.value(format!("and i64 {top}, 15"));
            self.value(format!("select i1 {inline}, i64 {small}, i64 {heap}"))
        } else if *ty == Type::Utf8String && self.uses_sso() {
            let inline = self.string_is_inline(word);
            let top = self.value(format!("lshr i64 {word}, 56"));
            let small = self.value(format!("and i64 {top}, 15"));
            self.value(format!("select i1 {inline}, i64 {small}, i64 {word}"))
        } else if self.marks_length(ty) {
            self.value(format!("and i64 {word}, {MASK}"))
        } else {
            word.to_owned()
        }
    }

    /// The number of units of the string `value`.
    pub(super) fn string_length(&mut self, ty: &Type, value: &str) -> String {
        let word = self.string_word(ty, value);
        self.string_count(ty, &word)
    }

    /// Whether the length word `word` is the one of a Latin-1 string (an `i1`).
    pub(super) fn string_is_latin1(&mut self, word: &str) -> String {
        let marked = self.value(format!("and i64 {word}, {LATIN1}"));
        self.value(format!("icmp ne i64 {marked}, 0"))
    }

    /// The unit at `index` of the string with the data `data` and the length word `word`, as an
    /// `i16`: a byte of a Latin-1 string is widened. The index is in bounds.
    pub(super) fn string_unit(&mut self, data: &str, word: &str, index: &str) -> String {
        let latin1 = self.string_is_latin1(word);
        self.string_unit_with(&latin1, data, index)
    }

    /// `string_unit` for a string that `latin1` (an `i1` that the caller has computed once) says
    /// is Latin-1 or not.
    pub(super) fn string_unit_with(&mut self, latin1: &str, data: &str, index: &str) -> String {
        let bytes = self.label();
        let units = self.label();
        let join = self.label();
        self.branch(latin1, &bytes, &units);
        self.begin(&bytes);
        let pointer = self.value(format!(
            "getelementptr inbounds i8, ptr {data}, i64 {index}"
        ));
        let byte = self.value(format!("load i8, ptr {pointer}"));
        let widened = self.value(format!("zext i8 {byte} to i16"));
        let from_bytes = self.block.clone();
        self.jump(&join);
        self.begin(&units);
        let pointer = self.value(format!(
            "getelementptr inbounds i16, ptr {data}, i64 {index}"
        ));
        let unit = self.value(format!("load i16, ptr {pointer}"));
        let from_units = self.block.clone();
        self.jump(&join);
        self.begin(&join);
        self.value(format!(
            "phi i16 [ {widened}, %{from_bytes} ], [ {unit}, %{from_units} ]"
        ))
    }

    /// PR40/PM30: `String.slice` of the standard library lowers directly to a single-allocation
    /// runtime call in both UTF-16 and compact forms (`String.join` routes through `Builtin::StringJoin`).
    /// Returns whether it wrote the body of the function being emitted, whose parameters are `%p0`, ....
    pub(super) fn compact_body(&mut self) -> bool {
        match compact_replacement(self.function) {
            Some(CompactBody::Slice) => {
                let result = self.function.signature.result.clone();
                self.slice_body(&result);
                true
            }
            None => false,
        }
    }

    /// PM30: body of `Builtin::StringJoin` (`String.__join :: ref string -> ref [string] -> string`).
    pub(super) fn string_join_builtin(&mut self) -> String {
        let text = self.value("load %tz.string, ptr %arg0");
        let word = self.value(format!("extractvalue %tz.string {text}, 1"));
        let data = self.string_data_from_ptr("%arg0", &text, &word);
        let items = self.value("extractvalue %tz.array %arg1, 0");
        let count = self.value("extractvalue %tz.array %arg1, 1");
        self.value(format!(
            "call %tz.string @tz.string.join(ptr {data}, i64 {word}, ptr {items}, i64 {count})"
        ))
    }

    /// PM30: checks whether a `let parts = new [string](n, init)` binding is single-use and
    /// unconditionally consumed by `String.__join` (or `String.join`) after pure intermediate
    /// bindings in the same block, deferring allocation into the streaming join buffer.
    pub(super) fn try_defer_join_producer(
        &self,
        local: &Local,
        init: &TypedExpr,
        rest_bindings: &[(Local, TypedExpr)],
        block_result: Option<&TypedExpr>,
    ) -> Option<DeferredJoinProducer> {
        if !self.can_stream_string_join()
            || local.mutable
            || self.mutated_locals.contains(&local.id)
            || !matches!(&local.ty, Type::Array(element) if **element == Type::String)
        {
            return None;
        }
        self.extract_join_producer(init)?;
        let mut scope_exprs: Vec<&TypedExpr> = rest_bindings.iter().map(|(_, e)| e).collect();
        if let Some(res) = block_result {
            scope_exprs.push(res);
        }
        if Self::count_local_mentions(local.id, &scope_exprs) != 1 {
            return None;
        }
        for (_, expr) in rest_bindings {
            if Self::count_local_mentions(local.id, &[expr]) != 0 {
                return self.unconditional_join_use_of(expr, local.id).then(|| {
                    DeferredJoinProducer {
                        producer_expr: init.clone(),
                    }
                });
            }
            if !self.is_pure_join_defer_expr(expr) {
                return None;
            }
        }
        let res = block_result?;
        self.unconditional_join_use_of(res, local.id)
            .then(|| DeferredJoinProducer {
                producer_expr: init.clone(),
            })
    }

    pub(super) fn try_emit_fused_string_join_call(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<String> {
        let (sep, parts) = self.extract_string_join_call_args(callee, arguments)?;
        if let TypedExprKind::Local(parts_id) = Self::peel_ref_operand(parts).kind
            && let Some(deferred) = self.deferred_joins.remove(&parts_id)
        {
            return Some(self.emit_streaming_string_join(sep, &deferred.producer_expr));
        }
        if !self.can_stream_string_join() {
            return None;
        }
        let peeled = Self::peel_ref_operand(parts);
        self.extract_join_producer(peeled)?;
        Some(self.emit_streaming_string_join(sep, peeled))
    }

    /// Extracts `(sep, parts)` from either a flat 2-argument call `join(sep, parts)` or a curried
    /// 2-step call `(join(sep))(parts)`.
    fn extract_string_join_call_args<'e>(
        &self,
        callee: &'e TypedExpr,
        arguments: &'e [TypedExpr],
    ) -> Option<(&'e TypedExpr, &'e TypedExpr)> {
        if arguments.len() == 2 && self.is_string_join_callee(callee) {
            return Some((&arguments[0], &arguments[1]));
        }
        if arguments.len() == 1
            && let TypedExprKind::Call(inner_callee, inner_args) = &callee.kind
            && inner_args.len() == 1
            && self.is_string_join_callee(inner_callee)
        {
            return Some((&inner_args[0], &arguments[0]));
        }
        None
    }

    pub(super) fn try_emit_fused_string_join_pipe(
        &mut self,
        parts: &TypedExpr,
        callee: &TypedExpr,
    ) -> Option<String> {
        let TypedExprKind::Call(inner, partial) = &callee.kind else {
            return None;
        };
        if partial.len() != 1 || !self.is_string_join_callee(inner) {
            return None;
        }
        let sep = &partial[0];
        if let TypedExprKind::Local(parts_id) = Self::peel_ref_operand(parts).kind
            && let Some(deferred) = self.deferred_joins.remove(&parts_id)
        {
            return Some(self.emit_streaming_string_join(sep, &deferred.producer_expr));
        }
        if !self.can_stream_string_join() || !self.is_pure_join_defer_expr(sep) {
            return None;
        }
        let peeled = Self::peel_ref_operand(parts);
        self.extract_join_producer(peeled)?;
        Some(self.emit_streaming_string_join(sep, peeled))
    }

    fn can_stream_string_join(&self) -> bool {
        self.debug_scope.is_none()
            && !self.overflow_counted
            && !self.counted
            && self.globals.strings == StringForm::Compact
    }

    /// Recognizes `Builtin::StringJoin` (`String.__join`), its `$builtin` wrapper, or a thin
    /// 2-parameter wrapper function whose body is `String.__join p0 p1` (such as `std/String.tz`'s
    /// `String.join`).
    fn is_string_join_callee(&self, callee: &TypedExpr) -> bool {
        if crate::kg::sites::called_builtin(self.module, callee) == Some(Builtin::StringJoin) {
            return true;
        }
        let TypedExprKind::Function(FunctionRef::User(id)) = &callee.kind else {
            return false;
        };
        let func = &self.module.functions[*id];
        if func.parameters.len() != 2 {
            return false;
        }
        let p0 = func.parameters[0].id;
        let p1 = func.parameters[1].id;
        let mut body = &func.body;
        while let TypedExprKind::Block { bindings, result } = &body.kind
            && bindings.is_empty()
        {
            body = result.as_ref();
        }
        let (inner_callee, arg0, arg1) = match &body.kind {
            TypedExprKind::Call(inner, args) if args.len() == 2 => {
                (inner.as_ref(), &args[0], &args[1])
            }
            TypedExprKind::Call(outer_callee, outer_args)
                if outer_args.len() == 1
                    && matches!(
                        &outer_callee.kind,
                        TypedExprKind::Call(_, inner_args) if inner_args.len() == 1
                    ) =>
            {
                let TypedExprKind::Call(inner, inner_args) = &outer_callee.kind else {
                    unreachable!()
                };
                (inner.as_ref(), &inner_args[0], &outer_args[0])
            }
            _ => return false,
        };
        crate::kg::sites::called_builtin(self.module, inner_callee) == Some(Builtin::StringJoin)
            && matches!(Self::peel_ref_operand(arg0).kind, TypedExprKind::Local(id) if id == p0)
            && matches!(Self::peel_ref_operand(arg1).kind, TypedExprKind::Local(id) if id == p1)
    }

    /// Extracts a streaming `[string]` comprehension producer (`NewArray(n, init)` or a 2-param
    /// wrapper whose body is `NewArray(p0, p1)`, such as `Array.init`), walking through leading
    /// `Block` bindings.
    fn extract_join_producer<'e>(&self, mut expr: &'e TypedExpr) -> Option<JoinProducer<'e>> {
        let mut leading = Vec::new();
        while let TypedExprKind::Block { bindings, result } = &expr.kind {
            leading.extend(bindings.iter());
            expr = result.as_ref();
        }
        match &expr.kind {
            TypedExprKind::NewArray(length, initializer) => {
                if matches!(&expr.ty, Type::Array(element) if **element == Type::String) {
                    Some((leading, length.as_ref(), initializer.as_ref()))
                } else {
                    None
                }
            }
            TypedExprKind::Call(callee, args) if args.len() == 2 => {
                if !matches!(&expr.ty, Type::Array(element) if **element == Type::String) {
                    return None;
                }
                let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
                    return None;
                };
                let func = &self.module.functions[id];
                if func.parameters.len() != 2 {
                    return None;
                }
                let TypedExprKind::NewArray(len_param, init_param) = &func.body.kind else {
                    return None;
                };
                if matches!(len_param.kind, TypedExprKind::Local(id) if id == func.parameters[0].id)
                    && matches!(init_param.kind, TypedExprKind::Local(id) if id == func.parameters[1].id)
                {
                    Some((leading, &args[0], &args[1]))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Pure, total, non-trapping, non-mutating expressions across which a `let parts = new [string]`
    /// producer may be deferred to its single `String.__join` consumer without changing observable
    /// evaluation order, traps, or side effects.
    fn is_pure_join_defer_expr(&self, expr: &TypedExpr) -> bool {
        let types = self.module.types();
        match &expr.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Rational(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit
            | TypedExprKind::String(_) => true,
            TypedExprKind::Static(_) => !expr.ty.needs_drop(&types),
            TypedExprKind::Local(id) => {
                !self.mutated_locals.contains(id) && !expr.ty.needs_drop(&types)
            }
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Length(inner)
            | TypedExprKind::StringLength(inner) => match &inner.kind {
                TypedExprKind::Local(id) => !self.mutated_locals.contains(id),
                TypedExprKind::Static(_) | TypedExprKind::String(_) => true,
                _ => self.is_pure_join_defer_expr(inner),
            },
            TypedExprKind::Dereference(inner) => {
                !expr.ty.needs_drop(&types) && self.is_pure_join_defer_expr(inner)
            }
            TypedExprKind::Block { bindings, result } => {
                bindings
                    .iter()
                    .all(|(_, init)| self.is_pure_join_defer_expr(init))
                    && self.is_pure_join_defer_expr(result)
            }
            _ => false,
        }
    }

    /// Whether `expr` unconditionally evaluates `String.__join sep (ref target_id)` as the sole
    /// use of `target_id`, with only pure non-trapping subexpressions evaluated beforehand.
    fn unconditional_join_use_of(&self, expr: &TypedExpr, target_id: usize) -> bool {
        match &expr.kind {
            TypedExprKind::Call(callee, args) => {
                if let Some((sep, parts)) = self.extract_string_join_call_args(callee, args) {
                    return matches!(Self::peel_ref_operand(parts).kind, TypedExprKind::Local(id) if id == target_id)
                        && Self::count_local_mentions(target_id, &[sep]) == 0
                        && self.is_pure_join_defer_expr(sep);
                }
                if Self::count_local_mentions(target_id, &[callee]) != 0 {
                    return false;
                }
                if !matches!(
                    callee.kind,
                    TypedExprKind::Function(_) | TypedExprKind::Local(_)
                ) {
                    return false;
                }
                for arg in args {
                    if Self::count_local_mentions(target_id, &[arg]) != 0 {
                        return self.unconditional_join_use_of(arg, target_id);
                    }
                    if !self.is_pure_join_defer_expr(arg) {
                        return false;
                    }
                }
                false
            }
            TypedExprKind::Binary(BinaryOp::Pipe, parts, callee) => {
                if let TypedExprKind::Call(inner, partial) = &callee.kind
                    && partial.len() == 1
                    && self.is_string_join_callee(inner)
                    && matches!(Self::peel_ref_operand(parts).kind, TypedExprKind::Local(id) if id == target_id)
                    && Self::count_local_mentions(target_id, &[&partial[0]]) == 0
                    && self.is_pure_join_defer_expr(&partial[0])
                {
                    return true;
                }
                if Self::count_local_mentions(target_id, &[parts]) != 0 {
                    self.unconditional_join_use_of(parts, target_id)
                } else {
                    false
                }
            }
            TypedExprKind::Block { bindings, result } => {
                for (_, init) in bindings {
                    if Self::count_local_mentions(target_id, &[init]) != 0 {
                        return self.unconditional_join_use_of(init, target_id);
                    }
                    if !self.is_pure_join_defer_expr(init) {
                        return false;
                    }
                }
                self.unconditional_join_use_of(result, target_id)
            }
            TypedExprKind::Binary(op, left, right)
                if !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Pipe) =>
            {
                if Self::count_local_mentions(target_id, &[left]) != 0 {
                    self.unconditional_join_use_of(left, target_id)
                } else if Self::count_local_mentions(target_id, &[right]) != 0
                    && self.is_pure_join_defer_expr(left)
                {
                    self.unconditional_join_use_of(right, target_id)
                } else {
                    false
                }
            }
            TypedExprKind::Return(inner)
            | TypedExprKind::Length(inner)
            | TypedExprKind::StringLength(inner)
            | TypedExprKind::Cast(inner)
            | TypedExprKind::Borrow(inner, _)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::Field(inner, _)
            | TypedExprKind::Unary(_, inner) => self.unconditional_join_use_of(inner, target_id),
            _ => false,
        }
    }

    fn is_bounded_string_concat_chain(expr: &TypedExpr, module: &CheckedModule) -> bool {
        if expr.ty != Type::String || Self::expr_contains_jump(expr) {
            return false;
        }
        let expr = frame::owned_string_identity(expr, module).unwrap_or(expr);
        if matches!(expr.kind, TypedExprKind::String(_))
            || frame::integer_to_string(expr, module).is_some()
        {
            return true;
        }
        if let TypedExprKind::Binary(BinaryOp::Add, left, right) = &expr.kind {
            return Self::is_bounded_string_concat_chain(left, module)
                && Self::is_bounded_string_concat_chain(right, module);
        }
        false
    }

    fn is_64bit_int_join_body(expr: &TypedExpr, module: &CheckedModule) -> bool {
        let mut cur = expr;
        while let TypedExprKind::Block { result, .. } = &cur.kind {
            cur = result.as_ref();
        }
        let cur = frame::owned_string_identity(cur, module).unwrap_or(cur);
        matches!(frame::integer_to_string(cur, module), Some((_, 64, _)))
    }

    /// Ensures the streaming join buffer (`{ %tz.array, i64, i8 }`) has room for `extra_units`
    /// additional code units at width `is_wide`, trapping with `AllocationSize` on overflow past
    /// `9007199254740991`. Returns `(buf_ptr, old_len, new_len)`.
    fn emit_join_ensure_space(
        &mut self,
        sink: &str,
        extra_units: &str,
        is_wide: &str,
    ) -> (String, String, String) {
        let len_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 1"
        ));
        let len = self.value(format!("load i64, ptr {len_ptr}"));
        let new_len = self.value(format!("add i64 {len}, {extra_units}"));
        let no_wrap = self.value(format!("icmp uge i64 {new_len}, {len}"));
        let within = self.value(format!("icmp ule i64 {new_len}, 9007199254740991"));
        let valid = self.value(format!("and i1 {no_wrap}, {within}"));
        self.guard(&valid, TrapKind::AllocationSize);

        let units_bytes = self.value(format!("shl i64 {new_len}, 1"));
        let needed_bytes = self.value(format!(
            "select i1 {is_wide}, i64 {units_bytes}, i64 {new_len}"
        ));
        let arr = self.value(format!("load %tz.array, ptr {sink}"));
        let buf = self.value(format!("extractvalue %tz.array {arr}, 0"));
        let cap = self.value(format!("extractvalue %tz.array {arr}, 1"));
        let fits = self.value(format!("icmp ule i64 {needed_bytes}, {cap}"));
        let from_fast = self.block.clone();
        let grow = self.label();
        let ready = self.label();
        self.branch(&fits, &ready, &grow);

        self.begin(&grow);
        let cap_safe = self.value(format!("icmp ule i64 {cap}, 4611686018427387903"));
        let doubled = self.value(format!("shl i64 {cap}, 1"));
        let grown = self.value(format!(
            "select i1 {cap_safe}, i64 {doubled}, i64 {needed_bytes}"
        ));
        let enough = self.value(format!("icmp uge i64 {grown}, {needed_bytes}"));
        let target_cap = self.value(format!(
            "select i1 {enough}, i64 {grown}, i64 {needed_bytes}"
        ));
        let min_ok = self.value(format!("icmp uge i64 {target_cap}, 64"));
        let new_cap = self.value(format!("select i1 {min_ok}, i64 {target_cap}, i64 64"));
        let new_buf = self.value(format!(
            "call ptr @tz.realloc(ptr {buf}, i64 {cap}, i64 {new_cap})"
        ));
        let updated0 = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {new_buf}, 0"
        ));
        let updated = self.value(format!(
            "insertvalue %tz.array {updated0}, i64 {new_cap}, 1"
        ));
        self.instruction(format!("store %tz.array {updated}, ptr {sink}"));
        let from_grow = self.block.clone();
        self.jump(&ready);

        self.begin(&ready);
        let final_buf = self.value(format!(
            "phi ptr [ {buf}, %{from_fast} ], [ {new_buf}, %{from_grow} ]"
        ));
        (final_buf, len, new_len)
    }

    /// Promotes the streaming join buffer from Latin-1 (1 byte/unit) to UTF-16 (2 bytes/unit)
    /// in place using `@tz.string.widen_in_place`.
    fn emit_join_widen_to_utf16(&mut self, sink: &str) {
        let len_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 1"
        ));
        let len = self.value(format!("load i64, ptr {len_ptr}"));
        let needed = self.value(format!("shl i64 {len}, 1"));
        let arr = self.value(format!("load %tz.array, ptr {sink}"));
        let buf = self.value(format!("extractvalue %tz.array {arr}, 0"));
        let cap = self.value(format!("extractvalue %tz.array {arr}, 1"));
        let fits = self.value(format!("icmp ule i64 {needed}, {cap}"));
        let from_fast = self.block.clone();
        let grow = self.label();
        let widen = self.label();
        self.branch(&fits, &widen, &grow);

        self.begin(&grow);
        let cap_safe = self.value(format!("icmp ule i64 {cap}, 4611686018427387903"));
        let doubled = self.value(format!("shl i64 {cap}, 1"));
        let grown = self.value(format!("select i1 {cap_safe}, i64 {doubled}, i64 {needed}"));
        let enough = self.value(format!("icmp uge i64 {grown}, {needed}"));
        let new_cap = self.value(format!("select i1 {enough}, i64 {grown}, i64 {needed}"));
        let new_buf = self.value(format!(
            "call ptr @tz.realloc(ptr {buf}, i64 {cap}, i64 {new_cap})"
        ));
        let updated0 = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {new_buf}, 0"
        ));
        let updated = self.value(format!(
            "insertvalue %tz.array {updated0}, i64 {new_cap}, 1"
        ));
        self.instruction(format!("store %tz.array {updated}, ptr {sink}"));
        let from_grow = self.block.clone();
        self.jump(&widen);

        self.begin(&widen);
        let final_buf = self.value(format!(
            "phi ptr [ {buf}, %{from_fast} ], [ {new_buf}, %{from_grow} ]"
        ));
        let has_data = self.value(format!("icmp ne i64 {len}, 0"));
        let do_widen = self.label();
        let done = self.label();
        self.branch(&has_data, &do_widen, &done);

        self.begin(&do_widen);
        self.instruction(format!(
            "call void @tz.string.widen_in_place(ptr {final_buf}, i64 {len})"
        ));
        self.jump(&done);

        self.begin(&done);
        let wide_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 2"
        ));
        self.instruction(format!("store i8 1, ptr {wide_ptr}"));
    }

    fn emit_join_append_string_slot(&mut self, sink: &str, piece_slot: &str) {
        let piece = self.value(format!("load %tz.string, ptr {piece_slot}"));
        let word = self.value(format!("extractvalue %tz.string {piece}, 1"));
        let count = self.string_count(&Type::String, &word);
        let nonempty = self.value(format!("icmp ne i64 {count}, 0"));
        let work = self.label();
        let done = self.label();
        self.branch(&nonempty, &work, &done);

        self.begin(&work);
        let marked = self.value(format!("and i64 {word}, {LATIN1}"));
        let piece_utf16 = self.value(format!("icmp eq i64 {marked}, 0"));
        let wide_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 2"
        ));
        let wide_byte = self.value(format!("load i8, ptr {wide_ptr}"));
        let cur_wide = self.value(format!("icmp ne i8 {wide_byte}, 0"));
        let not_wide = self.value(format!("xor i1 {cur_wide}, 1"));
        let need_widen = self.value(format!("and i1 {piece_utf16}, {not_wide}"));
        let from_work = self.block.clone();
        let do_widen = self.label();
        let after_widen = self.label();
        self.branch(&need_widen, &do_widen, &after_widen);

        self.begin(&do_widen);
        self.emit_join_widen_to_utf16(sink);
        let from_widen = self.block.clone();
        self.jump(&after_widen);

        self.begin(&after_widen);
        let dest_wide = self.value(format!(
            "phi i1 [ {cur_wide}, %{from_work} ], [ true, %{from_widen} ]"
        ));
        let (buf, len, new_len) = self.emit_join_ensure_space(sink, &count, &dest_wide);
        let data = self.string_data_from_ptr(piece_slot, &piece, &word);
        self.instruction(format!(
            "call void @tz.string.put(ptr {buf}, i64 {len}, ptr {data}, i64 {word}, i1 {dest_wide})"
        ));
        let len_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 1"
        ));
        self.instruction(format!("store i64 {new_len}, ptr {len_ptr}"));
        self.jump(&done);

        self.begin(&done);
    }

    fn emit_join_append_integer(&mut self, sink: &str, raw: &str, bits: u16, signed: bool) {
        let wide_val = if bits == 64 {
            raw.to_owned()
        } else {
            let ext = if signed { "sext" } else { "zext" };
            self.value(format!("{ext} i{bits} {raw} to i64"))
        };
        let digits = if signed {
            let neg = self.value(format!("icmp slt i64 {wide_val}, 0"));
            let negated = self.value(format!("sub i64 0, {wide_val}"));
            let magnitude = self.value(format!("select i1 {neg}, i64 {negated}, i64 {wide_val}"));
            let mag_digits =
                self.value(format!("call i64 @tz.integer.digits_u64(i64 {magnitude})"));
            let sign_len = self.value(format!("zext i1 {neg} to i64"));
            self.value(format!("add i64 {mag_digits}, {sign_len}"))
        } else {
            self.value(format!("call i64 @tz.integer.digits_u64(i64 {wide_val})"))
        };
        let wide_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 2"
        ));
        let wide_byte = self.value(format!("load i8, ptr {wide_ptr}"));
        let cur_wide = self.value(format!("icmp ne i8 {wide_byte}, 0"));
        let (buf, len, new_len) = self.emit_join_ensure_space(sink, &digits, &cur_wide);
        let latin1_blk = self.label();
        let utf16_blk = self.label();
        let done = self.label();
        self.branch(&cur_wide, &utf16_blk, &latin1_blk);

        self.begin(&latin1_blk);
        let end = self.value(format!(
            "getelementptr inbounds i8, ptr {buf}, i64 {new_len}"
        ));
        if signed {
            let _ = self.value(format!(
                "call i32 @tz.integer.format(ptr {end}, i64 {wide_val}, i1 true)"
            ));
        } else {
            let _ = self.value(format!(
                "call i32 @tz.integer.digits(ptr {end}, i64 {wide_val}, i32 1)"
            ));
        }
        self.jump(&done);

        self.begin(&utf16_blk);
        let tmp = self.fresh();
        self.allocas
            .push(format!("{tmp} = alloca [40 x i8], align 16"));
        let tmp_end = self.value(format!("getelementptr inbounds i8, ptr {tmp}, i64 40"));
        let written32 = if signed {
            self.value(format!(
                "call i32 @tz.integer.format(ptr {tmp_end}, i64 {wide_val}, i1 true)"
            ))
        } else {
            self.value(format!(
                "call i32 @tz.integer.digits(ptr {tmp_end}, i64 {wide_val}, i32 1)"
            ))
        };
        let written = self.value(format!("zext i32 {written32} to i64"));
        let off = self.value(format!("sub i64 40, {written}"));
        let src = self.value(format!("getelementptr inbounds i8, ptr {tmp}, i64 {off}"));
        let dst = self.value(format!("getelementptr inbounds i16, ptr {buf}, i64 {len}"));
        let word = self.value(format!("or i64 {written}, {LATIN1}"));
        self.instruction(format!(
            "call void @tz.string.copy_as_utf16(ptr {dst}, ptr {src}, i64 {word})"
        ));
        self.jump(&done);

        self.begin(&done);
        let len_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 1"
        ));
        self.instruction(format!("store i64 {new_len}, ptr {len_ptr}"));
    }

    fn emit_join_append_literal(&mut self, sink: &str, text: &StringLiteral) {
        let StringLiteral::Utf16(units) = text else {
            unreachable!("String join literal is UTF-16");
        };
        if units.is_empty() {
            return;
        }
        if units.len() == 1 && units[0] <= 0xFF {
            let byte = units[0] as u8;
            let wide_ptr = self.value(format!(
                "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 2"
            ));
            let wide_byte = self.value(format!("load i8, ptr {wide_ptr}"));
            let cur_wide = self.value(format!("icmp ne i8 {wide_byte}, 0"));
            let (buf, len, new_len) = self.emit_join_ensure_space(sink, "1", &cur_wide);
            let l1_blk = self.label();
            let u16_blk = self.label();
            let done = self.label();
            self.branch(&cur_wide, &u16_blk, &l1_blk);

            self.begin(&l1_blk);
            let dst8 = self.value(format!("getelementptr inbounds i8, ptr {buf}, i64 {len}"));
            self.instruction(format!("store i8 {byte}, ptr {dst8}"));
            self.jump(&done);

            self.begin(&u16_blk);
            let dst16 = self.value(format!("getelementptr inbounds i16, ptr {buf}, i64 {len}"));
            self.instruction(format!("store i16 {byte}, ptr {dst16}"));
            self.jump(&done);

            self.begin(&done);
            let len_ptr = self.value(format!(
                "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink}, i32 0, i32 1"
            ));
            self.instruction(format!("store i64 {new_len}, ptr {len_ptr}"));
            return;
        }
        let (name, word) = self.string_literal(text);
        let slot = self.slot(&Type::String);
        let s0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {name}, 0"
        ));
        let s1 = self.value(format!("insertvalue %tz.string {s0}, i64 {word}, 1"));
        self.instruction(format!("store %tz.string {s1}, ptr {slot}"));
        self.emit_join_append_string_slot(sink, &slot);
    }

    /// PM30: evaluates `expression` (a `string` tail expression inside a `@tz.specialized.join.*`
    /// worker) and appends its units directly into `sink` without heap-allocating temporary
    /// integer strings or bounded concatenations.
    pub(super) fn emit_join_append_expr(&mut self, expression: &TypedExpr, sink: &str) {
        let expression =
            frame::owned_string_identity(expression, self.module).unwrap_or(expression);
        if let Some((arg, bits, signed)) = frame::integer_to_string(expression, self.module) {
            let raw = self.with_temp_scope(|this| this.expression(arg));
            self.emit_join_append_integer(sink, &raw, bits, signed);
            return;
        }
        if let TypedExprKind::String(lit) = &expression.kind {
            self.emit_join_append_literal(sink, lit);
            return;
        }
        if Self::is_bounded_string_concat_chain(expression, self.module)
            && let TypedExprKind::Binary(BinaryOp::Add, left, right) = &expression.kind
        {
            self.emit_join_append_expr(left, sink);
            self.emit_join_append_expr(right, sink);
            return;
        }
        self.with_temp_scope(|this| {
            let (val, frames) = this.frame_inner(expression);
            this.forget_temporary(&val);
            let slot = this.slot(&Type::String);
            this.instruction(format!("store %tz.string {val}, ptr {slot}"));
            this.emit_join_append_string_slot(sink, &slot);
            this.drop_framed(&Type::String, &val, &frames);
        });
    }

    fn emit_join_worker_call(&mut self, call: &BorrowedCall, index: &str, sink_slot: &str) {
        let ClosureTarget { function, .. } = call.target;
        let params = &self.module.functions[function].signature.parameters;
        let mut passed = Vec::with_capacity(params.len() + 1);
        let mut owned_arg_cleanup = Vec::new();
        let idx_str = index.to_owned();
        let values = call.captures.iter().chain(std::iter::once(&idx_str));
        for (value, ty) in values.zip(params) {
            if facts::promoted_param(ty, self.module).is_some() {
                let slot = self.slot_aligned(ty, layout_bound(ty, self.module, true).1);
                self.emit_lifetime_start_unsized(&slot);
                self.instruction(format!("store {} {value}, ptr {slot}", self.ty(ty)));
                owned_arg_cleanup.push(slot.clone());
                passed.push(format!("ptr {slot}"));
            } else {
                passed.push(format!("{} {value}", self.ty(ty)));
            }
        }
        passed.push(format!("ptr {sink_slot}"));
        self.instruction(format!(
            "call fastcc void {}({})",
            call.symbol,
            passed.join(", ")
        ));
        for slot in owned_arg_cleanup.iter().rev() {
            self.emit_lifetime_end_unsized(slot);
        }
    }

    /// PM30: fuses a single-use `[string]` comprehension producer (`NewArray(n, init)` / `Array.init`
    /// / `Array.map` / `mapi` / `mapr`) directly into a single growable Latin-1/UTF-16 output
    /// buffer, eliminating the intermediate `[string]` array and per-element heap strings.
    fn emit_streaming_string_join(
        &mut self,
        sep_arg: &TypedExpr,
        producer_expr: &TypedExpr,
    ) -> String {
        let (leading, length_expr, init_expr) = self
            .extract_join_producer(producer_expr)
            .expect("join producer verified");
        let leading_owned: Vec<(Local, TypedExpr)> = leading.into_iter().cloned().collect();
        let length_expr = length_expr.clone();
        let init_expr = init_expr.clone();

        self.scopes.push(Vec::new());
        let sep_slot = self.materialize_split_ref_to_scope_slot(sep_arg);

        let created_virtual = if leading_owned.is_empty() {
            Vec::new()
        } else {
            self.bind_with_next(&leading_owned, None)
        };

        let length = self.expression(&length_expr);

        // Prefer a `@tz.specialized.join.*` streaming worker when the initializer is a known
        // borrowable closure/function returning `string`.
        let mut is_64bit_int_producer = false;
        let direct_join =
            call_specialization::target(&init_expr, &self.known_closures, self.module)
                .filter(|target| {
                    let func = &self.module.functions[target.function];
                    target.bound + 1 == func.parameters.len()
                        && func.precompiled.is_none()
                        && func.signature.result == Type::String
                        && !func.owned_captures
                        && !func.is_once
                        && self.specializations.can_borrow(*target, self.module)
                })
                .map(|target| {
                    let func = &self.module.functions[target.function];
                    is_64bit_int_producer = Self::is_64bit_int_join_body(&func.body, self.module);
                    self.globals
                        .join_workers
                        .insert((target.function, target.bound));
                    let symbol = format!(
                        "@tz.specialized.join.{}.{}",
                        self.globals.function_name(target.function),
                        target.bound
                    );
                    self.materialize_borrowed_call(&init_expr, target, symbol, &[])
                });
        let direct_normal = if direct_join.is_none() {
            self.prepare_known_call(&init_expr, 1)
        } else {
            None
        };
        let dynamic_callee = if direct_join.is_none() && direct_normal.is_none() {
            Some(self.expression(&init_expr))
        } else {
            None
        };

        // Preserve `n < 0` / `n * 16` `AllocationSize` trap and WASM limited-heap check of the
        // eliminated `[string]` array.
        let arr_bytes = self.allocation_size("%tz.string", &length);
        if self.globals.wasm_limited_heap {
            let is_zero = self.value(format!("icmp eq i64 {length}, 0"));
            let check_bytes = self.value(format!("select i1 {is_zero}, i64 1, i64 {arr_bytes}"));
            self.instruction(format!("call void @tz.wasm.heap_fits(i64 {check_bytes})"));
        }

        // Streaming buffer state `{ %tz.array { ptr buf, i64 cap }, i64 len, i8 wide }`.
        // Field 0 is `%tz.array` at offset 0 so registering it as `Array<ubyte>` in `self.scopes`
        // automatically calls `@tz.free(ptr buf)` if an element initializer jumps out early.
        let sink_slot = self.fresh();
        self.allocas.push(format!(
            "{sink_slot} = alloca {{ %tz.array, i64, i8 }}, align 8"
        ));
        self.instruction(format!(
            "store {{ %tz.array, i64, i8 }} zeroinitializer, ptr {sink_slot}"
        ));
        let byte_arr_ty = Type::Array(Box::new(Type::Integer(8, false)));
        self.scopes
            .last_mut()
            .unwrap()
            .push(drop_plan::Owned::temporary(&sink_slot, &byte_arr_ty));

        let res_slot = self.slot(&Type::String);
        self.instruction(format!("store %tz.string zeroinitializer, ptr {res_slot}"));

        let is_empty = self.value(format!("icmp eq i64 {length}, 0"));
        let non_empty = self.label();
        let after_loop = self.label();
        self.branch(&is_empty, &after_loop, &non_empty);

        self.begin(&non_empty);
        let sep_val = self.value(format!("load %tz.string, ptr {sep_slot}"));
        let sep_word = self.value(format!("extractvalue %tz.string {sep_val}, 1"));
        let sep_len = self.string_count(&Type::String, &sep_word);
        let sep_data = self.string_data_from_ptr(&sep_slot, &sep_val, &sep_word);
        let sep_marked = self.value(format!("and i64 {sep_word}, {LATIN1}"));
        let sep_plain = self.value(format!("icmp eq i64 {sep_marked}, 0"));
        let sep_full = self.value(format!("icmp ne i64 {sep_word}, 0"));
        let sep_utf16 = self.value(format!("and i1 {sep_plain}, {sep_full}"));
        let several = self.value(format!("icmp ugt i64 {length}, 1"));
        let init_wide = self.value(format!("and i1 {sep_utf16}, {several}"));

        // Compute bounded initial capacity without overflowing `i64`.
        let init_cap_l1 = if self.globals.wasm_limited_heap {
            let n_small = self.value(format!("icmp ule i64 {length}, 8192"));
            let clamped_n = self.value(format!("select i1 {n_small}, i64 {length}, i64 8192"));
            let est = self.value(format!("shl i64 {clamped_n}, 3"));
            let at_least = self.value(format!("icmp uge i64 {est}, 64"));
            self.value(format!("select i1 {at_least}, i64 {est}, i64 64"))
        } else {
            let (n_cap, cap_limit, per_base) = if is_64bit_int_producer {
                (262_144i64, 4_194_304i64, 20i64)
            } else {
                (131_072i64, 1_048_576i64, 8i64)
            };
            let n_small = self.value(format!("icmp ule i64 {length}, {n_cap}"));
            let clamped_n = self.value(format!("select i1 {n_small}, i64 {length}, i64 {n_cap}"));
            let sep_small = self.value(format!("icmp ule i64 {sep_len}, 32"));
            let clamped_sep = self.value(format!("select i1 {sep_small}, i64 {sep_len}, i64 32"));
            let per_sum = self.value(format!("add i64 {clamped_sep}, {per_base}"));
            let est = self.value(format!("mul i64 {clamped_n}, {per_sum}"));
            let over = self.value(format!("icmp ugt i64 {est}, {cap_limit}"));
            let capped = self.value(format!("select i1 {over}, i64 {cap_limit}, i64 {est}"));
            let at_least = self.value(format!("icmp uge i64 {capped}, 64"));
            self.value(format!("select i1 {at_least}, i64 {capped}, i64 64"))
        };
        let init_cap_u16 = self.value(format!("shl i64 {init_cap_l1}, 1"));
        let init_cap = self.value(format!(
            "select i1 {init_wide}, i64 {init_cap_u16}, i64 {init_cap_l1}"
        ));
        let init_buf = self.value(format!("call ptr @tz.alloc(i64 {init_cap})"));
        let arr0 = self.value(format!(
            "insertvalue %tz.array zeroinitializer, ptr {init_buf}, 0"
        ));
        let arr1 = self.value(format!("insertvalue %tz.array {arr0}, i64 {init_cap}, 1"));
        self.instruction(format!("store %tz.array {arr1}, ptr {sink_slot}"));
        let init_wide_b = self.value(format!("zext i1 {init_wide} to i8"));
        let wide_ptr0 = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 2"
        ));
        self.instruction(format!("store i8 {init_wide_b}, ptr {wide_ptr0}"));

        let sep_nonempty = self.value(format!("icmp ne i64 {sep_len}, 0"));
        let sep_len_one = self.value(format!("icmp eq i64 {sep_len}, 1"));
        let sep_is_l1 = self.value(format!("icmp ne i64 {sep_marked}, 0"));
        let sep_one_l1 = self.value(format!("and i1 {sep_len_one}, {sep_is_l1}"));
        let sep_byte_slot = self.spill(&Type::Integer(8, false), "0");
        let load_sep_b = self.label();
        let start_loop = self.label();
        self.branch(&sep_one_l1, &load_sep_b, &start_loop);
        self.begin(&load_sep_b);
        let sb = self.value(format!("load i8, ptr {sep_data}"));
        self.instruction(format!("store i8 {sb}, ptr {sep_byte_slot}"));
        self.jump(&start_loop);

        self.begin(&start_loop);
        let piece_slot = (direct_join.is_none()).then(|| self.slot(&Type::String));
        self.array_loop(&length, |emitter, index| {
            let not_first = emitter.value(format!("icmp ne i64 {index}, 0"));
            let write_sep = emitter.value(format!("and i1 {not_first}, {sep_nonempty}"));
            let sep_blk = emitter.label();
            let elem_blk = emitter.label();
            emitter.branch(&write_sep, &sep_blk, &elem_blk);

            emitter.begin(&sep_blk);
            let wptr = emitter.value(format!(
                "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 2"
            ));
            let wb = emitter.value(format!("load i8, ptr {wptr}"));
            let cur_wide = emitter.value(format!("icmp ne i8 {wb}, 0"));
            let not_wide = emitter.value(format!("xor i1 {cur_wide}, 1"));
            let fast_sep = emitter.value(format!("and i1 {sep_one_l1}, {not_wide}"));
            let sep_fast_blk = emitter.label();
            let sep_gen_blk = emitter.label();
            emitter.branch(&fast_sep, &sep_fast_blk, &sep_gen_blk);

            emitter.begin(&sep_fast_blk);
            let (sbuf, slen, snew) = emitter.emit_join_ensure_space(&sink_slot, "1", "false");
            let sb_val = emitter.value(format!("load i8, ptr {sep_byte_slot}"));
            let sdst = emitter.value(format!("getelementptr inbounds i8, ptr {sbuf}, i64 {slen}"));
            emitter.instruction(format!("store i8 {sb_val}, ptr {sdst}"));
            let slptr = emitter.value(format!(
                "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 1"
            ));
            emitter.instruction(format!("store i64 {snew}, ptr {slptr}"));
            emitter.jump(&elem_blk);

            emitter.begin(&sep_gen_blk);
            let (gbuf, glen, gnew) =
                emitter.emit_join_ensure_space(&sink_slot, &sep_len, &cur_wide);
            emitter.instruction(format!(
                "call void @tz.string.put(ptr {gbuf}, i64 {glen}, ptr {sep_data}, i64 {sep_word}, i1 {cur_wide})"
            ));
            let glptr = emitter.value(format!(
                "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 1"
            ));
            emitter.instruction(format!("store i64 {gnew}, ptr {glptr}"));
            emitter.jump(&elem_blk);

            emitter.begin(&elem_blk);
            if let Some(call) = &direct_join {
                emitter.emit_join_worker_call(call, index, &sink_slot);
            } else {
                let piece = if let Some(call) = &direct_normal {
                    emitter.emit_borrowed_call(call, &[index.to_owned()])
                } else {
                    emitter
                        .apply_value(
                            dynamic_callee.as_ref().unwrap(),
                            &init_expr.ty,
                            Some((&Type::I64, index)),
                            true,
                        )
                        .0
                };
                let pslot = piece_slot.as_ref().unwrap();
                emitter.instruction(format!("store %tz.string {piece}, ptr {pslot}"));
                emitter.emit_join_append_string_slot(&sink_slot, pslot);
                emitter.drop_value(&Type::String, &piece);
            }
        });

        // Finalize streaming buffer into `%tz.string` (empty / SSO / heap).
        let final_arr = self.value(format!("load %tz.array, ptr {sink_slot}"));
        let final_buf = self.value(format!("extractvalue %tz.array {final_arr}, 0"));
        let final_cap = self.value(format!("extractvalue %tz.array {final_arr}, 1"));
        let final_len_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 1"
        ));
        let final_len = self.value(format!("load i64, ptr {final_len_ptr}"));
        let final_wide_ptr = self.value(format!(
            "getelementptr inbounds {{ %tz.array, i64, i8 }}, ptr {sink_slot}, i32 0, i32 2"
        ));
        let final_wide_b = self.value(format!("load i8, ptr {final_wide_ptr}"));
        let final_wide = self.value(format!("icmp ne i8 {final_wide_b}, 0"));
        // Transfer buffer ownership out of the cleanup scope.
        self.instruction(format!("store %tz.array zeroinitializer, ptr {sink_slot}"));

        let total_zero = self.value(format!("icmp eq i64 {final_len}, 0"));
        let free_empty = self.label();
        let non_zero = self.label();
        self.branch(&total_zero, &free_empty, &non_zero);

        self.begin(&free_empty);
        self.instruction(format!("call void @tz.free(ptr {final_buf})"));
        self.jump(&after_loop);

        self.begin(&non_zero);
        let do_heap = self.label();
        if self.uses_sso() {
            let max_inl = self.value(format!("select i1 {final_wide}, i64 7, i64 15"));
            let fits_inl = self.value(format!("icmp ule i64 {final_len}, {max_inl}"));
            let do_sso = self.label();
            self.branch(&fits_inl, &do_sso, &do_heap);

            self.begin(&do_sso);
            self.instruction(format!("store %tz.string zeroinitializer, ptr {res_slot}"));
            let total2 = self.value(format!("shl i64 {final_len}, 1"));
            let copy_bytes = self.value(format!(
                "select i1 {final_wide}, i64 {total2}, i64 {final_len}"
            ));
            self.instruction(format!(
                "call void @tz.string.copy_bytes(ptr {res_slot}, ptr {final_buf}, i64 {copy_bytes})"
            ));
            self.instruction(format!("call void @tz.free(ptr {final_buf})"));
            let tot8 = self.value(format!("trunc i64 {final_len} to i8"));
            let tag_base = self.value(format!("select i1 {final_wide}, i8 32, i8 96"));
            let tag = self.value(format!("or i8 {tot8}, {tag_base}"));
            let tag_ptr = self.value(format!("getelementptr inbounds i8, ptr {res_slot}, i64 15"));
            self.instruction(format!("store i8 {tag}, ptr {tag_ptr}, align 1"));
            self.jump(&after_loop);
        } else {
            self.jump(&do_heap);
        }

        self.begin(&do_heap);
        if self.globals.wasm_limited_heap {
            let check_l1 = self.label();
            let after_l1 = self.label();
            self.branch(&final_wide, &after_l1, &check_l1);
            self.begin(&check_l1);
            self.instruction(format!("call void @tz.string.latin1_fits(i64 {final_len})"));
            self.jump(&after_l1);
            self.begin(&after_l1);
        }
        let used2 = self.value(format!("shl i64 {final_len}, 1"));
        let used_bytes = self.value(format!(
            "select i1 {final_wide}, i64 {used2}, i64 {final_len}"
        ));
        let should_shrink = if self.globals.wasm_limited_heap {
            self.value(format!("icmp ugt i64 {final_cap}, {used_bytes}"))
        } else {
            let slack = self.value(format!("lshr i64 {used_bytes}, 3"));
            let limit = self.value(format!("add i64 {used_bytes}, {slack}"));
            let too_slack = self.value(format!("icmp ugt i64 {final_cap}, {limit}"));
            let small_cap = self.value(format!("icmp ult i64 {final_cap}, 1048576"));
            let has_extra = self.value(format!("icmp ugt i64 {final_cap}, {used_bytes}"));
            let small_shrink = self.value(format!("and i1 {small_cap}, {has_extra}"));
            self.value(format!("or i1 {too_slack}, {small_shrink}"))
        };
        let from_heap = self.block.clone();
        let do_shrink = self.label();
        let pack_heap = self.label();
        self.branch(&should_shrink, &do_shrink, &pack_heap);

        self.begin(&do_shrink);
        let shrunk = self.value(format!(
            "call ptr @tz.realloc(ptr {final_buf}, i64 {final_cap}, i64 {used_bytes})"
        ));
        let from_shrink = self.block.clone();
        self.jump(&pack_heap);

        self.begin(&pack_heap);
        let out_ptr = self.value(format!(
            "phi ptr [ {final_buf}, %{from_heap} ], [ {shrunk}, %{from_shrink} ]"
        ));
        let l1_word = self.value(format!("or i64 {final_len}, {LATIN1}"));
        let out_word = self.value(format!(
            "select i1 {final_wide}, i64 {final_len}, i64 {l1_word}"
        ));
        let s0 = self.value(format!(
            "insertvalue %tz.string zeroinitializer, ptr {out_ptr}, 0"
        ));
        let s1 = self.value(format!("insertvalue %tz.string {s0}, i64 {out_word}, 1"));
        self.instruction(format!("store %tz.string {s1}, ptr {res_slot}"));
        self.jump(&after_loop);

        self.begin(&after_loop);
        if let Some(call) = &direct_join {
            self.finish_borrowed_call(call);
        } else if let Some(call) = &direct_normal {
            self.finish_borrowed_call(call);
        } else if let Some(callee) = &dynamic_callee {
            self.drop_value(&init_expr.ty, callee);
        }
        for id in created_virtual {
            self.virtual_concats.remove(&id);
        }
        let scope = self.scopes.pop().unwrap();
        self.drop_scope(&scope);
        self.value(format!("load %tz.string, ptr {res_slot}"))
    }

    /// `String.slice first last text`: `None` unless 0 <= first <= last <= length. The text is the
    /// last parameter, `%p2`, after the two positions `%p0` and `%p1`.
    fn slice_body(&mut self, result: &Type) {
        let Type::Union(id, _) = result else {
            unreachable!("String.slice returns a Maybe")
        };
        let none = self.module.unions[*id]
            .cases
            .iter()
            .position(|(name, _)| name == "None")
            .expect("Maybe.None exists");
        let p0 = self.param_name(0);
        let p1 = self.param_name(1);
        let p2 = self.param_name(2);
        let text = self.value(format!("load %tz.string, ptr {p2}"));
        let word = self.value(format!("extractvalue %tz.string {text}, 1"));
        let data = self.string_data_from_ptr(&p2, &text, &word);
        let length = self.string_count(&Type::String, &word);
        let before = self.value(format!("icmp slt i64 {p0}, 0"));
        let inverted = self.value(format!("icmp slt i64 {p1}, {p0}"));
        let beyond = self.value(format!("icmp sgt i64 {p1}, {length}"));
        let rejected = self.value(format!("or i1 {before}, {inverted}"));
        let invalid = self.value(format!("or i1 {rejected}, {beyond}"));
        let missing = self.label();
        let present = self.label();
        self.branch(&invalid, &missing, &present);
        self.begin(&missing);
        let empty = self.construct_value(result, none, None);
        self.instruction(format!("ret {} {empty}", self.ty(result)));
        self.begin(&present);
        let piece = self.value(format!(
            "call %tz.string @tz.string.slice(ptr {data}, i64 {word}, i64 {p0}, i64 {p1})"
        ));
        let some = self.integer_some(result, &Type::String, &piece);
        self.instruction(format!("ret {} {some}", self.ty(result)));
    }

    /// The constant that holds the text of a string literal, and the length word of the string that
    /// it makes. In the compact form a UTF-16 literal of units that are all at most 0xFF is a
    /// constant of bytes and its word is marked; any other literal is as it always was.
    pub(super) fn string_literal(&mut self, text: &StringLiteral) -> (String, u64) {
        if self.globals.strings == StringForm::Compact
            && let StringLiteral::Utf16(units) = text
            && !units.is_empty()
            && units.iter().all(|unit| *unit <= 0xFF)
        {
            let escaped = units
                .iter()
                .map(|unit| format!("\\{unit:02X}"))
                .collect::<String>();
            let name = self.globals.define_numbered(
                "@tz.literal.",
                format!(
                    "private unnamed_addr constant [{} x i8] c\"{escaped}\"",
                    units.len()
                ),
            );
            return (name, units.len() as u64 | LATIN1);
        }
        (self.string_constant(text), text.len() as u64)
    }

    /// The address of the unit at `index`: the unit itself in a UTF-16 string, and a stack slot
    /// that holds the widened byte in a Latin-1 one. `slot` is an `i16` alloca of the loop.
    pub(super) fn string_unit_pointer(
        &mut self,
        latin1: &str,
        data: &str,
        index: &str,
        slot: &str,
    ) -> String {
        let bytes = self.label();
        let units = self.label();
        let join = self.label();
        self.branch(latin1, &bytes, &units);
        self.begin(&bytes);
        let pointer = self.value(format!(
            "getelementptr inbounds i8, ptr {data}, i64 {index}"
        ));
        let byte = self.value(format!("load i8, ptr {pointer}"));
        let widened = self.value(format!("zext i8 {byte} to i16"));
        self.instruction(format!("store i16 {widened}, ptr {slot}"));
        let from_bytes = self.block.clone();
        self.jump(&join);
        self.begin(&units);
        let pointer = self.value(format!(
            "getelementptr inbounds i16, ptr {data}, i64 {index}"
        ));
        let from_units = self.block.clone();
        self.jump(&join);
        self.begin(&join);
        self.value(format!(
            "phi ptr [ {slot}, %{from_bytes} ], [ {pointer}, %{from_units} ]"
        ))
    }
}

fn mismatch(name: &str, found: usize) -> Diagnostic {
    Diagnostic::of(
        DiagnosticKind::InternalCompactStringRuntime,
        format!(
            "internal compiler error: the compact string runtime found {found} definitions of '{name}' to take over, not 1"
        ),
        Span::default(),
    )
}

/// The symbol that a `define` line defines, from the first `@` to the next `(`.
fn defined_symbol(line: &str) -> Option<&str> {
    let name = line.strip_prefix("define ")?.split_once('@')?.1;
    Some(&name[..name.find('(')?])
}

/// `ir` with the definition of each of `taken` renamed `<name>.utf16` and each of `dropped` removed,
/// and then `layers`, which define the names again. Each name has to be defined exactly once.
fn layered(
    ir: &str,
    taken: &[&str],
    dropped: &[&str],
    layers: &[&str],
) -> Result<String, Diagnostic> {
    let mut text =
        String::with_capacity(ir.len() + layers.iter().map(|layer| layer.len()).sum::<usize>());
    let mut counts = vec![0usize; taken.len() + dropped.len()];
    let mut removing = false;
    for line in ir.split_inclusive('\n') {
        if removing {
            removing = !line.starts_with('}');
            continue;
        }
        let symbol = defined_symbol(line);
        if let Some(index) = symbol.and_then(|symbol| taken.iter().position(|name| *name == symbol))
        {
            counts[index] += 1;
            let name = taken[index];
            text.push_str(&line.replacen(&format!("@{name}("), &format!("@{name}.utf16("), 1));
        } else if let Some(index) =
            symbol.and_then(|symbol| dropped.iter().position(|name| *name == symbol))
        {
            counts[taken.len() + index] += 1;
            removing = true;
        } else {
            text.push_str(line);
        }
    }
    for (name, found) in taken.iter().chain(dropped).zip(counts) {
        if found != 1 {
            return Err(mismatch(name, found));
        }
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for layer in layers {
        text.push_str(layer);
    }
    Ok(text)
}

/// The text of the definition of `name` in `ir`: from its `define` line to the `}` that closes it.
fn definition<'a>(ir: &'a str, name: &str) -> Option<&'a str> {
    let mut start = None;
    let mut offset = 0;
    for line in ir.split_inclusive('\n') {
        match start {
            None if defined_symbol(line) == Some(name) => start = Some(offset),
            Some(begin) if line.starts_with('}') => return Some(&ir[begin..offset + line.len()]),
            _ => {}
        }
        offset += line.len();
    }
    None
}

/// Copies of the integer parsers that read their input as bytes: `<name>.latin1` for each of
/// `INTEGER_COPIED`. A load of a unit becomes a load of a byte and a `zext` that gives the value the
/// name that the load had, and `scan` is the copy that the copies call.
fn latin1_integer_parsers(integer: &str) -> Result<String, Diagnostic> {
    let mut copies = String::new();
    for name in INTEGER_COPIED {
        let original = definition(integer, name).ok_or_else(|| mismatch(name, 0))?;
        for line in original.split_inclusive('\n') {
            let line = line.replacen(&format!("@{name}("), &format!("@{name}.latin1("), 1);
            let line = line.replacen("@tz.integer.scan(", "@tz.integer.scan.latin1(", 1);
            let line = line.replacen(
                "getelementptr inbounds i16, ptr %input,",
                "getelementptr inbounds i8, ptr %input,",
                1,
            );
            match line.trim_start().split_once(" = load i16, ptr ") {
                // A load that claims the alignment of a unit is not true of a byte.
                Some((_, pointer)) if pointer.contains("align") => {
                    return Err(mismatch("an aligned load in an integer parser", 1));
                }
                Some((value, pointer)) => {
                    let indent = &line[..line.len() - line.trim_start().len()];
                    copies.push_str(&format!(
                        "{indent}{value}.byte = load i8, ptr {pointer}{indent}{value} = zext i8 {value}.byte to i16\n"
                    ));
                }
                None => copies.push_str(&line),
            }
        }
        copies.push('\n');
    }
    if copies.contains("i16, ptr %input") {
        return Err(mismatch("an integer parser's load of a unit", 1));
    }
    Ok(copies)
}

type JoinProducer<'e> = (Vec<&'e (Local, TypedExpr)>, &'e TypedExpr, &'e TypedExpr);

/// The runtime call that replaces the body of a standard library function in the compact form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CompactBody {
    Slice,
}

/// The standard library function whose body the compact form replaces with a runtime call that
/// builds a new string (`compact_body`). The effect rule counts such a function as allocating in
/// both forms, so that it does not depend on `TSUZURI_STRINGS`.
pub(crate) fn compact_replacement(function: &CheckedFunction) -> Option<CompactBody> {
    if function.origin.module != ModuleOrigin::Std || function.module != "String" {
        return None;
    }
    let signature = &function.signature;
    match (signature.parameters.as_slice(), function.name.as_str()) {
        ([first, last, Type::Reference(text, false)], "slice")
            if **text == Type::String && *first == Type::I64 && *last == Type::I64 =>
        {
            Some(CompactBody::Slice)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_have_stable_names() {
        assert_eq!(StringForm::DEFAULT, StringForm::Compact);
        assert_eq!(
            StringForm::parse(StringForm::Compact.name()),
            Some(StringForm::Compact)
        );
        for text in ["", "utf16", "UTF16", "latin1", "compact ", "off"] {
            assert_eq!(StringForm::parse(text), None, "{text:?}");
        }
    }

    fn defined(ir: &str) -> Vec<&str> {
        ir.lines().filter_map(defined_symbol).collect()
    }

    fn assert_layer(utf16: &str, compact: &str, taken: &[&str], dropped: &[&str], layer: &str) {
        let before = defined(utf16);
        let after = defined(compact);
        let mut unique = after.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), after.len(), "a definition is repeated");
        for name in taken {
            assert_eq!(
                before.iter().filter(|symbol| *symbol == name).count(),
                1,
                "{name}"
            );
            let original = format!("{name}.utf16");
            assert_eq!(
                after.iter().filter(|symbol| **symbol == original).count(),
                1,
                "{original}"
            );
            assert_eq!(
                after.iter().filter(|symbol| *symbol == name).count(),
                1,
                "{name}"
            );
        }
        for name in dropped {
            assert_eq!(
                before.iter().filter(|symbol| *symbol == name).count(),
                1,
                "{name}"
            );
            assert_eq!(
                after.iter().filter(|symbol| *symbol == name).count(),
                1,
                "{name}"
            );
            assert!(!after.contains(&format!("{name}.utf16").as_str()), "{name}");
        }
        assert!(compact.contains(layer));
    }

    /// The string runtime in each of the shapes that `emit_program_in` assembles.
    fn string_runtimes() -> Vec<(&'static str, String)> {
        let head = [
            include_str!("runtime/string.ll"),
            include_str!("runtime/utf8string.ll"),
        ]
        .concat();
        let portable = |text: &str, from_string: bool| {
            let mut text = text
                .replace(
                    "define internal i1 @tz.string.validate_utf8(ptr",
                    "define internal i1 @tz.string.validate_utf8.portable(ptr",
                )
                .replace(
                    "define internal { i64, i64 } @tz.utf8string.validate_detail(ptr",
                    "define internal { i64, i64 } @tz.utf8string.validate_detail.portable(ptr",
                )
                .replace(
                    "define internal %tz.string @tz.string.from_utf8(ptr",
                    "define internal %tz.string @tz.string.from_utf8.portable(ptr",
                )
                .replace(
                    "define internal %tz.string @tz.string.from_valid_utf8(ptr",
                    "define internal %tz.string @tz.string.from_valid_utf8.portable(ptr",
                )
                .replace(
                    "define internal %tz.string @tz.string.try_from_utf8(ptr",
                    "define internal %tz.string @tz.string.try_from_utf8.portable(ptr",
                );
            if from_string {
                text = text.replace(
                    "define internal %tz.utf8string @tz.utf8string.from_string(ptr",
                    "define internal %tz.utf8string @tz.utf8string.from_string.portable(ptr",
                );
            }
            text
        };
        let v128 = include_str!("runtime/string_v128.ll");
        let cpu = include_str!("runtime/string_cpu.ll");
        let cpu_utf16 = include_str!("runtime/string_cpu_utf16.ll");
        vec![
            (
                "scalar",
                format!("{head}{}", include_str!("runtime/string_scalar.ll")),
            ),
            ("v128", format!("{head}{v128}")),
            ("cpu", format!("{head}{}{cpu}", portable(v128, false))),
            (
                "cpu on x86",
                format!("{head}{}{cpu}{cpu_utf16}", portable(v128, true)),
            ),
        ]
    }

    #[test]
    fn the_string_layer_takes_over_exactly_one_definition_of_each_name() {
        for (shape, utf16) in string_runtimes() {
            for vector in [false, true] {
                for limited in [false, true] {
                    if shape.starts_with("cpu") {
                        assert_eq!(
                            utf16
                                .matches(
                                    "call { i64, i64 } @tz.utf8string.validate_detail.portable("
                                )
                                .count(),
                            1,
                            "{shape}"
                        );
                        assert_eq!(
                            utf16
                                .matches("call { i64, i64 } @tz.utf8string.validate_detail(")
                                .count(),
                            2,
                            "{shape}"
                        );
                    }
                    for sso in [false, true] {
                        let compact = StringForm::Compact
                            .string_runtime(&utf16, vector, limited, sso)
                            .unwrap();
                        assert_layer(&utf16, &compact, STRING_TAKEN, STRING_DROPPED, STRING_LAYER);
                        assert!(
                            compact.contains(if vector { KERNELS_V128 } else { KERNELS }),
                            "{shape} {vector} {sso}"
                        );
                        assert!(
                            !compact.contains(if vector { KERNELS } else { KERNELS_V128 }),
                            "{shape} {vector} {sso}"
                        );
                        // Exactly one `latin1_fits`, the one that the heap's limit asks for.
                        assert_eq!(
                            defined(&compact)
                                .iter()
                                .filter(|name| **name == "tz.string.latin1_fits")
                                .count(),
                            1,
                            "{shape} {vector} {limited} {sso}"
                        );
                        assert_eq!(
                            compact.contains(LATIN1_FITS_LIMITED),
                            limited,
                            "{shape} {vector} {limited} {sso}"
                        );
                        assert_eq!(
                            compact.contains(LATIN1_FITS_UNLIMITED),
                            !limited,
                            "{shape} {vector} {limited} {sso}"
                        );
                        assert_eq!(
                            compact.contains(SSO_RUNTIME_ENABLED),
                            sso,
                            "{shape} {vector} {limited} {sso}"
                        );
                        assert_eq!(
                            compact.contains(SSO_RUNTIME_DISABLED),
                            !sso,
                            "{shape} {vector} {limited} {sso}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_limit_of_a_latin1_string_follows_the_heap_limit_of_the_module() {
        // `--wasm-max-memory` rewrites the line of the limit with the heap's, and the default leaves it.
        let rewritten = with_wasm_heap_limit(LATIN1_FITS_LIMITED.to_owned(), 64 << 20);
        assert!(rewritten.contains("  %latin1_fits = icmp ule i64 %size, 67108832\n"));
        assert!(!rewritten.contains("16777184"));
        assert_eq!(
            with_wasm_heap_limit(
                LATIN1_FITS_LIMITED.to_owned(),
                crate::driver::DEFAULT_WASM_MAX_MEMORY
            ),
            LATIN1_FITS_LIMITED
        );
        // The heap's own limit is what the line copies.
        let heap = include_str!("runtime/heap-wasm.ll");
        assert!(
            heap.lines()
                .any(|line| line == "  %fits = icmp ule i64 %size, 16777184")
        );
        // The kernels and the layer call it and none of them defines it: the form of the module chooses.
        for text in [KERNELS, KERNELS_V128, STRING_LAYER] {
            assert!(text.contains("call void @tz.string.latin1_fits(i64 %length)"));
            assert!(!text.contains("define internal void @tz.string.latin1_fits("));
        }
    }

    #[test]
    fn the_vector_kernels_define_every_scalar_kernel_and_only_the_helpers_more() {
        let scalar = defined(KERNELS);
        let vector = defined(KERNELS_V128);
        for name in &scalar {
            assert!(
                vector.contains(name),
                "{name} is missing from the vector kernels"
            );
        }
        let scalar_tails = vector
            .iter()
            .filter(|name| name.ends_with(".scalar"))
            .count();
        let helpers: Vec<_> = vector
            .iter()
            .filter(|name| !scalar.contains(name) && !name.ends_with(".scalar"))
            .collect();
        assert_eq!(
            helpers,
            [
                &"tz.utf8string.encode_latin1_run",
                &"tz.string.utf8_to_latin1_run"
            ]
        );
        assert!(scalar_tails >= 6, "{scalar_tails}");
        for name in &vector {
            if let Some(original) = name.strip_suffix(".scalar") {
                assert!(scalar.contains(&original), "{name} has no reference");
            }
        }
    }

    #[test]
    fn the_other_layers_take_over_exactly_one_definition_of_each_name() {
        let display = include_str!("runtime/display.ll");
        let compact = StringForm::Compact.display_runtime(display).unwrap();
        assert_layer(display, &compact, DISPLAY_TAKEN, &[], DISPLAY_LAYER);
        let character = include_str!("runtime/character.ll");
        let compact = StringForm::Compact.character_runtime(character).unwrap();
        assert_layer(character, &compact, CHARACTER_TAKEN, &[], CHARACTER_LAYER);
        let integer = include_str!("runtime/integer.ll");
        let compact = StringForm::Compact.integer_runtime(integer).unwrap();
        assert_layer(integer, &compact, INTEGER_TAKEN, &[], INTEGER_LAYER);
        let format = include_str!("runtime/format.ll");
        let compact_format = StringForm::Compact.format_runtime(format).unwrap();
        assert_layer(format, &compact_format, &[], &[], FORMAT_LAYER);
        for name in INTEGER_COPIED {
            assert!(
                defined(&compact).contains(&format!("{name}.latin1").as_str()),
                "{name}"
            );
        }
        assert!(defined(&compact).contains(&"tz.integer.parse.latin1"));
    }

    #[test]
    fn the_latin1_integer_parsers_read_bytes_and_nothing_else_changes() {
        let integer = include_str!("runtime/integer.ll");
        let copies = latin1_integer_parsers(integer).unwrap();
        assert!(!copies.contains("load i16"), "{copies}");
        assert!(!copies.contains("i16, ptr %input"), "{copies}");
        assert!(!copies.contains("@tz.integer.scan("), "{copies}");
        assert_eq!(
            copies.matches("load i8, ptr").count(),
            integer_loads(integer)
        );
        for name in INTEGER_COPIED {
            let original = definition(integer, name).unwrap();
            let copy = definition(&copies, &format!("{name}.latin1")).unwrap();
            // Only the loads, the pointers they read, and the names of the functions differ.
            let rest = |text: &str| {
                text.lines()
                    .filter(|line| !line.contains(" load i") && !line.contains(" zext i8 "))
                    .filter(|line| !line.contains("getelementptr inbounds i"))
                    .filter(|line| !line.starts_with("define "))
                    .filter(|line| !line.contains("@tz.integer.scan"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            assert_eq!(rest(original), rest(copy), "{name}");
        }
    }

    fn integer_loads(integer: &str) -> usize {
        INTEGER_COPIED
            .iter()
            .map(|name| {
                definition(integer, name)
                    .unwrap()
                    .matches(" = load i16, ptr ")
                    .count()
            })
            .sum()
    }

    #[test]
    fn a_missing_or_repeated_definition_is_an_error() {
        let ir = "define internal i1 @f(ptr %p) {\nentry:\n  ret i1 true\n}\n";
        assert!(layered(ir, &["f"], &[], &[""]).is_ok());
        assert!(layered(ir, &["g"], &[], &[""]).is_err());
        assert!(layered(&format!("{ir}{ir}"), &["f"], &[], &[""]).is_err());
        assert!(layered(&format!("{ir}{ir}"), &[], &["f"], &[""]).is_err());
        let renamed = layered(ir, &["f"], &[], &["layer\n"]).unwrap();
        assert_eq!(
            renamed,
            "define internal i1 @f.utf16(ptr %p) {\nentry:\n  ret i1 true\n}\nlayer\n"
        );
        assert_eq!(layered(ir, &[], &["f"], &["layer\n"]).unwrap(), "layer\n");
    }
}
