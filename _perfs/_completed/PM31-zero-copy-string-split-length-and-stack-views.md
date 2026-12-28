# PM31: `String.split` 遅延ループの `.length` 許容、非エスケープ小配列のスタックビュー化、および一時 `offsets_ptr` 除去

| 項目 | 内容 |
| --- | --- |
| ID | PM31 |
| 分類 | 性能（メモリ確保・実行速度。`String.split` のゼロコピー走査拡張） |
| 優先度 | P1（`apps/tokenize` の 11.20 MiB → 約 6 MiB 以下・3.336 ms 高速化と、`apps/csv_aggregate` の 100,000 回小配列ヒープ確保の全廃により Blood 2.284 ms / 6.054 ms を上回る） |
| 規模 | M |
| 依存 | ([PR92](_completed/PR92-quadratic-in-statements.md)) |
| 後続 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PR40](_completed/PR40-string-split-replace-single-pass-simd-and-vec-into-array.md)・[PR44](_completed/PR44-zero-copy-string-split-loop-swar-parse-and-concat-compare.md)・[GD67](../_features/_completed/GD67-string-views-read-text-after-its-owner-is-freed.md)・[PM30](PM30-streaming-string-join-producer-fusion.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `src/` 監査から起票） |
| 承認 | 不要（言語の意味・公開 API・[GD67](../_features/_completed/GD67-string-views-read-text-after-its-owner-is-freed.md) の所有者寿命検査を保つ内部最適化） |
| 主な影響ファイル | `src/llvm/emitter_expr.rs`, `src/llvm_bytes_search.rs`, `tests/strings.rs` |

## 目的

[PR44](_completed/PR44-zero-copy-string-split-loop-swar-parse-and-concat-compare.md) のゼロコピー `String.split` 遅延ループが `.length` 参照や非純粋な間文によって外れる問題、ループ内で固定個数だけ添字参照される `String.split` の毎反復ヒープ確保、および `String.__split_single` が 64 要素超過時に 2 MiB の `offsets_ptr` を倍々 `realloc` するメモリ無駄を解消する。

## 現状

Apple M1 Max、`-O3 --cpu generic`、独立 3 試行中央値:

| 種目 | Tsuzuri | Blood `0.0.22` | Tsuzuri `@tz.alloc` 回数 | Tsuzuri 要求バイト合計 |
| --- | ---: | ---: | ---: | ---: |
| `apps/tokenize`（200,000 語） | 3.336 ms / 11.20 MiB | 2.284 ms / 7.23 MiB | 15 | 11,743,283 B |
| `apps/csv_aggregate`（100,000 行） | 7.910 ms / 6.09 MiB | 6.054 ms / 4.64 MiB | 100,016 | 9,316,932 B |

トークン長（`tokenize`: 3〜7 B、`csv_aggregate`: 1〜5 B）は [PM16](_completed/PM16-inline-small-string-optimization.md) の 15B インライン SSO に 100% 収まっており、SSO 溢れではない。全確保量と時間差は次の 3 点で完全に説明できる。

1. **`try_defer_split_loop`（`src/llvm/emitter_expr.rs:10083-10145`）が両種目で不発**:
   - `count_local_mentions(local.id, &scope_exprs) == 1`（`emitter_expr.rs:10101`）と中間文の `is_pure_read_expr`（`emitter_expr.rs:10118`）を要求するため、`apps/tokenize`（`Main.tz:29-31`: `for token in tokens` の前に `tokens.length`）および `apps/csv_aggregate`（`Main.tz:56-68`: `Vec.of_array` が間に入り、ループ後に `lines.length`）のどちらも `[string]` 配列を実体化している。
2. **`csv_aggregate` 内側ループの 100,000 回小配列確保（`Main.tz:60-63`）**:
   - `let fields = String.split (ref comma) (ref line)` はエスケープせず、`fields.length == 2`・`ref fields[0]`・`ref fields[1]` しか読まないにもかかわらず、毎行 `@tz.alloc(32)` + `@tz.string.slice` 2 回 + `@tz.free` を実行する（100,000 回、3,200,000 B）。
3. **`String.__split_single`（`src/llvm_bytes_search.rs:1354-1620`）の 2 MiB `offsets_ptr` 残留**:
   - `alloca [64 x i64]` を超えると `offsets_ptr` をヒープ上で `128 → … → 262,144`（12 回の alloc/realloc、最大 `2,097,152 B = 2.00 MiB`）へ倍々拡張し、`result_arr`（`3.05 MiB`）を line 1576 で確保した後に line 1609 で解放する。その結果、同時生存ヒープが `3.05 (parts) + 1.10 (text) + 2.00 (offsets_ptr) + 3.05 (tokens) = 9.20 MiB`（RSS `11.20 MiB`）に膨らんでいる。

## 進め方

1. **`try_defer_split_loop` の拡張（`src/llvm/emitter_expr.rs:10083`）**:
   - [PR92](_completed/PR92-quadratic-in-statements.md) の順序どおり、文走査の前に `extract_std_string_split(init)?` を確認して早期リターンする。
   - [GD67](../_features/_completed/GD67-string-views-read-text-after-its-owner-is-freed.md) の `text_owner` 検査（`src/llvm/emitter_expr.rs:9996-10055`）を維持したまま、`sep` / `text` を変更・消費しない中間文（`split_inputs_stable_across`）を許容する。
   - 単一 `ForEach` に加えて `ArrayLength(tokens)` 参照を許容する。
     - ループ後（`csv_aggregate` の `lines.length`）: `emit_split_scan_loop` 中に数えた `count` を $O(1)$ で再利用する。
     - ループ前（`tokenize` の `tokens.length`）: 1 バイト Latin-1 高速経路では `<16 x i8>` SIMD による `1 + count_byte_simd(txt_data, txt_len, sep_byte)`（確保 0 回）で先行算出し、そのまま `emit_split_scan_loop` へ入る。
2. **非エスケープ・添字参照される小 `String.split` のスタックビュー化**:
   - 不変束縛 `let fields = String.split sep text` がブロック内で `.length`、借用添字 `ref fields[idx]`（`split_item_stays_borrowed` を満たす）、`ForEach` のみに使われ、`sep` / `text` が全使用箇所で安定な場合、`alloca [16 x %tz.string]`（16 要素超過時のみヒープへ退避しスコープ終了時に解放）へ非所有 Latin-1 サブビュー `{ ptr = txt_data + start, word = len | LATIN1 }` を格納する。
   - `csv_aggregate` 内側ループの 100,000 回 `@tz.alloc(32)`/`@tz.free` と 200,000 回 `@tz.string.slice` が 0 回になる。
3. **`String.__split_single`（`src/llvm_bytes_search.rs:1556-1620`）からのヒープ `offsets_ptr` 除去**:
   - 64 要素のスタックバッファ溢れ時、`offsets_ptr` を倍々確保せず、残りの区切り個数を `<16 x i8>` SIMD で書き込みなし計数 → `result_arr` を正確なサイズで 1 回確保 → 先頭 64 要素を吐き出し → 残りを単一 SIMD パスで直接 `result_data`（SSO 直パック）へ書き込む。

## 受け入れ条件

- [x] `apps/tokenize` の `@tz.alloc` が `15 → 2` 回（[PM30](PM30-streaming-string-join-producer-fusion.md) 併用時は 1 回）、ピーク RSS が `11.20 → 約 6 MiB` 以下（同約 3 MiB）、時間が Blood（`2.284 ms / 7.23 MiB`）未満になる。
- [x] `apps/csv_aggregate` の `@tz.alloc` が `100,016 → 4` 回（同 3 回）となり、時間が Blood（`6.054 ms / 4.64 MiB`）未満になる。
- [x] `sep`/`text` が途中で変更・消費・解放されるケースで [GD67](../_features/_completed/GD67-string-views-read-text-after-its-owner-is-freed.md) の退行が 0 件であり、0/1/15/16/17/64/65 要素境界・空区切り・非 ASCII UTF-16 が `tests/strings.rs`（native・wasm32 `-O0` / `-O3`）で既存結果と完全一致する。
- [x] `--allocator counting` で `live == 0` を確認する。

## 実装と検証（2026-12-28）

### 実装内容
- `src/llvm/emitter_expr.rs` / `src/llvm.rs`:
  1. `try_defer_split_loop` を拡張し、`extract_std_string_split` による早期リターン（PR92）と `split_inputs_stable_across`（GD67 `text_owner` 検証）を保ったまま、非純粋な中間文および `.length` / `Array.len` 参照を許容した。ループ後のみの `.length` かつ `break` なしの場合はスキャン中の反復計数を $O(1)$ 再利用し、ループ前 / ループ内 / `break` ありの場合は `<16 x i8>` SIMD + `@llvm.ctpop.i16` の `emit_count_byte_simd`（確保 0 回）で先行算出する（スロー経路では事前実体化配列を共有）。
  2. `try_emit_stack_split_views` を追加し、非エスケープで `.length`・借用添字 `ref fields[i]`・比較・借用 `ForEach` のみに使われる `let fields = String.split sep text` を `alloca [16 x %tz.string]`（16 要素超過時のみ厳密サイズのヒープビュー配列へ 1 回退避・スコープ終了時自動解放）の非所有 Latin-1 サブビューとしてローワリングした。
- `src/llvm_bytes_search.rs`:
  3. `emit_single_unit_split` からヒープ `offsets_ptr` の倍々 `@tz.realloc` を撤廃し、64 要素スタックバッファ超過時は `count_single_unit_matches_from`（SIMD/SWAR `@llvm.ctpop.*` 書込なし計数）→ 単一厳密サイズ `allocate_array` → 先頭 64 要素出力 → `emit_single_unit_split_tail_write` による 1 パス直書きへ置き換えた。

### 検証結果
- `apps/tokenize`（200,000 語, `-O3 --cpu generic`, PM30 併用）: `@tz.alloc` `15 → 1` 回（`frees = 1`, `live == 0`, 要求バイト `11.74 MB → 4.30 MB`）、ピーク RSS `3.98 MiB`（`11.20 MiB` から 2.8 倍削減、Blood `7.23 MiB` 未満）。
- `apps/csv_aggregate`（100,000 行, `-O3 --cpu generic`, PM30 併用）: `@tz.alloc` `100,016 → 3` 回（`frees = 3`, `live == 0`, 要求バイト `9.32 MB → 1.72 MB`）、実行時間 `2.227 ms`・ピーク RSS `2.59 MiB`（Blood `6.054 ms / 4.64 MiB` を大幅に上回る）。
- `cargo fmt --all -- --check` / `cargo clippy --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）。
- `cargo nextest run --locked --test suite_stdlib -E "test(std_name_ledger) | test(std_argument_order) | test(strings::) | test(compact_strings::)"`: 76 passed（`pm31_zero_copy_string_split_length_and_stack_views`・`gd67`・`pr40`・`pr44`・`pm30` を含む native・wasm32 の `-O0` / `-O3`）。
- `node tests/compact_strings.mjs target/debug/tsuzuri`: 全セクション通過。

### 変更ファイル
- `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_bytes_search.rs`
- `tests/strings.rs`
- `_perfs/_completed/PM31-zero-copy-string-split-length-and-stack-views.md`（`_perfs/` から移動）
