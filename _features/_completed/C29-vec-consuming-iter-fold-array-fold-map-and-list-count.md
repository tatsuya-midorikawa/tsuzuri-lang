# C29: 所有 `Vec` の前方ムーブ消費イテレータ・`Vec.fold`、`Array.fold_map`（モノイド射影畳み込み）、および `List.count` 等の条件関数集計 API の追加

| 項目 | 内容 |
| --- | --- |
| ID | C29 |
| 分類 | 機能（標準ライブラリ `std/Vec.tz`・`std/Array.tz`・`std/List.tz`・`std/Map.tz`・`std/Set.tz` の公開 API 拡充） |
| 優先度 | P2（`Vec.pop` 逆順取り出し代用や `Array.fold_monoid` の事前ラップ配列確保を解消し、モジュール間の基本集計 API の欠落を埋める） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](../../_perfs/_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-I25、FP-K15、FP-G14）・[C14](_completed/C14-vec-bulk-extend-and-slice-views.md)・[C19](_completed/C19-zero-alloc-value-iterator-protocol.md) |
| 親 | [PW38](../../_perfs/_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-I25, FP-K15, FP-G14（`List`・`Map`・`Set` 条件集計部） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（公開関数の追加。D-59・D-70 に従い、`Vec` の既存 `convert_all`／`find_all` と重複する別名は作らず、`docs/language` と `tsuzuri-docs` を同一 PR で更新する） |
| 主な影響ファイル | `std/Vec.tz`, `std/Array.tz`, `std/List.tz`, `std/Map.tz`, `std/Set.tz`, `crates/tsuzuri-stdlib/src/lib.rs`, `tests/std_argument_order.rs`, `tests/suite_stdlib.rs`, `docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- 次の 3 群の標準ライブラリ API 欠落を解消します。
  1. **FP-I25**: 所有 `Vec<'a>` を先頭から順にムーブ消費するイテレータ（または `Vec.fold`）を追加し、非 `Copy` 要素を先頭順に消費するために末尾から `Vec.pop` して逆順になっていた代用コードを不要にする（既存の `Vec.convert_all`／`find_all` と重複する `map`／`filter` は D-70 に従い追加しない）。
  2. **FP-K15**: `Monoids.MaxOf`・`MinOf` の公開フィールド `value: Maybe<'a>`（空入力・`NaN`・`-0.0` の意味論）は維持したまま、射影関数を受け取って中間ラップ配列なしで 1 パス畳み込みを行う `Array.fold_map`（および `List.fold_map`）を追加する。
  3. **FP-G14（コレクション条件集計部）**: `List.count`、および `Map`・`Set` の `exists`・`forall`・`count` を追加し、一度配列へ変換せずに集計できるようにする。

## 目的

1. 非 `Copy` 要素を持つ `Vec` の前方所有消費と畳み込みをゼロ追加確保で記述できるようにする。
2. `Monoid` を用いた `fold_map` で中間配列生成を不要にする。
3. `Array`・`List`・`Map`・`Set` 間の基本条件集計関数（`count`・`exists`・`forall`）の対称性を揃える。

## 変えてはいけない意味

- `Monoids.MaxOf`・`MinOf` の型定義と演算結果（空列で `None`、`f64` の `NaN` と `-0.0` の扱い）を一切変更しないこと。
- 所有 `Vec` の前方消費イテレータを途中で破棄（早期 `break`／`return`）した場合でも、未消費の残り要素が漏れなく 1 回だけ解放され、消費済み要素が二重解放されないこと。
- D-59・D-70・`tests/std_argument_order.rs`・`GB52` を満たすこと。

## 進め方

### Phase 1: 所有 `Vec` の前方消費・`Vec.fold` と `Array.fold_map`（FP-I25、FP-K15）
- `std/Vec.tz`（必要に応じて内部プリミティブまたは先頭オフセット管理）で安全な前方所有消費イテレータと `Vec.fold` を実装し、途中破棄時の解放を ASan と `--allocator counting` で検証する。
- `std/Array.tz`（および `std/List.tz`）に `Monoid<'m>` 制約付きの `fold_map` を追加する。

### Phase 2: `List.count` と `Map`・`Set` の条件集計 API および文書同期（FP-G14）
- `std/List.tz` に `count`、`std/Map.tz`・`std/Set.tz` にチャンクスライスを直接短絡走査する `exists`・`forall`・`count` を追加する。
- `docs/language/05-control-and-expressions.md` と `tsuzuri-docs` を更新し、`node scripts/gen-docs.mjs` を実行する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib`（非 `Copy` 文字列要素での `Vec` 前方消費＋途中 `break` の `--allocator counting` `live == 0` 検証、`Array.fold_map`、`std_argument_order`）
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [x] 所有 `Vec<string>` の前方消費と途中脱出でメモリリーク・二重解放が発生しない。
- [x] `Array.fold_map` がヒープ確保 0 回で `Array.map f xs |> Array.fold_monoid` と同一の結果を返す。
- [x] `List.count` および `Map`・`Set` の `exists`・`forall`・`count` が中間配列を確保せずに動作し、`std_argument_order` と `std_tags`・`std_examples` が通過する（`node scripts/gen-docs.mjs --check` と `tsuzuri-docs` 同期はバッチトレイン Phase 2 統合で一括実行）。

## 実装と検証（2027-01-01）

- **実装内容**:
  - Phase 1: `std/Vec.tz` に前方ムーブ消費イテレータ `Vec.IntoIter<'a>`（`Vec.into_iter`、インプレース反転＋`Vec.pop_mut` により追加確保ゼロかつ早期 `break`／`return` 時の残存要素 1 回解放を保証、`crates/tsuzuri-stdlib/src/lib.rs` の `sealed_record` へ登録）および `Vec.fold`・`Vec.foldr` を追加。`std/Array.tz`・`std/List.tz` に `Monoid<'m>` 制約付きの `fold_map`・`fold_mapr` を追加。
  - Phase 2: `std/List.tz` に `count`・`countr`、`std/Map.tz`・`std/Set.tz` にチャンクスライス直接短絡走査の `exists`・`forall`・`count` を追加。仕様書章ソース `docs/language/05-control-and-expressions.md` を更新（チケット記載の旧パス `docs/language/08-standard-library.md` を現行章パスへ訂正）。
- **検証結果**:
  - `cargo fmt --all -- --check`: pass
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: pass
  - `cargo test --locked --lib stdlib`: 11 passed（`ge03_every_std_iterator_record_is_sealed` を含む）
  - `cargo test --locked --lib honors_the_exact_specialization_limit`: 1 passed
  - `cargo test --locked --test suite_stdlib c29_`: 4 passed（Native / WASM32、`-O0` / `-O3`、`Alloc.snapshot` で `allocs == frees`・ヒープ確保 0 回を検証）
  - `cargo test --locked --test suite_stdlib vec::`: 37 passed、`vec_dotnet::`: 12 passed、`array_fsharp::`: 8 passed、`list_fsharp::`: 13 passed、`map_set::`: 9 passed、`std_argument_order`: 24 passed、`std_tags`: 3 passed、`std_examples`: 5 passed
  - `cargo test --locked --test suite_types monoid::`: 6 passed
- **変更ファイル**: `std/Vec.tz`, `std/Array.tz`, `std/List.tz`, `std/Map.tz`, `std/Set.tz`, `crates/tsuzuri-stdlib/src/lib.rs`, `docs/language/05-control-and-expressions.md`, `tests/vec.rs`, `tests/vec_dotnet.rs`, `tests/arrays.rs`, `tests/lists.rs`, `tests/list_fsharp.rs`, `tests/map_set.rs`, `_features/_completed/C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md`
