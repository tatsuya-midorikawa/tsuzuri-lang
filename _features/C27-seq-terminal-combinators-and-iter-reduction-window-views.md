# C27: `Seq` の終端集計・`take` API（`fold`・`each`・`take`・`any`・`find`）および `Iter` の遅延アダプタ・数値 SIMD 集計・スライスウィンドウビュー API の追加

| 項目 | 内容 |
| --- | --- |
| ID | C27 |
| 分類 | 機能（標準ライブラリ `std/Seq.tz`・`std/Iter.tz` の公開 API 拡充） |
| 優先度 | P2（中間配列への `to_array` 実体化やウィンドウごとの配列ヒープ確保を不要にし、ゼロ確保の遅延パイプラインで完結できる範囲を広げる） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](../_perfs/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-G05、FP-G14、FP-D12、FP-I20）・[C19](_completed/C19-zero-alloc-value-iterator-protocol.md)・[KS05](_completed/KS05-std-collections-numeric-and-ffi-simple-names.md) |
| 親 | [PW38](../_perfs/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-G05, FP-G14（`Iter` 部分）, FP-D12（ウィンドウ `Iter` ビュー）, FP-I20（チャンク `Iter` ビュー） |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（`std/Seq.tz`・`std/Iter.tz` の公開関数追加。D-59 引数順・D-70 簡潔命名に従い、`docs/language` および `tsuzuri-docs` を同一 PR で更新する） |
| 主な影響ファイル | `std/Seq.tz`, `std/Iter.tz`, `tests/std_argument_order.rs`, `tests/suite_stdlib.rs`, `docs/language/08-standard-library.md` |

## 実装者向け早見

- `Seq` には現在 `to_array` 以外の終端集計や `take` がなく、`Iter` にも `take_while`・`skip_while`・`flat_map`・`scan`・数値集計（`sum`・`min`・`max`・`reduce`）・ゼロ確保のスライスウィンドウ／チャンク走査がないため、利用者が中間配列を生成せざるを得ない箇所を解消します（FP-G05、FP-G14、FP-D12、FP-I20）。
- 他コレクションの `M.iter`（`Iter` 変換）と衝突させないため `Seq` の副作用走査は `Seq.each` と命名し（D-70、KS05）、また双方向走査トレイトを要する汎用 `Iter.rev` は追加しません。

## 目的

1. `Seq` を配列へ実体化せずに畳み込み・走査・先頭切り出し・短絡検索できるようにする。
2. `Iter` に不足している標準遅延アダプタ、SIMD ベクトル化可能な数値集計終端、および `Array.windowed`（解放 1,000,000 回/反復、時間比 23.31〜23.60 倍）や `Array.chunk_by_size` をヒープ確保 0 回のスライス参照 `ref ['a]` で走査できるビューイテレータを追加する。

## 変えてはいけない意味

- すべての新規公開関数で subject（`Seq`・`Iter`・入力スライス）を最後の引数に置き（D-59）、`tests/std_argument_order.rs` を通過させること。
- 既存の `Iterator` 型クラスのプロトコル（公開メソッド要件）を破壊せず、`GB52` の参照・関数要素の借用検査と `GE03` のイテレータレコード不透明性（`E1022`）を維持すること。
- `Iter.sum` の浮動小数点加算は手続き型ループおよび `Array.sum` と同じく左結合の評価順序を維持すること。

## 設計

1. **`std/Seq.tz` 追加 API**:
   - `Seq.fold`、`Seq.each`、`Seq.take`、`Seq.any`、`Seq.find`（すべて最後の引数が `Seq<'a>`）。
2. **`std/Iter.tz` 追加 API**:
   - 変換アダプタ: `Iter.take_while`、`Iter.skip_while`、`Iter.flat_map`、`Iter.scan`。
   - スライスウィンドウ・チャンクビュー: `Iter.windows size slice`（長さ `size` の `ref ['a]` を順次返す、ヒープ確保 0 回）、`Iter.chunks size slice`（最大 `size` 長の `ref ['a]` を順次返す、ヒープ確保 0 回）。
   - 終端集計: `Iter.sum`、`Iter.min`、`Iter.max`、`Iter.reduce`（空イテレータでの扱いは `Maybe<'a>` または `Array` と一貫した仕様に揃える）。

## 進め方

### Phase 1: `Seq` 終端・`take` 関数の実装
- `std/Seq.tz` に `fold`・`each`・`take`・`any`・`find` を追加し、`List.of_seq` や `Vec` 側の手書きループから再利用できる形に整える。

### Phase 2: `Iter` アダプタ・スライスウィンドウ／チャンクビュー・数値集計の実装と文書同期
- `std/Iter.tz` にアダプタ・ビューレコード（`GE03` の `E1022` 一覧へ登録）・集計終端を追加する。
- `docs/language/08-standard-library.md` と `tsuzuri-docs` を更新し、`node scripts/gen-docs.mjs` を実行する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib`（`std_argument_order`・`gb52`・`iter`・`seq`、および `--allocator counting` による `Iter.windows`／`chunks` の確保 0 回検証）
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [ ] 追加した全関数が D-59・D-70・`std_argument_order`・`gb52`（関数・参照要素）・`GE03`（イテレータ不透明性）を満たす。
- [ ] `Iter.windows 2 xs |> Iter.fold ...` がヒープ確保 0 回で動作し、`pairwise/windowed` と同一の計算結果を返す。
- [ ] `docs/language.md` および `tsuzuri-docs` が同期更新され、`gen-docs.mjs --check` が通過する。
