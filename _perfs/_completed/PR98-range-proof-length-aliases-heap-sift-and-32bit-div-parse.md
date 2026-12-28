# PR98: 範囲証明の拡張（長さエイリアス・`Bytes.find` 事後条件・4 分木ヒープ）、32-bit 除算縮小、および特化 `u64`/`i64` SWAR 整数解析

| 項目 | 内容 |
| --- | --- |
| ID | PR98 |
| 分類 | 性能（境界検査除去・算術命令縮小・整数パース高速化） |
| 優先度 | P1（`std/Regex`・`RegexEngine`・`PriorityQueue`・`Dijkstra` の残留境界検査と `graph_bfs` の 64-bit 除算、`format_join` / `csv_aggregate` の 1〜7 桁・20 桁整数解析オーバーヘッドを一括解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PR15](PR15-loop-slack-margin-bounds-proofs.md)・[PR33](PR33-indirect-for-range-and-monotone-shrinking-index-bounds.md)・[PR44](PR44-zero-copy-string-split-loop-swar-parse-and-concat-compare.md)・[PR58](PR58-priority-queue-owned-pop-hole-sift-and-tournament.md)・[GA91](../../_features/_completed/GA91-let-rec-group-entry-facts.md)・[D34](../../_features/_completed/D34-regex-simd-teddy-flat-dfa-and-onepass-captures.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `src/` 監査から起票） |
| 承認 | 不要（トラップ条件・数値意味論・公開 API を変えない内部最適化） |
| 主な影響ファイル | `src/ranges.rs`, `src/ranges_flow.rs`, `src/ranges_intervals.rs`, `src/llvm_ranges.rs`, `src/llvm/emitter_expr.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_control.rs`, `src/runtime/integer_compact.ll`, `std/PriorityQueue.tz`, `tests/bounds_checks.rs`, `tests/integer_ranges.rs` |

## 目的

Blood `v0.0.22` との比較（`algorithm/regex` `0.834 vs 1.117 ms`、`algorithm/dijkstra` `2.858 vs 3.419 ms`、`apps/graph_bfs` `4.175 vs 4.666 ms`、`apps/format_join` / `csv_aggregate`、`control/integer128_mix`）の調査で特定した、コンパイラ範囲証明・除算幅縮小・整数パースの取りこぼしを一括で解消する。

## 現状と根本原因

1. **`let len = text.length` で `PR15` スラック窓証明が完全に失効する**:
   - `length_root`（`src/ranges.rs:1611-1623`）は構文上の `TypedExprKind::Length` / 直接 `Array.len`・`Vec.len` のみ認識し、`facts.fixed` の不変ローカルエイリアスを解決しない。
   - 結果、`benchmarks/algorithm/regex/tsuzuri/RegexEngine.tz:1358, 1428` および `std/Regex.tz:2934-2984, 3025-3063` の `while p >= 0 && p + 16 <= len do` / `while p < len do` で `window_term`（`src/ranges.rs:1808-1848`）が `None` を返し、全 `text[p]`・`Simd.load text p` に境界検査が残留している。
2. **`Bytes.find` / `find_from` の `Some idx` 事後条件が未登録**:
   - `src/ranges_flow.rs` / `src/ranges_intervals.rs` が `0 <= idx < bytes.length` を種付けしないため、`Dijkstra.tz:140` などの下流スライス・添字が未証明になる。
3. **2 分木・4 分木ヒープの `sift_down_hole` と `PriorityQueue.push_mut`**:
   - `std/PriorityQueue.tz:82-116`・`Dijkstra.tz:288-328` の `let mut hole = 0`（`hole = best_i` で再代入）に対し `hole >= 0` の帰納的非負性と `(hole <<< k) + 1 < count - c`（`count <= view.length`）が証明できず、各レベル 5 回の境界検査が残留。
   - `PriorityQueue.push_mut`（`std/PriorityQueue.tz:311`）のみスワップ版 `sift_up`（3 ロード + 3 ストア/段）を呼び、[PR58](PR58-priority-queue-owned-pop-hole-sift-and-tournament.md) の `sift_up_hole`（1 ロード + 1 ストア/段）を使っていない。
4. **32-bit に収まる 64-bit `/`・`%` と狭幅 `for` ループの冗長 `@llvm.assume`**:
   - `apps/graph_bfs`（`Main.tz:215`）は被除数が `[0, 2^32-1]`、除数が `[1, 1_000_000]` と証明可能だが 800,000 回の 64-bit `urem i64` を実行する。
   - `narrow_range_loop`（`src/llvm_control.rs:437-446`）は始点・終点が静的に `[T::MIN, T::MAX]` 内に収まる `for` ループでも毎反復 `@llvm.assume` を出力して最適化を妨げる。
5. **1〜7 桁整数パースが SWAR を通らず、20 桁 `u64` で毎回 `udiv i64 %limit, 10` を実行**:
   - `@tz.integer.parse.latin1`（`src/runtime/integer_compact.ll:5-158`）は `8 <= len` 未満（`apps/csv_aggregate` の 100%）でスカラーループへ落ち、20 桁 `u64`（`apps/format_join` の 45.8%）では `lead.last.check`（line 94）で動的 `udiv i64 %limit, 10` を実行し、全呼び出しが `alloca i64` と `@tz.integer.scan.latin1`（`src/runtime/integer.ll:433-489`）を経由している。

## 進め方

### Phase 1: 境界検査除去の拡張と `PriorityQueue.push_mut` のホールシフト化
- `src/ranges.rs`（`length_root`・`window_term`・`upper_term`）で、`root` が `facts.stable` に属する場合に `facts.fixed` 不変ローカルが `Length(root)` と等価または上界拘束されることを解決する。
- `src/ranges_flow.rs` で `Bytes.find`・`find_from`・`rfind`・`rfind_from` の `Some idx` 腕に `0 <= idx < bytes.length` を種付けする。
- 帰納的非負 `hole >= 0`（`hole = (hole <<< k) + c` 再代入で保存）と `count <= view.length` からの `first + c < view.length` 導出を `src/ranges_flow.rs` / `src/ranges_intervals.rs` に追加し、`std/PriorityQueue.tz:311` の `push_mut` を `sift_up_hole` に切り替える。

### Phase 2: 32-bit 除算縮小と `narrow_range_loop` 冗長 `@llvm.assume` 除去
- `src/llvm_ranges.rs` / `src/llvm/emitter_expr.rs` で、範囲事実により両被演算子が `[0, u32::MAX]` に収まる 64-bit `udiv`/`urem`（および非負 `sdiv`/`srem`）を `i32` に縮小して `zext` で戻す（`0` 除算トラップ条件はそのまま保持）。
- `src/llvm_control.rs:437-446`（`narrow_range_loop`）で、開始・終了式が既に狭幅整数型の `[T::MIN, T::MAX]` 内にあるときループ本体内の `@llvm.assume` を省略する。

### Phase 3: 特化レジスタ戻り `{ i64, i1 }` `u64`/`i64` 10 進 Latin-1 高速パーサ
- `src/llvm/emitter_builtins.rs:1502-1607` から `alloca i64`・`@tz.integer.scan.latin1` をバイパスする高速経路 `@tz.integer.parse_u64.latin1` / `parse_i64.latin1`（先頭バイトが `'1'..'9'` または単一 `'0'` のときのみ進入）を追加し、長さ別に展開する:
  - `1..=3` 桁: 分岐なしアンロール積算
  - `4..=7` 桁: `i32` 4 バイト SWAR ＋ 0〜3 バイト末尾
  - `8..=19` 桁: ループなし `i64` 8 バイト SWAR（1〜2 回）＋末尾
  - `20` 桁（`u64`）: 8B SWAR×2 ＋ 3 桁 ＋ コンパイル時定数 `u64::MAX / 10`（`1844674407370955161`、余り `5`）判定（`udiv` 全廃）
- 符号・`'_'`・`0x`/`0b`・非数字を含む入力は既存の `@tz.integer.parse.latin1` へフォールバックし、意味論を 100% 保持する。

## 受け入れ条件

- [x] `let len = text.length` を用いたループおよび `std/PriorityQueue.tz` `sift_down_hole` の境界検査が IR 上で除去され、`Bytes.find` の `Some idx` 添字が境界検査なしになる。
- [x] `apps/graph_bfs` の `urem i64` が `urem i32` に縮小され、`narrow_range_loop` の冗長 `@llvm.assume` が消える。
- [x] `u64`/`i64` 10 進パースの 1〜20 桁境界値（`0`, `u64::MAX`, `u64::MAX + 1`, `i64::MIN`, `i64::MAX`, `0x`, `_` 混入）が既存パーサと全件一致する。
- [x] `tests/bounds_checks.rs`・`tests/integer_ranges.rs`・`tests/priority_queue.rs`・`tests/integers.rs` が native / wasm32 の `-O0`・`-O3` で通過する。

## 実装と検証（2026-12-28）

- **Phase 1**:
  - `src/ranges.rs` / `src/ranges_intervals.rs` / `src/ranges_flow.rs`: `length_aliases`・`length_upper_roots` による不変長さエイリアス／上界拘束の解決、`Bytes.find` / `find_from` / `find_byte2` / `find_byte3` / `rfind` の `Maybe.Some idx` 腕への `0 <= idx < bytes.length` 種付け、帰納的非負 `non_negative_mut` および条件式上界伝播（`expr_bounds`）・非カウント窓による `expr_in_bounds` 証明を追加。
  - `src/llvm/emitter_expr.rs`: 全長スライス（`start.is_none() && end.is_none()`）の自明な `0 <= len && len <= len` 境界ガードを省略。
  - `std/PriorityQueue.tz`: `sift_down_hole` の書き込みを境界証明済みの `view[hole] = ...` へ変更し、`sift_down_hole` の IR トラップを 0 化。`push_mut` / `push` は [PR58](PR58-priority-queue-owned-pop-hole-sift-and-tournament.md) D1 と既存 `tests/priority_queue.rs` の非 `Copy`・`Drop` 契約（`Ord<'priority>` のみ）を維持するため `Copy` 制約は追加せず、`sift_up<const NAN: bool>` 特殊化＋先頭要素の NaN 判定による `sift_up::<false>` 高速経路と `index == 0` 早期スキップを導入。
- **Phase 2**:
  - `src/ranges_intervals.rs` / `src/llvm/emitter_expr.rs`: 両被演算子が `[0, u32::MAX]` 内に証明された 64-bit `/`・`%` を `udiv i32` / `urem i32`＋`zext` へ縮小（`RangeFlags::Proven` で有効、`Audit` で範囲検証、`Off` で 64-bit 維持）。
  - `src/llvm_control.rs`: `narrow_range_loop` の毎反復冗長 `@llvm.assume` を削除。
- **Phase 3**:
  - `src/runtime/integer_compact.ll` / `src/llvm/emitter_builtins.rs` / `src/llvm.rs`: コンパクト文字列 `i64`/`i64u` 用レジスタ戻り `{ i64, i1 }` 高速パーサ `@tz.integer.parse_u64.latin1`・`@tz.integer.parse_i64.latin1`（1〜3 桁アンロール、4〜7 桁 `i32` SWAR＋末尾、8〜19 桁 `i64` SWAR＋末尾、20 桁 `u64` 定数 `1844674407370955161` 余り `5` 判定、`alloca`/`udiv`/`scan` バイパス）と `cold noinline` フォールバック `@tz.integer.parse_64.slow` を追加。
- **検証**:
  - `sh scripts/check-runtime-includes.sh`: 74 files tracked。
  - `cargo fmt --all -- --check` / `cargo clippy --workspace --lib --bins -- -D warnings`: 通過。
  - `cargo nextest run --locked --lib ranges::`: 32/32 passed、`integers_are_parsed`: 1/1 passed。
  - `cargo nextest run --locked --test suite_numeric` (`bounds_checks::` / `integer_ranges::` / `integers::`): 56/56 passed（PR98 回帰テスト 3 件追加、native/wasm32 `-O0`/`-O3`）。
  - `cargo nextest run --locked --test suite_stdlib priority_queue::`: 6/6 passed。
  - IR 確認: `Dijkstra.sift_down` トラップ `8 → 0`、`PriorityQueue.sift_down_hole` トラップ `2 → 0`、`apps/graph_bfs` の `urem i64 → urem i32`、`narrow_range_loop` の `@llvm.assume` 0 件、`parse_u64.latin1`/`parse_i64.latin1` の `udiv`/`alloca` 0 件。
- **変更ファイル**: `src/ranges.rs`, `src/ranges_intervals.rs`, `src/ranges_flow.rs`, `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_control.rs`, `src/runtime/integer_compact.ll`, `std/PriorityQueue.tz`, `src/llvm/tests.rs`, `tests/bounds_checks.rs`, `tests/integer_ranges.rs`, `tests/integers.rs`, `_perfs/_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md`（文書更新不要：言語仕様・公開 API 変更なし）。
