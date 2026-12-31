# PB58: `-O0`・`tsuzuri test` 向け軽量簡約・基本融合パス、`-Os`／`-Oz` サイズ制限付き融合、および自動 ThinLTO の特殊化・ラムダ同一 CGU 配置

| 項目 | 内容 |
| --- | --- |
| ID | PB58 |
| 分類 | ビルド速度・コード生成単位分割（`-O0`／`test`／`-Os`／自動 ThinLTO における関数型コードの性能差解消） |
| 優先度 | P1（`-O0` 時間比幾何平均 4.13・最大 61 倍の悪化と、192 KiB 超の自動 ThinLTO で `callback/param-wrapped` が 9.4 倍・`lists/fold-back` が 14.4 倍に遅くなる CGU 境界問題を解消する） |
| 規模 | M |
| 依存 | ([PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md)) |
| 後続 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-B03、FP-B05、FP-B06、FP-B07、FP-G13）・[PR70](_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PB43](_completed/PB43-embedded-ir-runtime-reachability-pruning-and-auto-thinlto-release.md) |
| 親 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 担当提案 ID | FP-B03, FP-B05, FP-B07, FP-G13（および FP-B06 の WASM 上限ヒープ連携） |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（Phase 1 の自動 ThinLTO CGU 配置改善は承認不要。Phase 2 の `-O0` 軽量簡約と `tsuzuri test` 既定構成は D-75 に従い `-O0` ビルド時間増加率の実測値を提示して承認後に既定化する） |
| 主な影響ファイル | `src/driver.rs`, `src/driver/units.rs`, `src/llvm_split.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/test_runner.rs`, `tests/codegen_units.mjs`, `tests/size.mjs` |

## 実装者向け早見

- **Phase 1（承認不要、FP-B07・FP-B05）**:
  - 自動 ThinLTO（IR 192 KiB 以上）の CGU 分割で、`@tz.specialized.N`・ラムダ本体・呼び出しアダプタを唯一の呼び出し元と同一 CGU に配置し、CGU 境界越えのインライン不成立で残っていた間接呼び出し（`callback/param-wrapped`: `--lto full` `0.85` vs 既定 `9.38〜9.41`、`lists/fold-back`: `4.67` vs `14.29〜14.54`）を解消します。併せて `--lto full` で逆に遅くなるケース（`table/let-capture` 等）の IR 差分を特定します。
  - `-Os`・`-Oz` でサイズ増加上限を絞った簡約とループ融合（中間配列確保・解放とクロージャ記述子を消去するためコードサイズも縮小）を有効化して計測します。
- **Phase 2（要承認、FP-B03・FP-G13）**:
  - `-O0` でラムダ即時適用・既知関数直接呼び出し・`Iter` アダプタ `next` 展開のみを行う軽量簡約と直結パイプライン融合を計測し、`PB57`（`--overflow-report` 対応）完了後に `tsuzuri test` での有効化をビルド時間実測値とともに判断します。

## 目的

1. 192 KiB を超える実アプリケーション（自動 ThinLTO）でも、単一モジュール（`--lto full`）と同等のクロージャ展開・融合性能を得る。
2. `-O0` および `tsuzuri test` における `Iter` 連鎖（現状最大 61 倍、`PR71` の 3.0 倍以下目標が未達）やコンピュテーション式の実行時間をビルド時間予算内で短縮する。
3. `-Os`・`-Oz` でバイナリサイズを悪化させずにパイプライン融合を有効にする。

## 変えてはいけない意味

- CGU 分割の決定性と並列ビルド時間（`benchmarks/run-build.mjs` の `syn200 -O3 --lto thin`）を悪化させないこと。
- `-Os`・`-Oz` で `examples/hello` および `deflate`/`regex`/`dijkstra` のバイナリサイズを増やさないこと。

## 進め方

### Phase 1: 自動 ThinLTO の同一 CGU 配置と `-Os`／`-Oz` 融合（FP-B07、FP-B05）
- `src/llvm_split.rs`／`src/driver/units.rs` のパーティショナで、単一呼び出し元を持つ `@tz.specialized.*`・生成ラムダ・`@tz.apply.*` を呼び出し元バケットへ共配置する。
- `-Os`・`-Oz` で小上限の簡約とループ融合を有効化し、`benchmarks/size.mjs` でサイズ減少または非悪化を確認する。

### Phase 2: `-O0`・`tsuzuri test` 軽量簡約・融合の試作と計測（FP-B03、FP-G13、要承認）
- `llvm_simplify.rs` に軽量モード（ラムダ即時適用・規則 F・`Iter` の `next` 展開のみ）を追加し、`benchmarks/run-build.mjs`（`-O0`）のビルド時間増分と `reduce/iter-chain`（目標 3.0 倍以下）の命令数・時間を計測して承認判断を仰ぐ。

## テスト計画

- `node tests/codegen_units.mjs target/debug/tsuzuri`
- `node tests/size.mjs target/debug/tsuzuri`
- `cargo nextest run --locked --test suite_codegen --test suite_tooling`

## 受け入れ条件

- [ ] `--lto thin`（および既定の自動 ThinLTO）における `callback/param-wrapped`・`lists/fold-back`・`list-map/map-fold`・`upper/iter-chars` の命令数比が `--lto full` と同水準になり、`syn200` の並列 ThinLTO ビルド時間が悪化しない。
- [ ] `-Os`・`-Oz` でパイプライン融合が働き、成果物サイズが増加しない。
- [ ] Phase 2 の `-O0` 軽量モードで `reduce/iter-chain` が手続き型の 3.0 倍以下になり、`-O0` ビルド時間の実測値が記録されている。
