# PS18: `PriorityQueue` 4 分ヒープの `Array.replace_in` 2 段階シフト、`SmallVec.extend_slice` の `Array.blit` 化、`Json` 逆順構築排除、および名前特別扱い台帳の一般化

| 項目 | 内容 |
| --- | --- |
| ID | PS18 |
| 分類 | 実行速度（標準ライブラリ `std/PriorityQueue.tz`・`std/SmallVec.tz`・`std/Json.tz` の高速化と `std_name_ledger.rs` `Performance` フック削減） |
| 優先度 | P2（非 `Copy` 優先度付きキューの 3 要素スワップ往復、`SmallVec` の要素単位追記、`Json` パース／変換の逆順再構築、およびコンパイラ内の標準ライブラリ名ハードコード 8 件を整理する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-K18、FP-K19、FP-K20、FP-K21、FP-K23）・[PR98](_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md)・[PX08](_completed/PX08-paired-style-benchmarks-and-special-case-ledger-test.md)・[GE16](../_features/_completed/GE16-stdlib-borrow-and-capability-ledger-regressions-after-slop-audit.md) |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-K18, FP-K19, FP-K20, FP-K21, FP-K23 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（新しい内部プリミティブは追加せず既存の `Array.replace_in`・`Array.blit`・`Vec.reverse` で実装し、`SmallVec.of_array` の参照要素寿命（GE16・GB52）を完全に保護する） |
| 主な影響ファイル | `std/PriorityQueue.tz`, `std/SmallVec.tz`, `std/Json.tz`, `tests/std_name_ledger.rs`, `tests/suite_stdlib.rs` |

## 実装者向け早見

- 補助データ構造・シリアライザ・コンパイラ名前特別扱いの 5 項目を安全に改善します。
  1. **FP-K18（実機検証済みの `Array.replace_in` 2 段階方式 ＋ Floyd ボトムアップ探索）**:
     - `PriorityQueue`（4 分ヒープ、PR98）で新しいホール移動プリミティブは不要であり、**比較だけで最終挿入位置を決めてから既存の `Array.replace_in` で経路上の要素を 1 つずつ送る 2 段階方式**を適用する。
     - `sift_down` では**フロイド法（最小の子だけを葉まで辿り、葉から親へ上向きに `v` との比較で停止位置を確定させてから `Array.replace_in` 1 パスで回転させる）**を採用することで、1 段あたりの要素比較回数を `4 → 3 回`、要素書き込み回数を `Array.swap_in` の `3 回 → 1 回` に同時削減する。
     - `sift_up` では 4 分ヒープの深さが最大 $\lceil \log_4 2^{63} \rceil \le 32$ 段である性質を利用し、親に対する子オフセット `0..3` を 2 ビットずつ単一の `i64` レジスタにパックしてヒープ確保 0 回で経路を記録し `Array.replace_in` でシフトする。
  2. **FP-K19（修正案 — `extend_slice` のみ `Array.blit` 化）**:
     - `SmallVec.of_array` は参照を含む要素型で `Array.blit` に置き換えると `E1013`（GE16・GB52 の借用要素制限）を起こすため現状の所有要素ムーブを維持し、既に `T: Copy` 制約を持つ **`SmallVec.extend_slice` のインライン容量内分岐のみを `Array.blit` 一括コピーに置き換える**。
  3. **FP-K20**: `std/Json.tz` の独自 `reversed` ヘルパを標準の `Vec.reverse`／順方向 `Vec` 構築へ統一し、`list_of`・`try_fold` 配列／オブジェクト構築での逆順一時リスト生成と二重走査を除去する。
  4. **FP-K21**: `tests/std_name_ledger.rs`（PX08）に登録されている `Performance` 分類の標準ライブラリ名ハードコードフック（8 件）を監査し、一般の型・属性・エフェクト規則で代替可能なものを一般化してユーザー定義型にも同じ最適化が効くようにした上で台帳上限を引き下げる。
  5. **FP-K23**: `std/` 全体の小規模ホットヘルパに対する `@inline` およびゼロ確保不変条件を持つ関数への `@no_alloc` 付与漏れを棚卸しし、意図せぬヒープ確保混入をコンパイル時に防止する。

## 目的

1. `PriorityQueue`（特に非 `Copy` 要素および大サイズレコード要素）の `push`・`pop` における比較回数とメモリ書き込み量を削減する。
2. `SmallVec.extend_slice` のインライン追記を `memcpy` 相当にし、`Json` コレクションデコードの中間反転コピーを除去する。
3. コンパイラが標準ライブラリの関数名文字列に依存している `Performance` 特別扱いを減らし、最適化の一般性を高める。

## 現状と計測

- `std/PriorityQueue.tz` の `sift_up`／`sift_down` は現在 1 段移動するたびに `Array.swap_in`（3 回の要素書き込み）を実行しており、`sift_down` では各段で最小子選定 3 回＋親比較 1 回の計 4 回比較している。
- `tests/std_name_ledger.rs` は `Performance` 分類の名前特別扱いを追跡しており、一般規則への昇格余地がある。

## 変えてはいけない意味

- **`SmallVec.of_array` が参照要素（`[ref T]`）や関数要素を受け取れる既存仕様（GE16・GB52）を絶対に壊さないこと**。
- `PriorityQueue` の比較順序・重複優先度要素に対するヒープ条件と、速度改善が実測で確認された場合のみ採用する方針（整数・文字列の双方で `push`／`pop` を計測）を守ること。
- `tests/std_name_ledger.rs` の分類ルールを緩めず、削減した分だけ許可リストを厳格化すること。

## 進め方

### Phase 1: `PriorityQueue` の Floyd `sift_down`＋2-bit 経路 `sift_up`、`SmallVec.extend_slice`、`Json` の最適化（FP-K18〜K20）
- `std/PriorityQueue.tz` に `Array.replace_in` ベースの 2 段階シフトを実装し、`i64` および `String` 要素でヒープ不変条件と実行時間を検証する。
- `SmallVec.extend_slice` インライン分岐の `Array.blit` 化と `std/Json.tz` の順方向 `Vec` 化を実装する。

### Phase 2: `std_name_ledger.rs` `Performance` フックの一般化と `std/` の `@no_alloc`/`@inline` 整備（FP-K21、FP-K23）
- 名前フックを一般規則へ置き換えて `std_name_ledger.rs` を更新し、`std/` のゼロ確保関数に `@no_alloc` を追加する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test std_name_ledger --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `PriorityQueue` の `i64` および `String` 要素（500 回追加＋2,000 回根入れ替え＋全取り出し）でヒープ条件・解放数が一致し、実行時間または命令数が改善する。
- [ ] `[ref i64]` に対する `SmallVec.of_array` テスト（GE16 回帰）が通過し、`SmallVec.extend_slice` が `Array.blit` を使用する。
- [ ] `tests/std_name_ledger.rs` の `Performance` 登録件数が削減され、テストが通過する。
