# PX09: スタイル比較ベンチマークの 48 グループ拡張、ビルド 6 条件プロファイル、中央値実行時間・チェックサム検証、および微小改善の命令数検証規約

| 項目 | 内容 |
| --- | --- |
| ID | PX09 |
| 分類 | 計測基盤（`benchmarks/styles` の網羅拡大・ビルド条件別比較・中央値実行時間計測・1% 未満改善の採否基準整備） |
| 優先度 | P0（Wave 34〜40 の全改善効果の検証、ビルド条件別デグレの検出、および 1% 未満の改善を再現性よく判定する前提基盤となる） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N01、FP-N02、FP-N03、FP-N04、FP-N10、FP-N12）・[fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md)・[PX08](_completed/PX08-paired-style-benchmarks-and-special-case-ledger-test.md) |
| 親 | [PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N01, FP-N02, FP-N03, FP-N04, FP-N10, FP-N12 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（ベンチマークランナーと計測記録規約の拡充であり、コンパイラ・標準ライブラリの挙動を変更しない） |
| 主な影響ファイル | `benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `benchmarks/metrics.mjs`, `tests/benchmark_styles.mjs`, `docs/benchmarks.md` |

## 実装者向け早見

- 既存の `benchmarks/styles`（26 グループ、命令数の `-O3`／`-O0` のみ記録）に、[fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md) で追加・検証した 48 グループ（`hof`・`lists`・`lists-owned`・`maps`・`strings`・`tree`・`lazy`・`records`・`multi`・`fn2`・`state-inline`・`fuse-*`）を統合します（FP-N01）。
- ビルド条件プロファイル（`--trap-info`・`-g`・`--lto full`・`--lto thin`、FP-N02・FP-N10）と、1 反復チェックサム照合付きの中央値実行時間記録モード（`docs/benchmarks.md` 記録の規約 4 準拠、FP-N03）を `benchmarks/run-styles.mjs` に追加し、微小改善の命令数・IR 差分による採否基準および同梱 Clang ツールチェーン基準を `docs/benchmarks.md` に明記します（FP-N04、FP-N12）。

## 目的

1. `own` なしコールバック引数、64B 超状態、`Result` ラップ状態、非融合パイプライン、`List`・連想コレクション・文字列・二分探索木・累積パターンを `benchmarks/styles` で継続計測できるようにする。
2. 命令数と実時間（キャッシュミス・ページフォルト・SIMD ベクトル化の差）の双方、および `--trap-info`・`-g`・自動 ThinLTO 境界での差を単一ランナーで計測可能にする。
3. 1% 未満の改善（試行間の実行時間変動 1.27% に埋もれるが、命令数変動 0.11% では再現性よく検出可能な項目）の客観的採否基準を `docs/benchmarks.md` に確立する。

## 現状と計測

- 現行の `benchmarks/run-styles.mjs` は 26 グループの命令数（`-O3`・`-O0`）・解放回数・最大 RSS のみを記録しており、`--trap-info`（命令数幾何平均 1.96 → 2.27）・`-g`（2.33）・ThinLTO 分割差や、時間比が命令数比の約 2 倍に開くバリアント（`distinct/set-fold`・`lists/zip`・`partition/partition`）を検出できない。
- また Apple Clang 21 と Clang 23 のバージョン差で同一コードの命令数比が変化するため（`list-reduce/pipeline`: 2.10 vs 3.02）、前後比較時のツールチェーン固定基準が必要である。

## 変えてはいけない意味

- 共有 CI ランナーに実行速度の合否しきい値を追加しないこと（AGENTS.md）。`tests/benchmark_styles.mjs` は小入力でのランナー動作・チェックサム一致・JSON スキーマのみを検証する。
- 既存の 26 グループのバリアント名とチェックサム検証互換性を維持すること。

## 進め方

### Phase 1: 48 グループと 2 段階要素数スケーリング項目の `benchmarks/styles` 統合（FP-N01）
- `hof`〜`fuse` の 10 プログラム・48 グループを `benchmarks/styles/` 配下へ整理して `cases.mjs` に登録する。
- 累積で $O(N^2)$ デグレを起こしやすいグループ（`push-append`・`format-fold`）および定数時間対線形時間の `fuse-pick` には、2 段階の N で 1 要素（`fuse-pick` は 1 反復）あたりの命令数・時間を記録するスケーリング検査を設ける。

### Phase 2: ビルド条件プロファイルと中央値実行時間モードの追加（FP-N02、FP-N03、FP-N10）
- `benchmarks/run-styles.mjs` に `--profiles trapinfo,debug,ltofull,ltothin` および `--time`（目標 300 ms 自動キャリブレーション、1 反復チェックサム一致検証、セットアップ差し引き後の中央値記録）を追加する。

### Phase 3: 微小改善の検証基準とツールチェーン固定規約の文書化（FP-N04、FP-N12）
- `docs/benchmarks.md` に、(1) 対象命令数の 3 試行範囲での減少、(2) 他バリアントおよび `benchmarks/algorithm` の命令数非悪化、(3) バイナリサイズ・ビルド時間の非悪化からなる微小改善採否基準と、同梱ツールチェーン基準での比較手順を追記する。

## テスト計画

- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/check-pr-ready.mjs`

## 受け入れ条件

- [ ] 全 74 グループ（既存 26＋新規 48）が `run-styles.mjs` でビルド・チェックサム照合付きで計測できる。
- [ ] `--profiles` と `--time` が独立 3 試行の範囲比較（記録の規約 4）と整合する JSON を出力し、`tests/benchmark_styles.mjs` が通過する。
- [ ] `docs/benchmarks.md` に微小改善の検証基準とツールチェーン固定規則が記載されている。
