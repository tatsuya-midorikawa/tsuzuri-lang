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
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（非 `Copy` 型のムーブ／ドロップ安全性を厳守した `Copy` 制約付き関数のみへのインプレース最適化と範囲証明拡張） |
| 主な影響ファイル | `std/Vec.tz`, `src/ranges.rs`, `src/ranges_flow.rs`, `src/fusion_law.rs`, `tests/suite_stdlib.rs`, `tests/suite_numeric.rs` |

## 実装者向け早見

- `Vec` のバッファ操作とコンパイラの長さエイリアス範囲証明（`src/ranges.rs`・`src/ranges_flow.rs`）に関する 6 項目を実装します。
  1. **FP-I05**: `try_map`／`Result`・`Maybe` で早期リターンし得るループ内 `Vec` 構築を融合・容量事前予約に対応させ、エラー脱出時も構築途中の要素が正確に破棄されるようにする。
  2. **FP-I21**: `Vec.append`・`Vec.extend_slice`・`Vec.of_array`・`Vec.insert_slice` 相当の連続追加で、1 要素ずつの `push` ループではなく 1 回の `reserve`＋一括 `memcpy`/`Array.blit` を徹底する。
  3. **FP-I22（修正案 — `Copy` 制約のある関数のみ対象）**: `Vec` のインプレース間引き（`compact_values`／`Copy` 制約付きのフィルタ系操作）で、新規 `Vec` を別確保せず単一バッファ上の読み取り・書き込み 2 ポインタ詰め＋`truncate` に変更する（非 `Copy` 要素を扱う関数ではドロップ二重実行を避けるため対象外とするか、`Array.replace_in`／所有移転プリミティブが保証された経路のみとする）。
  4. **FP-I23**: `Vec.__into_array`（および `Vec.to_array` の最終使用所有呼び出し）で、`len == cap` のときは `@tz.realloc` すら呼ばず O(1) で配列ヘッダ `{ ptr, len }` へ変換し、`len < cap` のときのみ縮小 `realloc` を呼ぶ高速パスを徹底する。
  5. **FP-I24 / FP-I26**: `let n = Vec.length (ref v)` や `let n = String.length (ref s)` で束縛した上限変数に対する `for i in 0..n` ループ内で、`v`／`s` が変更されない間の `Vec.get`／`v[i]`／`String.code_unit_at` の境界検査を `src/ranges.rs`・`src/ranges_flow.rs`（PR98 の長さエイリアス追跡）で静的に消去する。

## 目的

1. `for i in 0..(Vec.length (ref v))` および `for i in 0..(String.length (ref s))` の読み取りループから毎反復の境界検査分岐を消去し、自動ベクトル化を有効にする。
2. `Vec` の一括追記・`Copy` 間引き・最終使用 `to_array` から不要な再確保と要素単位ループを除去する。

## 現状と計測

- `PR98` で配列の `Array.length` エイリアスは範囲解析へ統合されたが、`Vec.length`（後続で `push`/`pop`/`clear` 等による長さ変更がないスコープ）および `String.length` の一部経路では境界検査が残っている。
- `Vec` の `compact_values` 等で新規バッファを確保して詰め直している箇所がある。

## 変えてはいけない意味

- ループ内で `Vec` への可変操作（`push`・`pop`・`truncate`・`clear`・`remove`・可変参照渡し）が 1 か所でも起こり得る場合は、`Vec.length` の事前上限証明を即座に無効化し、範囲外アクセスに対するトラップを絶対に消さないこと。
- 非 `Copy` 要素を持つ `Vec` で要素の二重ドロップや未ドロップが発生しないこと（FP-I22 は `Copy` 制約のある関数に限定する）。

## 進め方

### Phase 1: `Vec.length`・`String.length` の不変スコープ範囲証明拡張（FP-I24、FP-I26）
- `src/ranges.rs` と `src/ranges_flow.rs` に不変借用スコープ中の `Vec` 長・`String` 長エイリアスを追加し、可変借用発生時の kill（無効化）ルールを実装する。

### Phase 2: `Vec` 一括転送・`Copy` インプレース詰め・`len == cap` ゼロコスト配列化・`try_map` 予約（FP-I05、FP-I21、FP-I22、FP-I23）
- `std/Vec.tz` の連続コピー・`Copy` 限定 2 ポインタ詰め・`len == cap` 分岐および `try_map` の初期容量確保を整備する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_numeric --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 不変 `Vec`／`String` の `0..len` ループの生成 IR から境界トラップ分岐が消え、ループ途中で `Vec.pop` を行うテストでは境界トラップが維持される。
- [ ] `len == cap` の最終使用 `Vec` からの配列確定で `@tz.realloc`／`@tz.alloc` が **0 回**になる。
