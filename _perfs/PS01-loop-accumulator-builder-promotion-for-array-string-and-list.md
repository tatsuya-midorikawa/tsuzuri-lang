# PS01: ループ・`fold`・末尾再帰における配列・文字列・リスト累積の容量倍増ビルダへの単一パス自動昇格

| 項目 | 内容 |
| --- | --- |
| ID | PS01 |
| 分類 | 実行速度（$O(N^2)$ 累積の $O(N)$ 自動変換：配列末尾連結・文字列連結／補間・`List.cons`＋`List.rev` の統一ビルダ昇格） |
| 優先度 | P0（`push-append/fold-append` の **1,367〜1,430 倍**、`format-fold/fold-interp` の **72.8〜75.0 倍**、および手続き型を含む Mach-O 1 MiB 超の文字列連結 $O(N^2)$ 劣化を一挙に線形時間へ解消する最重要項目） |
| 規模 | L |
| 依存 | ([PS12](PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md)) |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A01、FP-A02、FP-L06、FP-H04 のアキュムレータ変換部）・[GA28](../_features/_completed/GA28-macos-realloc-doubling-retains-freed-large-blocks.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A01, FP-A02, FP-L06, FP-H04（ループ内 `List.cons`＋出口 `List.rev` 変換部） |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（ループ実行中の一時的な最大確保容量が現行の exact-size 再確保より最大 2 倍（幾何平均約 1.5 倍）になるため、D-76 に従いピーク RSS と実行時間の実測値を提示した上で承認を得る） |
| 主な影響ファイル | `src/llvm_simplify.rs`, `src/llvm_strings.rs`, `src/llvm.rs`, `tests/suite_stdlib.rs`, `tests/compact_strings.mjs` |

## 実装者向け早見

- 配列構造体（`{ ptr, len }`）や文字列ヘッダに暗黙のスラック領域を混ぜず（Exact-size 配列不変条件と GA28 の Mach-O 大ブロック保持対策を維持）、**ループ・`fold`・自己末尾再帰の内部だけでアキュムレータを容量付きビルダ表現（`Vec`／文字列ビルダ）に昇格させ、ループ出口で元の型へ確定させる単一パス**を実装します（FP-A01、FP-A02、FP-L06、FP-H04）。
- 同一の変換基盤で次の 3 パターンを統一処理します。
  1. **配列末尾連結（FP-A01、FP-L06）**: `acc = Array.append (ref acc) [x]`／`fold (\acc x -> Array.append ...)` → ループ内 `Vec.push`（または `Vec.extend_slice`）＋出口 `Vec.__into_array`（`len < cap` のとき `@tz.realloc` で exact-size へ縮小、`src/check.rs:2572`）。
  2. **文字列末尾連結・補間（FP-A02）**: `fold (\acc x -> acc + ...)`／`$"{acc}..."` **および手続き型の `let mut out = ""; for ... { out = out + ... }`／`out = $"{out}..."`** → 容量倍増（1.5〜2 倍）の内部文字列ビルダ（compact string の Latin-1 1 B/文字 → UTF-32 4 B/文字昇格に対応）＋出口での確定。これにより Mach-O で 1 MiB を超えて GA28 の移動パスに入った場合も、再確保・コピー回数が $O(N)$ 回から **$O(\log N)$ 回**へ激減し、ランタイムのヒープ保持量を増やさずに手続き型・関数型の双方で 2 乗時間が解消される。
  3. **`List.cons` 蓄積＋出口 `List.rev`（FP-H04 代替）**: ループ内で `acc = x :: acc` のみを行い出口直後で `List.rev acc` している形 → ループ内 `Vec.push`＋出口での単一チャンク `[|T|]` 確定（非 `Copy` 要素は `PS12` の単一チャンク一括移動組み込みを利用、`PS12` 完了前は `Copy` 要素または `List.of_vec` 対象に限定）。

## 目的

1. `push-append/fold-append`（1,367〜1,430 倍、$N=8,000$ で 14.3 ms vs 0.010 ms）と `format-fold/fold-interp`（72.8〜75.0 倍）を線形時間（1 倍前後）へ短縮する。
2. Mach-O（macOS）で 1 MiB を超える大文字列をループ連結した際に GA28 の強制新領域移動によって発生する手続き型・関数型共通の $O(N^2)$ コピーを、ランタイム変更なしで $O(N)$ に解消する。
3. 既存の全配列操作（`Array.length`・スライス・FFI・シリアライズ）のメモリ表現を 1 ビットも変えずに安全に高速化する。

## 現状と計測

- `Array.append` は毎回 `len_a + len_b` ちょうどの新規配列を確保して全要素をコピーするため、$N$ 回反復で $\Theta(N^2)$ 要素コピーになる。
- `@tz_string_concat`／文字列補間は in-place `realloc` が効く間も毎回 `realloc` を呼び、さらに macOS で 1 MiB を超えると GA28（libmalloc `LARGE` 領域のフリーリスト滞留回避）が毎回 `malloc + memcpy + free` へ切り替えるため完全な $\Theta(N^2)$ になる。

## 変えてはいけない意味

- **適用条件の厳密化**: アキュムレータ変数 `acc` は、各反復の更新式の**先頭（左辺）オペランドに最終使用としてちょうど 1 回だけ現れ、右辺・後続の補間プレースホルダ・分岐外へのエスケープに一切現れない場合**にのみ変換する。
  - 例: `Array.append (ref acc) (ref acc)` や `$"{acc},{String.length acc}"`（連結と同一式内で旧 `acc` を再参照する形）は対象外として元の意味を厳密に保つ。
- 上限付き線形ヒープの `wasm32` で、倍増予約によって「元コードなら収まったが変換後だけ OOM トラップになる」境界変化を避けるため、初期実装では上限付きヒープの `wasm32` を対象外とする（または残りヒープ上限でクランプする）。
- ループ途中でトラップや早期 `break`／`return` が発生した際、昇格中の `Vec`／文字列ビルダバッファが確実に解放（または早期 `return` 値として縮小確定）されること。
- Compact string のエンコーディング遷移（ASCII／Latin-1 のみの間に非 Latin-1 コードポイントが追加された際の 4 B 幅への widening）が `String` と 100% 同一結果を返すこと。

## 進め方

### Phase 1: アキュムレータ単一左辺使用のパターン検出と配列 `Vec` 昇格（FP-A01、FP-L06）
- 正規化後のループ（`while`／`for`・簡約後の `fold`・`self_tail` ループ化後の末尾再帰）に対し、初期値と各反復の更新式が単一左辺最終使用のアキュムレータ条件を満たすかを判定する解析を追加する。
- 配列末尾追加（`Array.append`）を `Vec` 確保＋`Vec.push`／`Vec.extend_slice`＋出口 `Vec.__into_array` へ変換する。

### Phase 2: 文字列ビルダ昇格（`fold` および手続き型 `mut` 連結）と `List.cons`＋`List.rev` 昇格（FP-A02、FP-H04）
- `src/llvm_strings.rs` に容量付き内部文字列ビルダ操作（Latin-1／UTF-32 両対応、1.5〜2 倍成長、出口縮小確定）を追加し、`fold`・末尾再帰・手続き型 `let mut s` の末尾連結および先頭 `$"${acc}..."` 補間を昇格させる。
- 出口が `List.rev` に直結する `List.cons` アキュムレータを `Vec.push`＋単一チャンク確定へ変換する。

### Phase 3: ピーク RSS と 2 段階 $N$ スケーリング計測（D-76）
- $N = 8,000$／$N = 64,000$ および 2 MiB 超文字列（macOS）で変換前後の実行時間・命令数・`max_rss` を実測して記録する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `push-append/fold-append` と `format-fold/fold-interp` の `-O3` 時間比・命令数比が 1.2 以下になり、$N$ を 2 倍にしたときの実行時間が線形（約 2 倍）にスケールする。
- [ ] macOS で合計 4 MiB の文字列を 1 行ずつループ連結するテストが数ミリ秒オーダーの線形時間で完了する。
- [ ] `$"{acc},{String.length acc}"`・`Array.append (ref acc) (ref acc)`・早期脱出・非 `Copy` 配列要素での解放数テストおよび `compact_strings.mjs` が全件通過する。
