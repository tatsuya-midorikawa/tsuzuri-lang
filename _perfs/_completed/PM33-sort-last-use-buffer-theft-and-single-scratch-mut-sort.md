# PM33: `Array.sort_with` / `sort_by` の最終使用バッファ引き継ぎと単一スクラッチ `sort_*_mut`

| 項目 | 内容 |
| --- | --- |
| ID | PM33 |
| 分類 | 性能（メモリ確保・ピーク RSS・実行速度。安定ソートの入力複製除去） |
| 優先度 | P2（`apps/record_sort` のピーク RSS を 10.52 → 約 7.47 MiB へ 3.05 MiB 削減しつつ 3.790 ms をさらに短縮し、`Array.sort_with_mut` / `sort_by_mut` の一時領域を `2n → 1n` に半減する） |
| 規模 | S |
| 依存 | ([PR77](_completed/PR77-pipeline-last-use-copies.md)), ([GB53](../_features/_completed/GB53-nan-inside-keys-breaks-library-orders.md)) |
| 後続 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PR34](_completed/PR34-sort-with-comparator-call-allocations.md)・[PR37](_completed/PR37-merge-sort-copy-zeroinit-elision-and-small-run-insertion.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `src/` 監査から起票） |
| 承認 | 不要（比較順序・安定性・公開 API 不変） |
| 主な影響ファイル | `src/llvm/emitter_expr.rs`, `src/llvm_bulk.rs`, `src/check/builtins.rs`, `std/Array.tz`, `tests/arrays.rs` |

## 目的

安定ソート `Array.sort_with` / `sort_by` で入力配列が最終使用・非エスケープのとき無条件の入力複製（`n` 要素）を省いてバッファを引き継ぎ、`Array.sort_with_mut` / `sort_by_mut` の二重確保（`2n`）を `1n` スクラッチに削減する。

## 現状

`benchmarks/apps/Main.tz:91-92` の `apps/record_sort`（`size = 200,000`、`sizeof(Item) = 16 B`、Apple M1 Max、`-O3 --cpu generic`）:

| 実装 | 時間 (ms) | ピーク RSS (MiB) | `@tz.alloc` 回数 | 要求バイト合計 |
| --- | ---: | ---: | ---: | ---: |
| Tsuzuri | 3.790 | 10.52 | 3 | 9,600,000 B |
| Blood `0.0.22` | 10.279 | 6.13 | — | — |

速度では Tsuzuri（[PR37](_completed/PR37-merge-sort-copy-zeroinit-elision-and-small-run-insertion.md) ping-pong マージソート）が Blood の 2.71 倍高速だが、RSS に `4.39 MiB` の差がある。

1. `stable_array_sort`（`src/llvm_bulk.rs:2421`）は `ref ['a]` 引数に対し無条件に `self.clone_value(&array_type, array_value)`（`3,200,000 B = 3.05 MiB`）を実行し、以後使われない元の `items`（`3.05 MiB`）と `scratch`（`3.05 MiB`）と合わせて 3 面同時に生存する。
2. `Array.sort_with_mut` / `sort_by_mut`（`std/Array.tz:1984-1999`）は `sort_with`（`2n` 確保）＋ `overwrite` で実装されており、インプレースソートにもかかわらず `2n` を一時確保している。

### `n/2` スクラッチを採用しない理由

ping-pong マージの `scratch` を `n/2` 要素の左ラン退避方式に変えると追加で `1.53 MiB` 減るが、14 パス × 1.6 MB = 22.4 MB の余分な `memcpy` が増え約 `+0.5〜0.8 ms` 悪化する。最終使用バッファ引き継ぎは速度（`3.79 → 約 3.45 ms`）と RSS（`10.52 → 約 7.47 MiB`）の両方を同時に改善する厳密なパレート改善であり、`docs/language/05-control-and-expressions.md` の比較スケジュールも不変に保てる。

## 進め方

1. `src/llvm/emitter_expr.rs:5958-5984`（`Builtin::ArraySortBy | Builtin::ArraySortWith`）で、入力 `array` が次のいずれかを満たし、`closure_unaffected_by(comparator, &[array])` が成り立つ場合、`clone_value`（`src/llvm_bulk.rs:2421`）の代わりに入力バッファをそのまま `data` として消費する。
   - `Frame::Array` ではない所有一時値（`BorrowOperand` の右辺値）
   - `!borrowed_locals.contains(&id)` かつ `Frame::Array` ではない静的ローカルの最終使用（`last_uses` / `drop_plan.dead_after`）であり、ソーススロットを `DropPlan` 上で移動済みにマークできる場合
   - `element.needs_drop` の型は真の move 成立時のみ引き継ぐ（要素の二重解放・複製を防止）。
2. `Array.sort_with_mut` / `sort_by_mut`（`std/Array.tz:1984-1999`）を、排他スライスを `1n` スクラッチで直接整列する経路へ接続する。
3. [PR77](_completed/PR77-pipeline-last-use-copies.md) 完了後は `items |> Array.sort_with cmp` のパイプライン形でも自動的に引き継ぎが効く。

## 受け入れ条件

- [x] `apps/record_sort` で `@tz.alloc` が `3 → 2` 回（`9.60 MB → 6.40 MB`）、ピーク RSS が `10.52 → 約 7.47 MiB` へ減少し、実行時間が非退行または改善する。
- [x] `Array.sort_with_mut` / `sort_by_mut` の一時確保が `2n → 1n` に半減する。
- [x] 引き継ぎ不可のケース（ソート後も `items` を読む、比較クロージャが `items` を参照、`Frame::Array` スタック配列）で安全に複製が残ること、および `needs_drop` 要素で二重解放・リークがないことを `tests/arrays.rs`（`--allocator counting`・ASan・native/wasm32 `-O0` / `-O3`）で確認する。

## 実装と検証（2026-12-28）

- **最終使用借用解析（`src/last_use.rs`）**:
  - `LastUses::borrows_last_at`（`borrow_last_uses`）を追加。`Call` / `BinaryOp::Pipe` の `call_borrowed_roots` 拡張直前の post-call `live` に対して配列ローカル共有借用の最終使用を判定し、同期ソート（`Array.__sort_with` / `Array.__sort_with_value` と 2 引数転送ラッパー `Array.sort_with`）の配列引数を B1 承認することで、他引数やクロージャに捕捉されない最終使用配列を安全に識別（既存の `reads`・`DropPlan`・`copies::sites` は不変）。
- **安定ソート引き継ぎ＆単一スクラッチ（`src/llvm_bulk.rs`, `src/llvm/emitter_expr.rs`, `src/check.rs`, `src/check/builtins.rs`, `src/capabilities.rs`, `src/effects.rs`, `src/pinned_rules.rs`, `src/llvm.rs`, `src/llvm_concurrency.rs`, `src/call_specialization.rs`, `src/ownership/checker_body.rs`, `std/Array.tz`, `tests/std_name_ledger.rs`）**:
  - `SortBufferMode`（`CloneInput` / `StealOwned` / `InPlaceMut`）を `stable_array_sort` に導入し、マージスクラッチ確保を `length > 16` に遅延（`<= 16` 要素は 0 スクラッチ）。
  - `try_emit_array_sort_call`（直接・カリー化・`BorrowOperand` より前で処理）および `try_emit_array_sort_pipe` で、`Array.sort_with` / `Array.__sort_with` / `Array.__sort_with_value` の最終使用ローカル・所有一時右辺値（`indices keys.length` や `make_items n` を含む）を引き継ぎ（ローカル時はスロット 0 埋め + `make_dynamic` + `moved_slots` 登録、`Frame::Array`・静的定数配列・後続読み取り・比較クロージャ参照・ループ再利用時は安全に複製）。
  - プライベート組込み `Builtin::ArraySortWithMut`（`Array.__sort_with_value_mut`）を追加し、`Array.sort_with_mut` を `1n` 単一スクラッチ（奇数パスのみ `llvm.memcpy` 書き戻し、`<= 16` は 0 確保）へ移行。`Array.sort_by_mut` を `order` サイクル分解のインプレース置換へ移行し、要素型 `'a` の一時配列確保を 0 化（`5 → 3` 確保）。
- **検証結果**:
  - `cargo fmt --all -- --check`・`cargo clippy --workspace --lib --bins -- -D warnings` 通過。
  - ユニットテスト（`capabilities::`, `last_use::`, `honors_the_exact_specialization_limit` 全 17 件）・`TSUZURI_DROP_PLAN=audit` 下の `suite_stdlib`（`arrays::`, `std_name_ledger`, `std_argument_order` 全 77 件、新規 `pm33_sort_buffer_theft_and_single_scratch_mut_sort` 含む Native / Wasm32 `-O0`/`-O3`）・`std/Array.tz` ソート doc テスト（25/25）通過。
  - `apps/record_sort`（`size = 200,000`, `-O3 --cpu generic`, Apple Silicon）: `@tz.alloc` `3 → 2` 回（ユーザー要求 `6,400,000 B`、`frees=2`, `live=0`, ASan/UBSan エラー 0）、実行時間 `3.790 ms → 3.027 ms`、ピーク RSS `10.52 → 7.72 MiB`。
