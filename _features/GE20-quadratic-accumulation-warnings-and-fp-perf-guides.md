# GE20: 2 乗時間になる反復累積・添字走査パターンの静的パフォーマンス警告と、`--emit llvm --allocator small` および関数型性能ガイドの整備

| 項目 | 内容 |
| --- | --- |
| ID | GE20 |
| 分類 | 機能（静的パフォーマンス警告・技術文書整備） |
| 優先度 | P2（ビルダ昇格の対象外となる $O(N^2)$ パターンをコンパイル時に利用者に通知し、IR 調査手順と関数型記述の性能ガイドを整備する） |
| 規模 | M |
| 依存 | ([PS01](../_perfs/PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md)) |
| 後続 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N05、FP-N08、FP-N15、および FP-A01・FP-A02・FP-A07・FP-H07 の警告部）・[A61](_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md) |
| 親 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N05, FP-N08, FP-N15（および FP-A01・FP-A02・FP-A07・FP-H07 の警告案内） |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（新規パフォーマンス警告の追加を伴うため、A61 の `--warn stack-escape` と同様に opt-in `--warn perf` とするか既定警告にするかを既存コードベースでの発火件数実測を添えて確認する） |
| 主な影響ファイル | `src/copies.rs`, `src/diagnostic_kinds.rs`, `src/driver.rs`, `docs/architecture/04-ownership-and-lowering.md`, `docs/benchmarks.md`, `docs/language/07-tooling-and-cli.md` |

## 実装者向け早見

- ループ・`fold`・再帰の中で借用配列に `Array.append` を繰り返す記述、ビルダ昇格対象外の文字列補間累積、`List.item i xs` による連結リストの反復添字アクセス、および最終使用でない所有配列の `[v, ..rest]` 再帰分解に対して、計算量が $O(N^2)$ になる旨と代替手段（`Vec`・`String.concat`／`String.join`・`List.fold`／`for`・スライス参照）を案内するパフォーマンス警告を追加します（FP-N08）。
- 併せて、`--emit llvm` が既定でシステムアロケータの IR を出力するのに対し、実行ファイルと同じ `small` アロケータ展開後の IR を得るには `tsuzuri build -O3 --emit llvm --allocator small`（および ThinLTO 分割条件）を指定する手順を `docs/architecture`・`docs/benchmarks.md` に明記し（FP-N05）、利用者向けの関数型パフォーマンスガイドを整備します（FP-N15）。

## 目的

1. コンパイラ最適化で線形時間へ変換できない $O(N^2)$ パターンを静的に検出し、具体的な書き換え案を提示する。
2. IR 調査時のアロケータ・ThinLTO 条件の不一致による見落としを防ぎ、利用者ドキュメントに関数型スタイルの性能指針を整備する。

## 現状と計測

- `push-append/append-fold`（N = 20,000 で時間比 1,907〜2,137 倍）、`format-fold/format-fold`（114〜119 倍）、`lists/item`（単一チャンクでも 2.20〜2.27 倍、複数チャンクではチャンク数に比例）など、2 乗時間またはチャンク走査反復になる記述に対して現在コンパイラ警告は存在しない。
- `tsuzuri build -O3 --emit llvm --allocator small` 自体は `src/driver.rs:2201-2206` に実装済みだが、`docs/architecture.md` に記載がないため `--emit llvm` 単独出力と実行ファイルの機械語の差異（FP-L01 の `noalias` 消失など）が見落とされやすい。

## 変えてはいけない意味

- 既存の `std/`・`examples/`・`tests/` に対して既定ビルドで誤警告を出さないこと（opt-in `--warn` フラグで導入するか、PS01・PS03 完了後に変換対象外の明確な 2 乗パターンのみに絞る）。

## 進め方

### Phase 1: `docs/architecture`・`docs/benchmarks.md`・`tsuzuri-docs` の性能ガイド追記（FP-N05、FP-N15）
- `docs/architecture/04-ownership-and-lowering.md` と `docs/benchmarks.md` に `--emit llvm --allocator small` および 192 KiB 自動 ThinLTO 境界の確認手順を追記する。
- `tsuzuri-docs` に関数型スタイルの性能ガイド（`own` コールバック指定、`Vec`／`String.concat`／`String.join` の使い分け、`tsuzuri run` と `tsuzuri build -O3` の違い）を追加する。

### Phase 2: 2 乗時間パターンの静的パフォーマンス警告（FP-N08）
- `A61` の `--warn stack-escape` と同じ枠組みで、ループ・`fold`・自己再帰内の非昇格 `Array.append`、非昇格文字列連結、`List.item` ループ変数添字、非最終使用の配列 rest 再帰を検出する警告を追加する。

## テスト計画

- `cargo nextest run --locked --test suite_tooling`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [ ] 対象 4 パターンの 2 乗時間コードに対して警告と代替 API を示すヘルプが出力され、`Vec`・`String.join`・`List.fold` 等の線形時間コードでは警告が出ない。
- [ ] `docs/architecture.md` と `docs/benchmarks.md` に `--emit llvm --allocator small` と自動 ThinLTO の調査手順が記載され、`gen-docs.mjs --check` と `check-cli-docs.mjs` が通過する。
