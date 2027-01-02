# D35: `std/Bytes.tz` の 18/19 桁高速整数走査ループと 32 ビット ASCII 整数スキャナ API（`read_i32`・`read_u32`・`parse_i32`・`parse_u32`）

| 項目 | 内容 |
| --- | --- |
| ID | D35 |
| 優先度 | P2（`Bytes.read_i64`／`read_u64` の 1 桁ごとの 64-bit オーバーフロー境界比較を削減するとともに、CSV・TSV・ネットワークプロトコルで頻出する 32-bit 整数フィールドのゼロ確保・純粋関数型スキャナを標準提供する） |
| 規模 | S |
| 依存 | [D20](_completed/D20-ascii-integer-byte-parse-and-format.md), [D30](_completed/D30-bytes-zero-copy-split-trim-and-ascii-case-ops.md) |
| 後続 | [PW41](../_perfs/PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR60](../_perfs/_completed/PR60-functional-bulk-bytes-and-scanner-stdlib-combinators.md)・[PS31](../_perfs/PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md)・[PS34](../_perfs/PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](../_perfs/PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` `build` における `Bytes.read_i64` 走査コスト分析および `std/Bytes.tz` API 監査から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | Phase 1（既存 `read_i64`・`read_u64` の内部ループ高速化）は不要。Phase 2（公開関数 4 件 `read_i32`・`read_u32`・`parse_i32`・`parse_u32` の追加）は D-59・D-70 公開シグネチャとして **要承認** |
| 主な影響ファイル | `std/Bytes.tz`, `tests/bytes.rs`, `tests/std_argument_order.rs`, `tests/std_examples.rs`, `_docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- `std/Bytes.tz`（`D20`）の ASCII 10 進整数読み取りを、内部実装（Phase 1）と 32-bit 公開 API 拡充（Phase 2）の 2 段で強化します。
  1. **Phase 1（既存 `Bytes.read_i64`・`Bytes.read_u64` の先頭 18 / 19 桁オーバーフロー検査省略ループ、承認不要）**:
     - 現在の `Bytes.read_i64`（`std/Bytes.tz:27-53`）と `Bytes.read_u64`（`std/Bytes.tz:65-86`）は、1 桁読むたびに 64-bit 定数 `922337203685477580` / `1844674407370955161` との大小・等値比較と分岐を実行し、かつ文字判定も `byte < 48 || byte > 57` の 2 条件で行っている。
     - 任意の 18 桁以下の 10 進数（最大 `999_999_999_999_999_999`）は `i64` 最大値（`9_223_372_036_854_775_807`）に必ず収まり、19 桁以下は `i64u` 最大値に必ず収まる（先行ゼロを除くか、または先頭から最大 18 / 19 バイトの固定上限 `fast_end = Int.min bytes.length (digit_start + 18)` 範囲内では絶対に `i64` / `i64u` をオーバーフローしない）。
     - 先頭 `fast_end` までは `let d = Int.wrapping_sub byte 48` → `if d >= 10 then break` → `acc = acc * 10 + (d as i64u)` のみの軽量ループで走査し、19 桁目（`u64` は 20 桁目）以降が続く入力でのみ従来の厳密オーバーフロー検査ループを実行する。これにより公開 API や FP 側ソースを一切変えずに全呼び出し元を高速化する。
  2. **Phase 2（32-bit 整数スキャナ `read_i32`・`read_u32`・`parse_i32`・`parse_u32` の追加、要承認）**:
     - 頂点 ID・ポート番号・件数・重みなど 32-bit 整数を扱う純粋関数型パーサが、`i64` パース後の範囲検査を別途書かずに `(value, next_offset)` を 1 パスで取得できるよう、`read_i64` / `read_u64` / `parse_i64` / `parse_u64` と完全対称の 32-bit 版 4 関数を追加する（先頭 9 桁はオーバーフロー検査不要の 32-bit 乗加算、10 桁目以降のみ上限 `-2147483648..=2147483647` / `0..=4294967295` を検査）。

## 目的

1. 既存の `Bytes.read_i64`・`Bytes.read_u64`・`Bytes.parse_i64`・`Bytes.parse_u64` の 1 桁あたり命令数を削減する。
2. D-59（最終引数 `bytes: ref [ubyte]`）・D-70（簡潔命名）に準拠した `@no_alloc @no_copy @no_trap @terminates pure` の 32-bit ASCII 整数スキャナを標準ライブラリに揃える。

## 着手条件と停止条件

- **着手条件**: Phase 1 は独立に即着手可能。`tests/bytes.rs` が `PS31` と重なるため、同一トレイン内では `PS31` の後または別ステージで統合し、`_docs/language/05-control-and-expressions.md` を編集する Phase 2 は `PS28` と直列に統合する。Phase 2 は公開 API 承認後に着手する。
- **停止条件**: 先行ゼロが 20 個以上続く入力（例: `"0000000000000000000042"B`）や境界値（`-9223372036854775808`、`9223372036854775807`、`9223372036854775808`、`-2147483648`、`2147483647`、`4294967295`、`4294967296`、符号のみ `"+"B` / `"-"B`、負の `start`）で 1 件でも誤判定やトラップが発生した場合はマージしない。

## 現状と計測

- `dijkstra/tsuzuri_fp` の `build` では CSV 1 行あたり 3 回の整数読み取り＋小数点固定小数読み取りで CPU 時間の **50.3%**（`parse_csv_line` `35.3%`＋`parse_dist100` `15.0%`）を消費しており、頂点番号・距離はいずれも 1〜6 桁の非負 32-bit 整数範囲であるにもかかわらず、毎回 64-bit 符号・上限比較付きの `Bytes.read_i64` を通っている。

## 変えてはいけない意味

1. **既存 `read_i64` / `read_u64` / `parse_i64` / `parse_u64` の完全互換**: 受理する構文（任意個の先行ゼロ、任意の先頭 `+`、`i64` の先頭 `-`、空白・アンダースコア・基数接頭辞の不許可）、停止位置 `next_offset`、およびオーバーフロー時の `Maybe.None` 返却を 1 ケースも変えない。特に `digit_start + 18` を超える位置に数字が続く先行ゼロ入力（`"000000000000000000001"B`）は 2 段目の厳密ループがそのまま引き継いで正しく `Some (1, 21)` を返すこと。
2. **エフェクト保証と標準ライブラリ規約**: 全関数が `@no_alloc`・`@no_copy`・`@no_trap`・`@terminates`・`pure` を満たし、`tests/std_argument_order.rs`（最終引数 `bytes`）および `tests/std_examples.rs` の doc-test 件数検査を通過すること。

## 仕様

### Phase 1（内部高速化、公開 API 不変）
- `Bytes.read_i64`（先頭 `min(bytes.length, digit_start + 18)` バイトの高速ループ＋残り `fast_end ..< bytes.length` の厳密上限検査ループ）
- `Bytes.read_u64`（先頭 `min(bytes.length, digit_start + 19)` バイトの高速ループ＋残り `fast_end ..< bytes.length` の厳密上限検査ループ）
- 両関数に `@no_alloc` を明示する。

### Phase 2（公開 API 追加、要承認）
- `Bytes.read_i32 :: own i64 -> ref [ubyte] -> Maybe<(i32 * i64)>`
- `Bytes.read_u32 :: own i64 -> ref [ubyte] -> Maybe<(i32u * i64)>`
- `Bytes.parse_i32 :: ref [ubyte] -> Maybe<i32>`
- `Bytes.parse_u32 :: ref [ubyte] -> Maybe<i32u>`
- すべて `read_i64` / `read_u64` / `parse_i64` / `parse_u64` と同一の規則（`read_u32` / `parse_u32` は任意の先頭 `+` のみ許容し `-` は `None`、`read_i32` / `parse_i32` は `+` / `-` と `-2147483648..=2147483647` を受理）とする。

## 進め方

### Phase 1: `read_i64`・`read_u64` の 2 段高速ループ化
- `std/Bytes.tz` の `read_i64`・`read_u64` を `for` ループ 2 段（`digit_start ..< fast_end` と `fast_end ..< bytes.length`、`while` 不使用で `@terminates` 維持）に書き換え、18 / 19 / 20 / 25 桁（先行ゼロ含む）の境界テストを `tests/bytes.rs` に追加する。

### Phase 2: 32-bit 整数スキャナ 4 関数の追加と仕様書・`tsuzuri-docs` 同期
- 承認確認後、`std/Bytes.tz` に `read_i32`・`read_u32`・`parse_i32`・`parse_u32`（`@complexity O(n)` と G34 doc-test 付き）を追加する。
- `tests/std_examples.rs` の `Bytes` 件数、`_docs/language/05-control-and-expressions.md`（および統合時 `node scripts/gen-docs.mjs`）、コンパニオンリポジトリ `tsuzuri-docs` の `Bytes` ページを更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/bytes|std_argument_order|std_examples|std_tags/)'`
- `target/debug/tsuzuri test --doc std --filter Bytes.`
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri bytes`

## 受け入れ条件

- [ ] `Bytes.read_i64`・`Bytes.read_u64` が `i64::MIN`・`i64::MAX`・`i64::MAX + 1`・`u64::MAX`・`u64::MAX + 1`・25 桁先行ゼロ付き数値・空スライス・符号単独のすべてで既存結果と完全一致し、1〜8 桁整数読み取りの実行命令数が減少する。
- [ ] （Phase 2 承認時）`Bytes.read_i32`・`Bytes.read_u32`・`Bytes.parse_i32`・`Bytes.parse_u32` が `@no_alloc @no_copy @no_trap @terminates pure` を満たし、`i32::MIN`（`-2147483648`）・`i32::MAX`（`2147483647`）・`2147483648`（`None`）・`-2147483649`（`None`）・`u32::MAX`（`4294967295`）・`4294967296`（`None`）の全境界テスト、doc-test、`std_argument_order`、仕様書整合検査を通過する。
