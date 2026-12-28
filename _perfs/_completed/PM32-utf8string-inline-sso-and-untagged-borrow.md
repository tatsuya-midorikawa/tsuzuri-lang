# PM32: 所有 `utf8string`（`%tz.utf8string`）の 15 バイトインライン SSO と無タグ `ref utf8string` 借用解決

| 項目 | 内容 |
| --- | --- |
| ID | PM32 |
| 分類 | 性能（メモリレイアウト・確保削減） |
| 優先度 | P2（所有 `utf8string` の 1〜15 バイト短文字列ヒープ確保を 0 回にし、`ref utf8string` 走査の無分岐性を維持したまま UTF-8 トークン・JSON/パス処理の確保と RSS を削減する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PM16](_completed/PM16-inline-small-string-optimization.md)・[PR30](_completed/PR30-validated-utf8string-fast-decode-and-single-pass-io.md)・[GA78](../_features/_completed/GA78-const-utf8string-of-str-lone-surrogate.md)・[GB75](../_features/_completed/GB75-lone-surrogate-trap-kind.md)・[PR88](_completed/PR88-interpolation-many-holes-compile-time.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `src/` 監査から起票） |
| 承認 | 承認済み（2026-12-25、D-78）: D1（案 A）。64-bit ターゲット（native / `wasm64`）における所有 `utf8string` 16B ディスクリプタ内 `bit 61` インライン SSO（1〜15B）と借用境界での無タグ `{ ptr, i64 }` 解決を導入する。外部 C ABI・`wasm32` 表現は不変 |
| 主な影響ファイル | `src/llvm_strings.rs`, `src/runtime/utf8string.ll`, `src/llvm/emitter_expr.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_bulk.rs`, `src/llvm_abi.rs`, `scripts/lldb/tsuzuri_lldb.py`, `src/runtime/tsuzuri.natvis`, `docs/architecture/04-ownership-and-lowering.md`, `tests/zutf8string.rs` |

## 目的

[PM16](_completed/PM16-inline-small-string-optimization.md) が `Type::String`（`%tz.string`）に導入した 15 バイトインライン SSO を、64-bit ターゲット（native / `wasm64`）の所有 `utf8string`（`%tz.utf8string`）へ水平展開し、短い UTF-8 文字列のヒープ確保をゼロにする。

## 現状

- `%tz.utf8string = type { ptr, i64 }`（16 B、アライン 8、`src/llvm.rs:3671`、`src/llvm_layout.rs:386`）は、`field 1` に `NicheKind::NegativeLength { base: -1 }` を持つ（`src/llvm_layout.rs:584-592`）。
- しかし `@tz.utf8string.allocate`（`src/runtime/utf8string.ll:21-31`）は非空文字列で無条件に `@tz.alloc` を呼ぶ。`PM16` の SSO 分岐は `*ty == Type::String` に限定されている（`src/llvm_strings.rs:451, 480`、`drop_value` `src/llvm/emitter_expr.rs:4439-4454`、`clone_value` `src/llvm/emitter_expr.rs:4634-4655`）。
- 一方、`ref string`（`ptr`）とは異なり、**`ref utf8string` はディスクリプタ値渡し（`is_descriptor_ref() == true`、`src/llvm.rs:7139`）の `{ ptr, i64 }` として下降される**（`Utf8String.try_borrow` 等のゼロコピー `[ubyte]` サブスライス借用に対応するため）。

## 設計

1. **内部表現（64-bit のみ。`wasm32` は `{ ptr, i64 }` に 4B パディングがあるため無効のまま）**:
   - 所有 `Type::Utf8String` の長さ `1..=15 B` をオフセット `0..15` にインライン格納し、バイト 15（`word1 >> 56`）を `0x20 | len` とする（`bit 61 = INLINE`、`bit 63 = 0` で `Maybe<utf8string>::None` の `{ null, -1 }` ニッチを完全保持）。
   - 未使用バイトは 0 埋めし、2 つのインライン `utf8string` 同士の `@tz.utf8string.equal` を 2 回の 64-bit レジスタ `icmp eq` にする。
2. **無タグ `ref utf8string` 借用解決**:
   - 所有 `utf8string` スロットから `ref utf8string` 借用を作る**境界で 1 回だけ** `{ ptr = select(is_inl, slot_ptr, raw_ptr), i64 = select(is_inl, inl_len, raw_len) }` へ展開する。
   - これにより `Utf8String.as_bytes`・`find`・`slice`・`decode_step`・`String.from_utf8`（`cpp/utf8_roundtrip` で既に Tsuzuri `0.0830 ms` vs Blood `0.0920 ms`）などの全 `ref utf8string` 消費者は無タグ・無分岐のまま（長文字列の退行 0%）。
3. **外部 C ABI / デバッガ整合**:
   - `export def` の C ABI 戻り値（`src/llvm_abi.rs:1855`）で `@tz.utf8string.to_heap` により正規化する。
   - `scripts/lldb/tsuzuri_lldb.py`・`src/runtime/tsuzuri.natvis`・`docs/architecture/04-ownership-and-lowering.md` を同期更新する。

## 決定事項

- **D1（承認済み: 2026-12-25、[GUIDE D-78](../_features/GUIDE.md#d-78-wave-29-の要承認事項-2-件の承認pm32d33)、案 A 採用）**: 64-bit ターゲットにおける所有 `utf8string` 16B ディスクリプタ内 `bit 61` インライン SSO と借用境界での無タグ `{ ptr, i64 }` 解決を導入する。`wasm32` の表現と外部 C ABI（`export` / `import`）は変えない。なお 24B ディスクリプタ拡張（案 B）は 16B 要素密度と既存 ABI を維持するため不採用とした。

## 受け入れ条件

- [x] 長さ `0, 1, 14, 15` バイトの所有 `utf8string`（`of_str`・`slice`・`trim`・`split`）のヒープ確保が native / `wasm64` で 0 回になる（`16` バイト以上は従来どおりヒープ確保）。
- [x] `Maybe<utf8string>` のサイズ（16 B）と `None` ニッチ、`cpp/utf8_roundtrip` の性能が維持され、長文字列に対する退行がない。
- [x] `tests/zutf8string.rs`・`tests/debugger_static.mjs`・`wasm64` `-O0` / `-O3`・ASan/UBSan・`--allocator counting` が通過し、C ABI 往復でヒープ正規化される。

## 実装と検証（2026-12-28）

- **ランタイム（`src/runtime/utf8string.ll`, `src/runtime/string_compact.ll`, `src/runtime/debug.ll`, `src/runtime/debug-windows.ll`）**:
  - 64-bit ターゲット（`@tz.string.sso_enabled() == true`: native / `wasm64`）で所有 `%tz.utf8string`（16 B）の `1..=15 B` をオフセット `0..15` に 0 埋め格納し、バイト 15（`word1 >> 56`）へ `0x20 | len`（`bit 61 = INLINE`, `bit 63 = 0`）を刻むインライン SSO を実装。
  - `@tz.utf8string.new` / `@tz.utf8string.to_heap` / `@tz.utf8string.concat` / `@tz.utf8string.append` / `@tz.utf8string.concat_into` / `@tz.utf8string.from_string`（`<= 15` 単位のゼロ確保 SSO 高速パス、単独サロゲートトラップ保持）および SSO 対応 `@tz.utf8string.equal`（両者インライン時は 2 レジスタ `icmp eq`）・`@tz.utf8string.compare` を追加。
  - `debug.ll` / `debug-windows.ll` の `@tz.debug.write` をインライン SSO 対応・インライン時 `@tz.free` スキップへ更新。
- **コンパイラ下降（`src/llvm_strings.rs`, `src/llvm/emitter_expr.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_bulk.rs`, `src/llvm_abi.rs`, `src/llvm_frame.rs`, `src/llvm_display.rs`, `src/llvm_control.rs`, `src/llvm.rs`, `src/effects.rs`）**:
  - `resolve_utf8_ref_from_ptr` を導入し、`TypedExprKind::Borrow`・`prepare_operand`・`borrowed_element`（`Anchor.read`, `RwMutex.with_read`, `Parallel.map_ref`, `Array.mapr`, `Vec.at`, `compare`/`hash`/`display`）の借用境界で 1 回だけ無タグ `{ ptr, i64 }` ディスクリプタへ解決。全 `ref utf8string` 消費者は無分岐のまま維持。
  - `Utf8StringFromSlice` / `Utf8StringFromValidSlice`・`u8$"..."` 補間・`drop_value`・`clone_value`・`ToString<utf8string>`・`console_main`・`Debug.print`・`seq` パターンマッチ・`Frame::Buffer` をインライン SSO 対応。
  - `Utf8String.to_bytes`（`src/llvm_bulk.rs`, `src/effects.rs`）および C ABI `export def` 戻り値（`src/llvm_abi.rs`）で `@tz.utf8string.to_heap` によりヒープ正規化。
- **デバッガ・設計書・テスト（`scripts/lldb/tsuzuri_lldb.py`, `src/runtime/tsuzuri.natvis`, `docs/architecture/04-ownership-and-lowering.md`, `tests/strings.rs`, `tests/zutf8string.rs`, `tests/debugger_static.mjs`）**:
  - `sh scripts/check-runtime-includes.sh`（74 files）・`cargo fmt --all -- --check`・`cargo clippy --workspace --lib --bins -- -D warnings` 通過。
  - `suite_stdlib` + `suite_ffi`（`strings::`, `compact_strings::`, `zutf8string::`, `host_abi::`, `std_name_ledger`, `std_argument_order` 全 91 テスト、Native / `wasm32` / `wasm64` `-O0`/`-O3`、0-alloc 厳密検証・16 B `Maybe<utf8string>` ニッチ検証・C ABI ラウンドトリップ含む）通過。
  - `node tests/debugger_static.mjs target/debug/tsuzuri`・`node tests/compact_strings.mjs target/debug/tsuzuri`・`node benchmarks/run-cpp.mjs target/debug/tsuzuri --quick --cpu generic`（`utf8_roundtrip` 含む）通過。
