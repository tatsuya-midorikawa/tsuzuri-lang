# PS22: ネストパターンマッチの決定木 `switch` 統合と最終使用共用体ペイロード・リスト残余の直接ムーブ抽出

| 項目 | 内容 |
| --- | --- |
| ID | PS22 |
| 分類 | 実行速度（`src/llvm_control.rs`・`src/ownership.rs` におけるパターンマッチ分岐木最適化と不要クローンの除去） |
| 優先度 | P1（タプル・ネスト共用体に対する `match` の重複タグ検査と、最終使用であるにもかかわらずガード付き／ネスト分解経路で発生していたペイロード複製を除去する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-E06、FP-E14、FP-E15）・[PR67](_completed/PR67-exhaustive-match-unreachable-default-and-tag-range.md)・[PR68](_completed/PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-E06, FP-E14, FP-E15 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（ガード式の評価順とフォールスルー時の未消費不変条件を厳守した内部パターンマッチ引き下げ改善） |
| 主な影響ファイル | `src/llvm_control.rs`, `src/llvm_list.rs`, `src/ownership.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- パターンマッチが多用される関数型コード（AST 評価器・パーサ・赤黒木バランシング等）の分岐と所有権抽出に関する 3 項目を改善します。
  1. **FP-E06（決定木コンパイルと単一 `switch` 統合）**:
     - `match (a, b)` やネストしたコンストラクタ（`Node(Node(Red, ...), ...)`、`[]`／`[x]`／`x :: y :: rest`）に対し、上から 1 アームずつ線形に同じ外側タグを何度も再検査する引き下げをやめ、Maranget 型の決定木（decision tree）へコンパイルして各位置のタグを **最大 1 回だけ** `switch`（PR67 の `unreachable` default 付き）で検査するようにする。また小さな定数返却テーブル `match tag with | A -> 10 | B -> 20 ...` が LLVM `SimplifyCFG` でルックアップテーブル化される平坦なブロック形を出力する。
  2. **FP-E14（最終使用共用体のネスト／複数フィールド／ガード確定後のゼロクローンムーブ抽出）**:
     - 最終使用の所有共用体 `scrutinee` を分解する際、複数ペイロードや 2 段ネスト分解、あるいはガード条件が成功確定した後のアーム本体への受け渡しで保守的にクローン＋元値ドロップになっていた経路を、ガード評価中は借用参照で読み、アーム確定後にペイロードを直接ムーブ抽出（旧スロットは殻解放のみ）するように統一する。
  3. **FP-E15（複数要素リスト先頭パターン `x :: y :: rest` の単一チャンク高速パスと最終使用転送）**:
     - 2 要素以上の連続先頭分解 `x :: y :: rest` で、現在チャンクに 2 要素以上残っている大半のケース（チャンク容量 32〜64）を 1 回の長さ比較 `rem >= 2` で一気にロード・オフセット `+2` 転送する高速パスを生成する。

## 目的

1. 多アーム・ネスト `match` におけるタグ比較回数と基本ブロック数を最小化する。
2. 所有データ構造を分解して再構築する関数から、不要なペイロードクローン（`String`・部分木・配列のディープコピー）を完全に排除する。

## 現状と計測

- 赤黒木の `balance` や複数タプルの状態遷移 `match (state, token)` では、前段アームが内側パターンで不一致になった後、次アームで再び外側の同じタグを比較する重複分岐が出力されるケースがある。
- ガード付きアーム `| Some s when check (ref s) -> consume s` で、ガード失敗フォールスルーの可能性のためにアーム確定前からクローンが発生しやすい構造になっている。

## 変えてはいけない意味

- **ガード式の評価順序とフォールスルー安全性**: ガード式 `when cond` は上から定義順に評価されなければならず、ガードが `false` を返して次アームへフォールスルーする時点では、`scrutinee` のいかなる所有フィールドもムーブ済み・破棄済みになっていてはならない（ムーブ確定は必ずガード通過後にのみ行う）。
- 網羅性検査・到達不能アーム警告の診断結果を変えないこと。

## 進め方

### Phase 1: ガード通過後ムーブ確定と複数要素リスト先頭パターンの高速パス（FP-E14、FP-E15）
- `llvm_control.rs` でガード評価フェーズ（不変借用束縛）とアーム本体フェーズ（最終使用ムーブ束縛）を分離し、ネスト共用体分解でのクローンを除去する。
- `llvm_list.rs`／`llvm_control.rs` に連続 `cons` パターン `x1 :: x2 :: ... :: rest` の同一チャンク `rem >= k` 一括抽出パスを追加する。

### Phase 2: ネストコンストラクタ・タプル `match` の決定木 `switch` 生成（FP-E06）
- 共通接頭辞タグを持つアーム群を単一 `switch` ノードの下にグループ化する決定木変換を `llvm_control.rs` に実装し、共有アーム本体のコード膨張を防ぐ（ガード失敗時は次の決定木サブノードへジャンプさせる）。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] ネストした共用体・タプルの `match`（ガード付きを含む）で、各タグ位置が 1 パス上で 1 回しか `load`／`switch` されず、最終使用所有ペイロードのクローン回数が **0 回**になる。
- [ ] ガード内で借用参照を読みガード失敗で後続アームへフォールスルーする非 `Copy` 所有権テストが全件通過する。
