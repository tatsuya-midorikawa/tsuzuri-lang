# PW35: Wave 35: ビルド条件（`--trap-info`・`--overflow-report`・`--coverage`・`-g`・`-O0`・`-Os`/`-Oz`・自動 ThinLTO）での最適化共通化（フェーズ 2：2 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW35 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 2：実行・テスト・デバッグ・サイズ優先・分割 LTO 全モードでの性能劣化解消） |
| 優先度 | P1（`tsuzuri run` 既定 `--trap-info`・`tsuzuri test` 既定 `-O0 --overflow-report`・`-g`・`-Os`/`-Oz`・自動 ThinLTO で簡約や融合が無効になっていた非対称を解消する） |
| 規模 | L（子チケット 2 件：`PB57` L・`PB58` M。対象提案 9 件） |
| 依存 | ([PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md)), [PB57](PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md), [PB58](PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md) |
| 後続 | [PW36](../PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PR70](PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PB43](PB43-embedded-ir-runtime-reachability-pruning-and-auto-thinlto-release.md) |
| 子チケット | PB57, PB58 |
| 状態 | done（2026-12-31） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 2 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`PB58` の `tsuzuri test` 既定軽量簡約と `-Os`/`-Oz` 非膨張融合の有効化はビルド時間・コードサイズ実測を添えて確認する。`PB57` は承認不要） |
| 主な影響ファイル | `src/last_use.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/llvm_inplace.rs`, `src/llvm_debug.rs`, `src/llvm_split.rs`, `src/driver.rs` |

## 実装者向け早見

- このチケットは **Wave 35（フェーズ 2：ビルドモード間の最適化パリティ確立）** の親チケットです。
- 必ず **`PB57`（`LastUses` キーの `(Span, InlinedInstanceId)` 化による `--trap-info`・`--overflow-report`・`--coverage`・`-g` での簡約・融合・インプレース更新解禁）→ `PB58`（`tsuzuri test` / `-O0` での軽量簡約・融合、`-Os`/`-Oz` での非膨張融合、自動 ThinLTO のホットヘルパ同一 CGU 配置）** の順で段階適用します。
- これにより「`tsuzuri build -O3` のベンチマークでは速いが、普段開発者が叩く `tsuzuri run`・`tsuzuri test`・`-g` デバッグビルドでは 3〜12 倍遅い」というギャップを解消します。

## 目的

1. `--trap-info`（命令数比幾何平均 2.27 → 1.96 水準）および `-g -O3`（2.33 → 1.96 水準）で、トラップ位置と DWARF デバッグ表示を一切損なわず `-O3` と同等の簡約・融合・インプレース更新を成立させる。
2. `--overflow-report` が既定で有効な `tsuzuri test`（`-O0`）の実行時間を短縮しつつ、コンパイル時間の増加を最小限に抑える。
3. 自動 ThinLTO 分割時に小規模クロージャ／`Iter` ヘルパが別 CGU に分断されてインライン展開・ベクトル化を逃す現象を防ぐ。

## 着手条件と停止条件

- **着手条件**: `PB57` は即着手可能。`PB58` の `tsuzuri test` 高速化は `PB57` Phase 1・2（ソース位置引き継ぎ＋`--overflow-report` 対応）の完了後に着手する（`tsuzuri test` はオーバーフロー報告も既定で有効であるため）。
- **停止条件**: `-O0` 軽量簡約でフルテストのコンパイル時間が実行時間短縮分を上回って悪化する場合は対象を単一使用クロージャと標準融合のみに絞り、`-Os`/`-Oz` で `examples/hello` や `wasm32 -Oz` バイナリサイズが増加する場合は単一コンシューマ融合のみに制限する。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PB57](PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) | `LastUses`・デバッグ・トラップ | `(Span, InlinedInstanceId)` キー化による `--trap-info`・`--overflow-report`・`--coverage`・`-g` での簡約・融合・インプレース更新解禁 | FP-B01, FP-B02, FP-B04, FP-C25 | P1 | L | 不要 |
| [PB58](PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md) | `-O0`/`test`・`-Os`・ThinLTO | `-O0`/`tsuzuri test` 軽量簡約・融合、`-Os`/`-Oz` 非膨張融合、`-O1` パイプライン整理、自動 ThinLTO の同一 CGU 配置 | FP-B03, FP-B05, FP-B06, FP-B07, FP-G13 | P1 | M | 一部要承認 |

## 仕様・レーン構成（G70）

- `PB57` と `PB58` は `src/llvm_simplify.rs`・`src/fusion_law.rs`・`src/driver.rs` を共有し、かつ `PB58`（FP-B03）が `PB57`（FP-B01 → FP-B04）を技術的前提とするため、**単一ウォーム Worktree 上で `PB57` → `PB58` の直列 2 コミット**として実装する。

## 決定事項

- **D1（FP-B03 の実装順序）**: `tsuzuri test` は `--trap-info` だけでなく `--overflow-report` も既定で有効であるため、必ず `PB57` の FP-B01（ソース位置引き継ぎと `LastUses` インスタンス分離）→ FP-B04（`--overflow-report` 対応）を完了した後に `PB58` の FP-B03 を有効化する。

## 受け入れ条件

- [ ] （一部未達）`PB57`・`PB58` が完了し、`PX09` の 6 ビルド条件プロファイルすべてで主要パイプラインの融合成立が確認できる。`-O3`・`--trap-info`・`-g`・`--lto full`・`--lto thin` では成立する。`-O0` は、`TSUZURI_SIMPLIFY=light` を指定したビルドだけで成立し、既定では実行しない（`PB58` の決定事項 D5。既定化は承認待ち）。`--coverage` のビルドで実行回数を数える関数は融合しない（`PB57` の決定事項 D2）。
- [ ] （一部未達）`tests/overflow_report.mjs`・`tests/debug_info.mjs`・`tests/debugger_static.mjs`・`tests/codegen_units.mjs` が全件通過し、`wasm32 -Oz` 最小バイナリサイズが悪化しない。`tests/debug_info.mjs` は、`main` にもある失敗（wasm32 のトップレベルの `IO.puts` が `E2004` になる）で途中から先を実行できないので、同じ検査を `tests/debug_info.rs` に追加した。ほかの 3 つは全件通過し、サイズは増えていない。

## 完了の記録（2026-12-31）

- 子チケット 2 件を、`PW33`・`PW34` の 12 件と合わせて 1 つのバッチトレインで実装した（1 チケット 1 コミット）。
- `--coverage` が実行回数を数える関数の融合、`-O0` の軽量簡約の既定化、`tests/debug_info.mjs` の失敗は、起票したチケットが引き継ぐ。
