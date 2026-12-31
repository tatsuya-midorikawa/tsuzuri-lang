# PS21: 分割統治 2 分岐再帰の片側末尾ループ化・所有リストの 2 段アンロール末尾ループ・相互再帰 SCC ループ化と範囲伝播

| 項目 | 内容 |
| --- | --- |
| ID | PS21 |
| 分類 | 実行速度（`src/self_tail.rs`・`src/ranges_entry.rs`・`src/llvm_list.rs` における高度な再帰関数のループ化・範囲証明・不要リターンチェック除去） |
| 優先度 | P1（二分探索木走査・クイックソート等の 2 分岐再帰の呼び出し半減、所有リスト走査のチャンク内高速ループ化、相互再帰ステートマシンの単一ディスパッチループ化を実現する） |
| 規模 | L |
| 依存 | ([PS02](_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)) |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-E02、FP-H03、FP-E07、FP-E08、FP-E09、FP-E10、FP-E11、FP-E12、FP-E13、FP-E23）・[PR68](_completed/PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md)・[PR69](_completed/PR69-self-tail-loop-normalization-before-analyses.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-E02, FP-H03, FP-E07, FP-E08, FP-E09, FP-E10, FP-E11, FP-E12, FP-E13, FP-E23 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（浮動小数点非変換・評価順序・スタックガード安全性を維持した内部再帰最適化） |
| 主な影響ファイル | `src/self_tail.rs`, `src/ranges_entry.rs`, `src/llvm_list.rs`, `src/llvm_escape.rs`, `src/llvm.rs`, `tests/suite_codegen.rs`, `tests/stack_overflow.mjs` |

## 実装者向け早見

- 単一自己末尾再帰（`PS02`）を超える 10 種類の再帰・リスト走査パターンを高速化します。
  1. **FP-H03（リスト末尾再帰のチャンク内内側ループ ＋ チャンク遷移外側ループ 2 段化）**:
     - `v :: rest` でリストを 1 要素ずつ辿る自己末尾再帰ループ（借用 `PS02` および所有 PR68）を、「外側ループで現在チャンクの `{ data_ptr, start, len, next_chunk }` を取り出し、**内側ループは単純な連続スライス添字 `for idx in start..len` で一気に走り切る**（所有リストでチャンク完走時にのみチャンク解放）」2 段ループへ引き下げ、1 要素ごとのチャンク境界チェック・オフセット書き戻しを除去して内側ループの SIMD ベクトル化を可能にする。
  2. **FP-E02 / FP-E09（2 分岐木構造再帰の片側末尾ループ化と小深さアンロール）**:
     - `Node(l, v, r) -> calc l + v + calc r`（整数結合演算または `unit` 走査）で、左部分木のみ再帰呼び出しして右部分木 `r` をループ変数へ代入して反復する片側末尾ループ化（呼び出し回数 50% 削減、FP-E02）と、葉直前の 1 段展開による葉呼び出し削減（FP-E09）を導入する。
  3. **FP-E07 / FP-E11（相互末尾再帰 SCC の単一関数ステートマシンループ化とエスケープ解析精緻化）**:
     - パーサやオートマトンで頻出する `even` / `odd` 風の相互末尾再帰（強連結成分 SCC 内）を単一ワーカー関数の `switch` ループへ統合して定数スタック化し（FP-E07）、再帰引数を通じて循環するだけの非エスケープ参照を `llvm_escape.rs` で非エスケープと判定する（FP-E11）。
  4. **FP-E08 / FP-E10 / FP-E12 / FP-E13 / FP-E23**:
     - 再帰呼び出し全体で不変な引数（読み取りテーブル・設定レコード・コールバック）をワーカー関数シグネチャから外して外側ラッパまたはレジスタ固定にする不変引数ホイスト（FP-E08）、再帰エントリでの値範囲伝播（`0 <= lo <= hi <= len` 等）の相互再帰・分割統治への拡張による配列境界検査消去（FP-E10）、スタック残量ガード検査を 1 段ごとではなく $K$ 段アンロール／フレームサイズ比例で間引く軽量化（FP-E12）、小入力メモ化／線形漸化式の検出可能な定数畳み込み・動的計画ループ化（対象を純粋無副作用整数関数に限定、FP-E13）、および自己再帰内部ワーカーへの `fastcc`＋内部リンケージ徹底（FP-E23）を行う。

## 目的

1. リストを `v :: rest` 再帰で走査するコードが、`Array` ループに近い連続メモリ走査＋SIMD ベクトル化性能に到達するようにする。
2. 二分探索木走査（`tree/*`）や相互末尾再帰オートマトン、分割統治（二分探索・クイックソート等の配列インデックス再帰）の関数呼び出しコスト・スタックガードコスト・境界検査コストを大幅に削減する。

## 現状と計測

- `lists/sum-rec` は `PS02` で単一ループ化された後も、1 要素ごとに「現在チャンクの残り要素があるか／次チャンクへ進むか」の分岐が残ると SIMD ベクトル化が効かないため、FP-H03 の 2 段ループ化が効果を発揮する。
- 再帰関数の先頭ごとに入るスタックガード比較と不変引数のレジスタ退避は、`tree/sum` 等の小ボディ高頻度再帰で命令数の大きな割合を占めている。

## 変えてはいけない意味

- **スタックオーバーフロー安全性（E14）**: スタックガード検査を間引く場合（FP-E12）でも、ガードページ（OS／`tzroutine` の予約ガード領域）を飛び越えるフレームサイズを決して許さず、上限到達時は必ず未定義クラッシュではなく正規のスタックオーバーフロートラップを発火させること。
- 2 分岐再帰の片側ループ化（FP-E02）で副作用やトラップの発生順序（左部分木 → 根 → 右部分木の in-order／pre-order）を一切変えないこと、および浮動小数点演算を再結合しないこと。

## 進め方

### Phase 1: リスト `v :: rest` ループの 2 段チャンクスライスループ化と不変再帰引数ホイスト・`fastcc`（FP-H03、FP-E08、FP-E23）
- `self_tail.rs`／`llvm_list.rs` で借用・最終使用所有リストの末尾ループを外側チャンクループ＋内側連続配列ループへ展開する。
- 自己再帰関数の不変パラメータをワーカーから括り出し、`internal fastcc` で出力する。

### Phase 2: 2 分岐木再帰の片側ループ化・相互末尾再帰 SCC 統合・再帰境界範囲証明・ガード軽量化（FP-E02、FP-E07、FP-E09〜E13）
- 評価順序保存を満たす 2 分岐再帰の右枝ループ化と、同一モジュール内相互末尾再帰のディスパッチループ統合を実装する。
- `ranges_entry.rs` の再帰引数範囲不動点を分割統治インデックスへ広げ、小フレーム再帰のスタックガード検査を安全範囲で軽量化する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_numeric --test suite_ownership`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/tzroutine.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `lists/sum-rec` の内側チャンクループが逆アセンブルでベクトル化され、`lists-owned/imp-borrow` と同等（またはそれ以上）の速度になる。
- [ ] 相互末尾再帰 `even 10_000_000` がスタックオーバーフローせず完了し、無限非末尾再帰は `stack_overflow.mjs` どおり正規トラップする。
- [ ] `tree/*` ベンチマークの命令数と実行時間が短縮する。
