# PW33: Wave 33: 関数型スタイル計測基盤の 74 グループ拡張・融合／最適化上限レポート・2 乗累積警告・パイプライン `@no_alloc` 整合（フェーズ 0：5 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW33 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 0：計測・診断・仕様整合基盤の整備） |
| 優先度 | P0（Wave 34〜40 の全改善効果をビルド 6 条件・中央値実行時間・チェックサム照合・マルチプラットフォームで検証し、融合不成立や最適化予算到達を可視化する前提基盤） |
| 規模 | L（子チケット 5 件：`PX09` M・`PX10` M・`GE18` S・`GE19` M・`GE20` M。対象提案 16 件＋警告連携） |
| 依存 | [PW32](PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md), [PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md), [PX10](PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md), [GE18](../../_features/_completed/GE18-pipeline-function-call-no-alloc-effect-parity.md), [GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md), [GE20](../../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md)・[PX08](PX08-paired-style-benchmarks-and-special-case-ledger-test.md)・[G70](../../_features/_completed/G70-batch-train-workflow-and-ci-sharding.md) |
| 子チケット | PX09, PX10, GE18, GE19, GE20 |
| 状態 | done（2026-12-31） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 0 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`GE19` の CLI `--report fusion` オプション公開形および `GE20` の新規警告コード追加は要承認。`PX09`・`PX10`・`GE18` は承認不要） |
| 主な影響ファイル | `benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `src/effects.rs`, `src/fusion_law.rs`, `src/driver.rs`, `tests/benchmark_styles.mjs`, `docs/benchmarks.md`, `docs/language/05-declarations-and-modules.md` |

## 実装者向け早見

- このチケットは関数型スタイル性能改善計画（全 8 Wave：`PW33`〜`PW40`、計 43 子チケット・238 提案）の **第 1 段（Wave 33 / フェーズ 0）** です。
- コンパイラ本体の大型変換（Wave 34 以降）に入る前に、(1) 74 グループ・ビルド 6 条件・中央値実行時間・マルチプラットフォーム計測ランナー（`PX09`・`PX10`）、(2) `--report fusion` および大関数での最適化上限スキップ可視化（`GE19`）、(3) `x |> f a` と `f a x` の `@no_alloc` エフェクト判定不一致修正（`GE18`）、(4) 2 乗時間累積の警告と性能ガイド（`GE20`）を整備します。
- `PW12` D2 の規約に従い、子チケット自体は `PW33` を強依存に持たず、`node scripts/repo-kb.mjs train` でファイル非重複レーンへ並列投入できます。共有合成ホットスポット（`docs/language.md`・`docs/architecture.md`・`docs/benchmarks.md`・`_perfs/README.md`・`_features/README.md`）は統合ブランチの最終合成コミットで 1 回のみ更新します（G70）。

## 目的

1. 報告書第 2 版で確立した全 74 グループ（174 バリアント、公平な基準 `lists-owned`・`state-inline` を含む）とチェックサム検証・中央値時間計測をリポジトリ標準の `benchmarks/run-styles.mjs` へ統合する。
2. 融合後のループが期待どおり SIMD ベクトル化されているかの検査基盤、`x86-64`／Linux／Windows／WASM 横断計測、および `deflate`/`regex`/`dijkstra` 残差プロファイル手順を整える。
3. パイプライン記法 `|>` だけで `@no_alloc` 検査でエラーになる非対称を解消し、融合不成立理由と $O(N^2)$ 累積アンチパターンを開発者へ直接フィードバックできるようにする。

## 着手条件と停止条件

- **着手条件**: [PW32](PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md) 完了済みの `main` から即着手可能（ただし Wave 34 の `GE17` は `wasm32` 正当性修正のため本 Wave と並行または先行着手してよい）。
- **停止条件**: `GE20` の警告が既存の `std/`・`examples/`・`benchmarks/` の正当な小配列操作で誤検知（false positive）を出す場合は、ループ外および自動ビルダ昇格（`PS01`）対象パターンを警告対象から除外してから有効化する。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md) | 計測基盤 | `benchmarks/styles` の 74 グループ化、ビルド 6 条件、中央値実行時間・チェックサム照合、微小改善採否規約 | FP-N01, FP-N02, FP-N03, FP-N04, FP-N10, FP-N12 | P0 | M | 不要 |
| [PX10](PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md) | 計測基盤・SIMD 検査 | マルチプラットフォーム `styles` 比較、`algorithm` FP 残差分解、融合ループ SIMD ベクトル化自動検査 | FP-N06, FP-N11, FP-N13 | P1 | M | 不要 |
| [GE18](../../_features/_completed/GE18-pipeline-function-call-no-alloc-effect-parity.md) | エフェクト検査 | パイプライン適用 `x \|> f a` と直接呼び出し `f a x` の `@no_alloc` エフェクト判定一致化 | FP-N14 | P2 | S | 不要 |
| [GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md) | 診断レポート | `tsuzuri check --report fusion` の新設と大関数最適化スキップ／特殊化予算レポートの拡充 | FP-N07, FP-N09, FP-M08（報告部）, FP-M09（報告部） | P1 | M | 要承認 |
| [GE20](../../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) | 警告・ドキュメント | 自動昇格対象外の 2 乗累積パターン警告と関数型パフォーマンスガイド・計算量注記の整備 | FP-N05, FP-N08, FP-N15（および FP-A01/A02/A07/H07 警告連携） | P2 | M | 要承認 |

## 仕様・レーン構成（G70）

- **Lane 1（計測スクリプト系）**: `PX09` → `PX10`（`benchmarks/styles/*`、`benchmarks/run-styles.mjs`、`tests/benchmark_styles.mjs`）
- **Lane 2（エフェクト検査）**: `GE18`（`src/effects.rs`、`tests/suite_ownership.rs`）
- **Lane 3（CLI レポート・警告）**: `GE19` → `GE20`（`src/fusion_law.rs`、`src/driver.rs`、診断・ドキュメント章ソース）

## 決定事項

- **D1（`hof/chosen` の除外と公平な基準の採用）**: 定数畳み込みで空ループになっていた `hof/chosen` は集計から除外し（174 バリアント）、所有権条件・関数境界条件を揃えた `lists-owned` および `state-inline` を標準比較基準に含める。
- **D2（代表値の統一）**: `docs/benchmarks.md` の記録の規約 4 に従い、時間比較の代表値は独立 3 試行の中央値範囲で統一する。

## 受け入れ条件

- [x] 子チケット 5 件（`PX09`・`PX10`・`GE18`・`GE19`・`GE20`）がすべて完了し、各 `_completed/` へ移動されている。
- [x] 全 74 グループのスタイルベンチマークがチェックサム一致で動作し、Wave 34 着手前の基準スナップショット（`PW33-after`）が記録されている。
- [x] `node scripts/check-pr-ready.mjs`・`cargo nextest run --locked --workspace`・対象 Node テストスイートがすべて通過している。

## 完了の記録（2026-12-31）

- 子チケット 5 件を、`PW34`・`PW35` の 9 件と合わせて 1 つのバッチトレインで実装した（1 チケット 1 コミット）。
- `GE19` の CLI（`--report fusion`・`--report budgets`）と `GE20` の警告（`--warn perf` の `W1016`、既定では無効）は、依頼時の委任（最善の選択肢を自律的に採用してよい）に基づいて決めた。名前は `_features/GUIDE.md` の D-55 に登録した。
- 基準記録 `PW33-after` は、`docs/benchmarks.md` に載せた。Wave 34・35 の変更前のコンパイラ（`bc6d547fc`）の値である。
- `PX10` の受け入れ条件 3 は未達である。Linux は `targets.yml` が `tests/benchmark_styles.mjs`・`tests/benchmark_handoff.mjs` を実行する。Windows の CI はこの 2 つのテストを実行しない（`PX11` で扱う）。
