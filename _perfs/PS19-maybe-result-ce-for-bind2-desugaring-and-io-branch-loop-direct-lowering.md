# PS19: `Maybe`/`Result` 計算式の `for .. in` ループ脱糖・多段 `Bind` 平坦化、および `io` 計算式の分岐・ループ直接展開拡大

| 項目 | 内容 |
| --- | --- |
| ID | PS19 |
| 分類 | 実行速度（計算式 `src/computation.rs`・`src/llvm_ce_inline.rs`・`src/llvm_io_direct.rs` のゼロ確保ループ／分岐展開） |
| 優先度 | P2（`maybe { for x in xs do ... }`・`result { for x in xs do ... }` のクロージャサンク／再帰呼び出し残存と、複雑な分岐・ループを含む `io { ... }` のヒープサンクフォールバックを除去する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-K12、FP-K13、FP-K14、FP-K16） |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-K12, FP-K13, FP-K14, FP-K16 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（**`Maybe.For` および `Result.For` の公開シグネチャは一切変更せず**、計算式の AST 脱糖および `llvm_ce_inline`／`llvm_io_direct` の内部引き下げのみで完結させる） |
| 主な影響ファイル | `src/computation.rs`, `src/llvm_ce_inline.rs`, `src/llvm_io_direct.rs`, `tests/computations.mjs`, `tests/suite_codegen.rs` |

## 実装者向け早見

- 計算式（Computation Expressions: `maybe`・`result`・ユーザー定義状態ビルダ・`io`）を手書きの早期リターン／手続きループと同等の機械語へ引き下げる 4 項目を実装します。
  1. **FP-K12**: `maybe { let! a = ...; let! b = ...; ... }`・`result { ... }` の深いネスト `Bind` チェーンを、`llvm_ce_inline.rs` でクロージャ生成を挟まない平坦な早期分岐ブロック列（`?` 演算子相当の SSA 分岐）へ直接展開し、`-O0` や大関数でも中間ラムダが残らないようにする。
  2. **FP-K13（公開シグネチャ不変を明記）**: **`Maybe.For`・`Result.For` などの公開ビルダメソッドの型シグネチャは一切変更しない**。計算式の `for x in coll do ...`（および `while`）で、`src/computation.rs`／`src/llvm_ce_inline.rs` が既知ビルダまたはインライン `For`＋`Combine`／`Zero` パターンを検出した際に、直接のインデックス／イテレータ `while` ループ＋`None`/`Error` 早期脱出へ引き下げる。
  3. **FP-K14**: `state { ... }` 等の状態引き回しカスタム計算式ビルダで、`Bind`・`Return`・`Zero`・`Combine`・`For` の連続合成から中間タプル `(unit, S)` と状態遷移クロージャの構築を簡約消去し、ローカル状態変数の直接更新へ畳み込む。
  4. **FP-K16**: `src/llvm_io_direct.rs`（`IO` アクションのサンク無し直接関数化）が現在フォールバックしている制御構造（ネストした `match`／`if` 分岐内の `let!`、`while`／`for` ループ内の `do!`、ローカルヘルパ束縛）への対応を広げ、通常の `io` プログラム全体で `IO` クロージャヒープ確保を **0 回**にする。

## 目的

1. `maybe`・`result` 計算式内の `let!` 連鎖および `for x in xs` ループが、手書きの `match` 早期 `break`／`return` ループと同一のゼロ確保コードにコンパイルされるようにする。
2. ループや多段分岐を含む `io { ... }` 関数のヒープサンク確保を 0 回にする。

## 現状と計測

- `state-builder/state-ce` は `-O3` では簡約が効いて同等になる一方、複雑なループ（`For`）や `-O0`／大関数境界では `Bind` クロージャの構築コストが露出する。
- `llvm_io_direct.rs` は対応外の AST 形に遭遇すると関数全体をサンク構築方式へフォールバックさせている。

## 変えてはいけない意味

- **`Maybe.For`・`Result.For` を含む標準ライブラリおよびユーザー定義計算式ビルダの公開メソッドシグネチャ・カスタムビルダプロトコル互換性を一切壊さないこと**。
- `Using`／`TryFinally`／リソース破棄スコープを持つ計算式で、早期 `None`/`Error` 脱出時のクリーンアップ呼び出し順序を厳密に維持すること。
- `IO<'a>` 値を実行せず変数に格納しただけの時点では副作用を発火させない遅延実行意味論（未実行 `IO` 値の純粋性）を守ること。

## 進め方

### Phase 1: `Maybe`/`Result`/状態 CE の多段 `Bind` 平坦化と `For` ループ直接展開（FP-K12、FP-K13、FP-K14）
- `llvm_ce_inline.rs` を拡張し、`Maybe`・`Result` の `Bind`／`For`／`While` をクロージャ無しの基本ブロック分岐ループへ直接展開する。
- カスタム状態 CE の `(val, state)` タプル連鎖がローカル変数更新へ変換されることを検証・補強する。

### Phase 2: `llvm_io_direct.rs` の分岐・ループ直接展開カバレッジ拡大（FP-K16）
- `llvm_io_direct.rs` で `match`／`if` 合流・`for`／`while` ループ・ローカル純粋 `let` を含む `io` 本体をサンク無し直接呼び出しへ変換する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/computations.mjs target/debug/tsuzuri`
- `node tests/io.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `maybe { for x in xs do ... }`・`result { for x in xs do ... }`・ループ付き `io { ... }` のヒープ確保回数が **0 回**になる。
- [ ] カスタム計算式ビルダを含む `tests/computations.mjs` が全件通過し、`Maybe.For`／`Result.For` を直接関数呼び出しする既存コードも無変更で動作する。
