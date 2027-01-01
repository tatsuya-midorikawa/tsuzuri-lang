# PS15: `Vec` 構築ループの早期リターン融合、`Vec` スライス一括操作・`Copy` 限定インプレース `retain`、および `Vec`/`String` 長さ範囲証明の伝播

| 項目 | 内容 |
| --- | --- |
| ID | PS15 |
| 分類 | 実行速度（`std/Vec.tz` の一括操作高速化と `src/ranges*.rs` における `Vec.len`/`String.length` 境界検査消去） |
| 優先度 | P2（`Vec` を使った手続き・ハイブリッド構築ループでの境界検査・要素単位ループ・再確保オーバーヘッドを除去する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-I05、FP-I21、FP-I22、FP-I23、FP-I24、FP-I26）・[PR98](_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md) |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-I05, FP-I21, FP-I22, FP-I23, FP-I24, FP-I26 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（非 `Copy` 型のムーブ／ドロップ安全性を厳守した `Copy` 制約付き関数のみへのインプレース最適化と範囲証明拡張） |
| 主な影響ファイル | `std/Vec.tz`, `src/ranges.rs`, `src/ranges_flow.rs`, `src/llvm/emitter_expr.rs`, `tests/bounds_checks.rs`, `tests/vec.rs`, `tests/fusion_law.rs` |

## 実装者向け早見

- `Vec` のバッファ操作・探索・早期脱出融合とコンパイラの長さエイリアス範囲証明（`src/ranges.rs`・`src/ranges_flow.rs`・`src/llvm/emitter_expr.rs`）に関する 6 項目を実装します（初版起票時の仮名 `Vec.length`／`String.length`／`String.code_unit_at` は現行の `Vec.len`／`String.len`・`.length`／`s[i]` に対応）。
  1. **FP-I05**: `Vec.exists`・`Vec.existsr`・`Vec.all`・`Vec.allr`・`Vec.find`・`Vec.findr` の `for` ループ内 `return` を `break`＋結果変数（`findr` は `find_indexr` 経由）へ書き換え、`Vec.convert_all f v |> Vec.exists p` 等のループ融合を有効化する。
  2. **FP-I21**: `Vec.resize`・`Vec.push_n` の予約済み拡張ループで毎要素の容量検査付き `Vec.push_mut` を `Vec.__push_within` へ置換し、`Vec.append` に空 `other` のゼロ確保高速経路を追加する（`Vec.extend_slice`・`Vec.insert_range`・`Vec.of_array` は既存の一括 `memcpy` 経路を維持する）。
  3. **FP-I22（`Copy` 制約付き関数限定）**: `std/Vec.tz` の `Copy` 制約付きインプレース間引き `compact_values`（`Vec.remove_all`）で `Array.swap_in`（2 ロード＋2 ストア）を片方向の `Array.write` へ置き換える（非 `Copy` 対応の `compact`／`remove_allr` はドロップ二重実行防止のため `Array.swap_in` を維持する）。
  4. **FP-I23**: `Vec.get_range`（`Vec.slice`）と `Vec.copy_to_range` を `Vec.as_slice`＋`Vec.__extend_slice`／`Array.blit` による一括転送へ置き換える（`count == 0` の `get_range` はゼロ確保の `Vec.empty()` を返す）。また `len == cap` の `Vec.to_array`／`Vec.__into_array` が `@tz.alloc`／`@tz.realloc` 0 回で配列確定することを回帰テストで固定する。
  5. **FP-I24**: `Vec.first_index`・`last_index`・`find_indexr`・`find_index_range`・`find_last_indexr`・`find_last_index_range`・`search`・`bsearchr`・`bsearch_withr`・`bsearch_range` を `Vec.as_slice` ベースの走査へ統一し、`search` の継続フラグ変数と `bsearch*` の余分なクロージャラップを除去する。
  6. **FP-I26**: `src/ranges.rs`・`src/ranges_flow.rs`・`src/llvm/emitter_expr.rs` で `Vec.len`／`String.len` エイリアスに対するフロー依存の長さ安定性（世代タグ `Target::version` と長さを変える操作での即時無効化）を追加し、長さ不変な `Vec.at_mut`／`Vec.as_mut_slice` 呼び出しを許可するとともに、範囲証明済み `Vec.get`／`Vec.at_mut` のインライン非検査展開を追加する。

## 目的

1. `let n = Vec.len v` や `let n = String.len s`（構築ループ後の不変読取りフェーズを含む）に対する `for i in 0 ..< n` ループ内の `v[i]`・`Vec.get i v`・`Vec.at_mut i v`・`s[i]` から境界検査トラップを消去する。
2. `Vec.convert_all |> Vec.exists/all/find` の中間 `Vec` 確保を融合で除去し、`Vec` の一括転送・`Copy` 間引き・探索の不要な容量検査・スワップ・クロージャラップをなくす。

## 現状と計測

- `PR98` で関数全体を通して不変なコレクションの長さエイリアスは範囲解析へ統合されていたが、`let mut v = Vec.empty(); ... push ...; let n = Vec.len v; for i in 0 ..< n do v[i]` のように前半で構築・後半で読取るパターンや、`Vec.get`／`Vec.at_mut` の呼び出しでは境界検査が残っていた。
- `std/Vec.tz` の `exists`/`all`/`find` は `return` を含むため融合対象外であり、`resize`/`push_n`/`get_range`/`copy_to_range`/`compact_values`/`bsearch*` に要素単位ループ・不要スワップ・余分なクロージャラップが残っていた。

## 変えてはいけない意味

- ループ内・分岐内・アクセス直前で `Vec` への可変操作（`push_mut`・`pop_mut`・`truncate_mut`・`clear_mut`・再代入・長さ変更し得る `ref mut` 渡し）が 1 か所でも起こり得る場合は、`Vec.len` の事前上限証明を即座に無効化し、範囲外アクセスに対するトラップを絶対に消さないこと。
- 非 `Copy` 要素およびヒープ所有 `Copy` 要素（`[i64]` 等）を持つ `Vec` で二重ドロップやメモリリークが発生しないこと。

## 進め方

### Phase 1: `Vec.len`・`String.len` のフロー依存長さ範囲証明と `Vec.get`/`Vec.at_mut` 展開（FP-I26）
- `src/ranges.rs`・`src/ranges_flow.rs` に世代タグ付き `Target::version` とフロー依存の長さ無効化（`Step::KillLength`、`length_mutated_locals`、`meet` での世代統合）、および長さ不変の可変借用判定（`Vec.at_mut`・`Vec.as_mut_slice` 等）を実装する。
- `src/llvm/emitter_expr.rs` に範囲証明済み `Vec.get`・`Vec.at_mut` のインライン非検査展開を追加する。

### Phase 2: `Vec` 早期脱出融合・一括転送・`Copy` インプレース詰め・探索整理（FP-I05、FP-I21、FP-I22、FP-I23、FP-I24）
- `std/Vec.tz` で `exists`/`existsr`/`all`/`allr`/`find`/`findr` の `return` を除去し、`resize`/`push_n`/`append`/`compact_values`/`get_range`/`copy_to_range` および線形・二分探索群を高速化する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_numeric --test suite_ownership`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`

## 受け入れ条件

- [x] 不変 `Vec`／`String`（構築後読取りループを含む）の `0 ..< len` ループの生成 IR から境界トラップ分岐が消え、ループ途中・分岐内・直前で `Vec.pop_mut` を行うテストでは境界トラップが維持され実行時にトラップする。
- [x] `len == cap` の最終使用 `Vec` からの配列確定（`Vec.to_array`）で `@tz.realloc`／`@tz.alloc` が **0 回**になり、`Vec.convert_all |> Vec.exists/all/find` の中間 `Vec` 確保が **0 回**になる。

## 実装と検証（2026-12-31）

- **Phase 1（FP-I26: フロー依存の `Vec`/`String` 長さ範囲証明と `Vec.get`/`Vec.at_mut` 展開）**:
  - `src/ranges.rs`・`src/ranges_flow.rs`: `Target::version` と `flow_length_locals` を導入し、構築ループ後の不変読取りフェーズや `if`/`match`/`try`/ループ境界をまたぐ長さエイリアス・ガード・ウィンドウをフロー依存に追跡した。長さを変更し得る代入や `ref mut` 呼び出しでは即座に世代タグを更新して既存ウィンドウを含む全証明を無効化する一方、`Vec.at_mut`・`Vec.as_mut_slice` 等の長さ不変呼び出しは安定性を維持した。
  - `src/ranges.rs`・`src/llvm/emitter_expr.rs`: `vec_indexed_access` を `Vec.at`・`Vec.get`・`Vec.at_mut`（`Vec.__at_mut`）へ拡張し、範囲証明済み呼び出しに対して `unchecked_vec_get`・`unchecked_vec_at_mut` を展開した。
- **Phase 2（FP-I05, FP-I21, FP-I22, FP-I23, FP-I24: `std/Vec.tz` 高速化）**:
  - `exists`・`existsr`・`all`・`allr`・`find`・`findr` の `return` を `break`／`find_indexr` へ置換し、`Vec.convert_all` とのループ融合を有効化した。
  - `resize`・`push_n` を `Vec.__push_within` へ、`append` に空 `other` 高速経路を追加し、`compact_values`（`Copy` 限定）を片方向 `Array.write` に、`get_range` を `Vec.__extend_slice` に、`copy_to_range` を `Array.blit` に置き換えた。
  - 線形探索・二分探索群を `Vec.as_slice` ベースへ統一し、`search` の `finished` フラグおよび `bsearchr`・`bsearch_withr`・`bsearch_range` の余分なクロージャラップを除去した。
- **回帰テスト**:
  - `tests/bounds_checks.rs`: `ps15_vec_and_string_length_alias_bounds_and_pop_kill`（Native/Wasm32 IR トラップ 0 件検証 + `pop_mut` ループ/分岐/直前トラップ維持の実行検証）。
  - `tests/vec.rs`: `ps15_vec_bulk_ops_copy_compact_search_and_exact_to_array`（`resize`/`push_n`/`append`、`Copy` プリミティブ・`[i64]`・非 `Copy` `Arc` の `remove_all`/`remove_allr` ドロップ安全性、`get_range`/`copy_to_range`、`len == cap` ゼロ確保 `to_array`、各種探索）。
  - `tests/fusion_law.rs`: `ps15_vec_early_return_fusion_exists_all_find`（`Vec.convert_all`/`convert_allr |> Vec.exists/all/find/existsr/allr` の `@tz.alloc` 0 回と Native/Wasm32 `-O0`/`-O3` 実行検証）。
