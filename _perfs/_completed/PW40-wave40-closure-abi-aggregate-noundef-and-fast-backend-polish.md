# PW40: Wave 40: エスケープクロージャの即時パック・射影キャプチャ・`fastcc` ABI、複合型 `noundef`・ニッチ圧縮、および最終総合再計測（フェーズ 7：3 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW40 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 7：動的クロージャ表現・複合型 LLVM 属性・共用体レイアウトの総仕上げと全 74 グループ最終計測） |
| 優先度 | P2（エスケープする小クロージャのヒープ確保ゼロ化、パディング無し複合型の `noundef` 最適化、値共用体の直接 SSA 構築とニッチ圧縮、空配列ゼロ確保、`--fast-backend` 範囲連携を完結させ、計画全体の達成度を確定計測する最終 Wave） |
| 規模 | L（子チケット 3 件：`PS23` M・`PS24` M・`PM43` M。対象提案 26 件） |
| 依存 | ([PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md)), [PS23](PS23-immediate-packed-captures-field-projection-and-fastcc-closure-abi.md), [PS24](PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md), [PM43](PM43-direct-ssa-union-construction-pointer-provenance-and-niche-packing.md) |
| 後続 | – |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md)・[PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 子チケット | PS23, PS24, PM43 |
| 状態 | done（2027-01-01） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 7 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（外部 FFI ABI を変えず、共用体 `undef` と `noundef` の衝突 UB を完全に排除した内部コード生成・レイアウト改善） |
| 主な影響ファイル | `src/closures.rs`, `src/llvm.rs`, `src/llvm_facts.rs`, `src/llvm_layout.rs`, `src/llvm/emitter_expr.rs`, `crates/tsuzuri-fast-backend/src/lower.rs`, `docs/benchmarks.md`, `benchmarks/results.md` |

## 実装者向け早見

- このチケットは関数型スタイル性能改善計画（Wave 33〜40、全 238 提案）を締めくくる **最終 Wave（Wave 40 / フェーズ 7）** です。
- (1) エスケープする 1 ワード以下 `Copy` キャプチャクロージャの `env` 即時パック・レコード使用フィールド射影キャプチャ・内部クロージャ `fastcc` ABI（`PS23`）、(2) パディング無し非共用体複合型への `noundef` 付与・純粋／コールド属性・空配列ゼロ確保・`deriving` 末尾枝ループ化・`--fast-backend` 範囲証明連携（`PS24`）、および (3) `undef` を混ぜない値共用体の直接 SSA 構築・ポインタ provenance 維持・ネスト共用体ニッチ圧縮（`PM43`）を実装します。
- 全子チケット完了後、静穏な計測環境で `benchmarks/styles`（全 74 グループ・174 バリアント・6 ビルド条件・中央値実行時間＋命令数）および `benchmarks/algorithm`（`Tsuzuri` vs `Tsuzuri (FP)`）・`benchmarks/apps` を最終計測し、`docs/benchmarks.md` と `benchmarks/results.md` を更新します。

## 目的

1. 特殊化できない動的・返却クロージャであっても 1 ワード以下の `Copy` 環境ならヒープ確保 **0 回**にし、`fastcc` で呼び出しコストを最小化する。
2. `PS24`（FP-M03）と `PM43`（FP-E17）を矛盾なく両立させ（共用体未使用領域の `undef` 化を行わず、パディング無し非共用体複合型から `noundef` を付与）、LLVM のレジスタ・`select` 最適化を最大化する。
3. Wave 33〜40 完了時点の達成指標（`-O3` 幾何平均時間比・命令数比、2 倍超バリアント件数、`Tsuzuri (FP)` アルゴリズム比）を公開ベンチマーク記録へ反映する。

## 着手条件と停止条件

- **着手条件**: `PS23` と `PS24` は独立着手可能。`PM43` は `PS24` の `noundef` 対象型判定と整合を取りながら実装する。
- **停止条件**: パディングバイトを含む複合型や未確定ビットを含む共用体に `noundef` が付くケースが 1 件でも検出された場合、または `wasm32`（4 B ポインタ）で 8 B キャプチャが誤って即時パックされる場合は修正完了までマージしない。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PS23](PS23-immediate-packed-captures-field-projection-and-fastcc-closure-abi.md) | 動的クロージャ表現・ABI | 1 ポインタ幅以下 `Copy` キャプチャの `env` 即時パック、フィールド射影キャプチャ、パディング除去、内部 `fastcc` | FP-C13〜FP-C20 | P2 | M | 不要 |
| [PS24](PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md) | LLVM 属性・空配列・高速 BE | パディング無し非共用体複合型 `noundef`、純粋／`cold` 属性、空配列ゼロ確保、`derive` 右枝ループ、`--fast-backend` 範囲連携 | FP-M03〜M07, FP-M10, FP-M11, FP-D16, FP-D21〜D23, FP-E20〜E22 | P2 | M | 不要 |
| [PM43](PM43-direct-ssa-union-construction-pointer-provenance-and-niche-packing.md) | 共用体 SSA・ニッチレイアウト | `undef` 無しの直接 SSA 共用体構築、ポインタ provenance 維持、`Maybe`/`Result`/ネスト共用体のニッチ圧縮 | FP-E17, FP-E18, FP-E19, FP-K22 | P2 | M | 不要 |

## 仕様・レーン構成（G70）

- **Lane 1（クロージャ表現）**: `PS23`（`src/closures.rs`、`src/llvm.rs`）
- **Lane 2（複合型属性・共用体レイアウト・高速バックエンド）**: `PS24` → `PM43`（`src/llvm_facts.rs`、`src/llvm_layout.rs`、`src/llvm/emitter_expr.rs`、`crates/tsuzuri-fast-backend/src/lower.rs`）

## 決定事項

- **D1（FP-M03 と FP-E17 の無矛盾統合）**: FP-M03（`noundef`）を優先してパディング無し非共用体複合型に限定し、FP-E17 は `undef` ペイロード化を取り下げてスタック `alloca` 往復除去のみとすることで UB リスクを完全に排除する。

## 受け入れ条件

- [x] 子チケット 3 件（`PS23`・`PS24`・`PM43`）が完了し、Wave 33〜40 の全 43 子チケット・8 Wave 親チケットが完了状態になっている。
- [x] 全 74 グループの `benchmarks/styles`（`-O3`・`-O0`・`--trap-info`・`-g`・ThinLTO）および `benchmarks/algorithm`・`benchmarks/apps` の静穏再計測（`PW40-after`）が完了し、`docs/benchmarks.md` に記録されている（`benchmarks/results.md` は M1 Max 単一ホスト計測表のため異ホスト混在を避けて維持した）。
- [x] `node scripts/check-pr-ready.mjs`・ワークスペース全 Rust テスト・全 E2E スイートを通過する。

## 実装と検証（2027-01-01）

- 子チケット 3 件（`PS23`・`PS24`・`PM43`）を完了し、Wave 33〜40 の全 43 子チケット・8 親 Wave チケットをすべて完了させた。
- Apple M3 静穏環境（load average 1.70〜2.70）で `PW40-after` を取得し、`docs/benchmarks.md` に記録した。70 グループ 174 変種で `-O3` 命令数幾何平均 **1.66 → 1.09**、`-O3` 実行時間幾何平均 **1.59 → 0.81**、100 倍超 **0 件**、スタックオーバーフロー未完走 **0 件**、2N 2 乗スケーリング項目 **4 → 0 件**を達成した。アルゴリズム比較の `Tsuzuri (FP) / Tsuzuri` 比は `deflate` 1.24×・`regex` 1.17×・`dijkstra` 1.47× である。
