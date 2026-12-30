# PS20: `Seq` 遅延パイプラインの静的ステートマシン脱仮想化、`step` 出力スロット渡し、`List.to_seq` チャンク遅延走査、および `Seq.to_array` 容量予約

| 項目 | 内容 |
| --- | --- |
| ID | PS20 |
| 分類 | 実行速度（遅延シーケンス `std/Seq.tz` のクロージャ間接呼び出し・毎要素ヒープ確保・先行 `to_array` コピーの解消） |
| 優先度 | P1（`lazy/seq-*` で 1 要素進むごとに仮想 `step` クロージャ呼び出しと状態ボックス更新が発生し、`List.to_seq` が最初にリスト全体を配列へコピーして遅延性を失っている問題を解消する） |
| 規模 | L |
| 依存 | ([C27](../_features/C27-seq-terminal-combinators-and-iter-reduction-window-views.md)) |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-G01、FP-G02、FP-G03、FP-G04、FP-G06）・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[C27](../_features/C27-seq-terminal-combinators-and-iter-reduction-window-views.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-G01, FP-G02, FP-G03, FP-G04, FP-G06 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（`Seq<'a>` の公開型と複数回走査可能な遅延意味論を維持した内部表現・コンパイラ脱仮想化改善） |
| 主な影響ファイル | `std/Seq.tz`, `std/List.tz`, `std/Array.tz`, `src/llvm_simplify.rs`, `tests/suite_stdlib.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- F# 風の複数回列挙可能な遅延シーケンス `Seq<'a>` に残っている 5 つの大きな性能ギャップを解消します。
  1. **FP-G01（静的 `Seq` パイプラインの `Iter` 相当値ステートマシンへの脱仮想化）**:
     - `Seq.of_array`／`of_list`／`init`／`unfold` から始まり、`Seq.map`・`filter`・`take`・`append` 等の既知コンビネータを経て `Seq.fold`・`to_array`・`each`・`find`・`any`（`C27` を含む）で直後に消費される非エスケープ `Seq` パイプラインを、ヒープ確保無しの具体値ステートマシン（`Iter` と同型）へ簡約パスで静的脱仮想化する。
  2. **FP-G02（動的 `Seq` のインプレース状態スロット＋出力先ポインタ `step` ABI）**:
     - 関数境界を越えて動的ディスパッチが必要な `Seq<'a>` についても、1 要素ごとに新しい状態ボックスをヒープ再確保したり巨大な `(State, Maybe<'a>)` を値返しするのではなく、列挙開始（`open`）時に状態スロットを 1 回だけ確保し、各反復の `step(state_ptr, out_elem_ptr) -> bool` が状態をインプレース更新する内部 ABI に統一する（要素ごとのヒープ確保 **0 回**）。
  3. **FP-G03（`List.to_seq`／`Seq.of_list` の真のチャンク遅延走査化）**:
     - 現在 `List.to_seq` が内部で `List.to_array` を呼んで全要素を先行コピーしている問題を改め、リストの現在チャンク参照とチャンク内インデックスだけを状態に持つ $O(1)$ 起動の遅延カーソルにする（`List.to_seq big_list |> Seq.take 5` が全要素コピーせず 5 要素だけ読むようになる）。
  4. **FP-G04**: `Seq.flat_map`（`collect`）および `Seq.append` の内側状態遷移から毎要素のクロージャ再生成を除去し、外側状態＋内側カーソルのフラットな状態レコードで駆動する。
  5. **FP-G06**: 要素数上限または確定長を持つソース（`of_array`・`init n`・`take k`）からの `Seq.to_array` で初期容量を予約し、`Vec` の段階的 `realloc` を削減する。

## 目的

1. 非エスケープの `Seq` パイプライン（`lazy/seq-*`）のヒープ確保を `fold` で **0 回**、`to_array` で **1 回**にし、`Iter`／`Array` 融合と同等の速度にする。
2. 動的に受け渡される `Seq<'a>` でも、要素反復中のヒープ確保回数を $O(N)$ 回から列挙開始時の **1 回**（または小状態スタック配置で 0 回）にする。
3. `List.to_seq xs |> Seq.take k` の計算量を $O(N)$ から **$O(k)$** に修正する。

## 現状と計測

- `List.to_seq` は長大なリストに対して先頭の数件しか読まない遅延用途でも最初に `O(N)` の配列確保・全コピーを行っていた。
- 動的 `Seq` コンビネータ（特に `flat_map`・`append`）は反復ごとにクロージャ呼び出しと状態詰め替えを行っている。

## 変えてはいけない意味

- **`Seq<'a>` の再列挙可能性（re-enumerability）**: 同じ `let s = Seq.map f (Seq.of_array xs)` を 2 回 `Seq.to_array (ref s)`／`Seq.fold ... (ref s)` に渡したとき、2 回とも先頭から独立して全要素が列挙されること（1 回目の走査が `s` 自体の初期シード状態を破壊してはならない。可変状態は各列挙セッションごとに `init_state` から複製・初期化する）。
- `List.to_seq` に所有リストまたは借用リストを渡した際の借用寿命検査（入力リスト生存中の参照安全性）を厳守すること。

## 進め方

### Phase 1: 再列挙可能な `open + step(state_ptr, out_ptr)` 内部表現と `List.to_seq` チャンクカーソル・サイズヒント（FP-G02、FP-G03、FP-G04、FP-G06）
- `std/Seq.tz` の内部表現を「シード環境＋列挙開始時の状態初期化＋インプレース `step` 関数＋オプションサイズヒント」に整理し、`flat_map`・`append`・`to_array` および `List.to_seq` のチャンク直接カーソルを実装する。

### Phase 2: 非エスケープ `Seq` パイプラインの静的ステートマシン簡約（FP-G01）
- `llvm_simplify.rs` で具体コンビネータ連鎖が直接終端関数に消費されるパターンをインライン展開し、仮想 `step` 間接呼び出しと状態ヒープ確保を完全に消去する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `lazy/seq-*` の `-O3` 時間比・命令数比が 1.15 以下になり、非エスケープ `Seq` 集計のヒープ確保が **0 回**になる。
- [ ] 100,000 要素リストに対する `List.to_seq xs |> Seq.take 3 |> Seq.to_array` が元のリスト全体の配列コピーを行わず完了する。
- [ ] 同一 `Seq` 変数を 2 回連続で `fold`／`to_array` する再列挙テストが全コンビネータ（`map`・`filter`・`take`・`append`・`flat_map`・`of_list`）で通過する。
