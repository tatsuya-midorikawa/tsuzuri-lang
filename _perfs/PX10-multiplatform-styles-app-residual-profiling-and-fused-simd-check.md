# PX10: マルチプラットフォーム計測、アプリ規模ベンチマークの確保箇所・関数別残差プロファイル、および融合ループ SIMD 逆アセンブル機械検査

| 項目 | 内容 |
| --- | --- |
| ID | PX10 |
| 分類 | 計測基盤（Linux／Windows スタイル計測・アプリ残差プロファイリング・融合ループ SIMD 機械検査） |
| 優先度 | P1（macOS `arm64` 以外のターゲット固有差、アプリ規模ベンチマークの 1.2〜1.4 倍差の内訳、および融合ループの自動ベクトル化デグレを検出可能にする） |
| 規模 | M |
| 依存 | ([PX09](_completed/PX09-expand-style-benchmarks-build-profiles-and-median-timing.md)) |
| 後続 | [PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N06、FP-N11、FP-N13）・[PX07](_completed/PX07-owned-handoff-and-drop-measurement.md)・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md) |
| 親 | [PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N06, FP-N11, FP-N13 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（計測スクリプトおよび逆アセンブル検証オプションの追加のみ） |
| 主な影響ファイル | `benchmarks/run-styles.mjs`, `benchmarks/run-handoff.mjs`, `benchmarks/assembly.mjs`, `benchmarks/metrics.mjs`, `tests/benchmark_handoff.mjs`, `docs/benchmarks.md` |

## 実装者向け早見

- 次の 3 つの計測・検査ギャップを埋めます。
  1. **FP-N06**: `run-styles.mjs` を Linux x86-64（`perf stat` 命令数および壁時計時間）と Windows x64（壁時計時間・解放回数）でも同一スキーマで実行・記録できるように整備する。
  2. **FP-N11**: `benchmarks/algorithm` の関数型実装（`deflate` 約 244 回確保・命令比 1.38、`regex` 命令比 1.30、`dijkstra` 命令比 1.67）について、呼び出し元サイト別の確保回数・確保バイト数と関数別の命令数／サンプル内訳を集計するプロファイルモードを `run-handoff.mjs` に追加する。
  3. **FP-N13**: 単独の `Array.sum`（専用 SIMD カーネル呼び出し）だけでなく、融合後のインラインループ（`Array.map |> Array.sum`・`Array.map |> Array.max`・`Array.map` 出力構築など）の逆アセンブル結果にターゲット別の SIMD ベクトル命令（NEON／SSE2／AVX2／`simd128`）が含まれるかを機械検査するオプションを追加する。

## 目的

1. x86-64 System V / Win64 ABI（複合型戻り値やスタック環境配置）でのスタイル間性能差を再現性よく計測する。
2. アプリ規模ベンチマークで残っている関数型オーバーヘッドの支配的関数・確保サイトを定量化する。
3. FP-D19 や FP-L01 のような「融合は成立したが自動ベクトル化が止まった」デグレを逆アセンブル検査で即座に検知できるようにする。

## 変えてはいけない意味

- 共有 CI ランナーに実行時間の合否しきい値を導入しないこと。またホストのハードウェア性能カウンタが利用できない環境（コンテナや Windows）では命令数列を `null` として時間・解放回数・SIMD 検査のみをエラーなく出力すること。

## 進め方

### Phase 1: Linux／Windows 対応スタイル計測とアプリ残差プロファイラ（FP-N06、FP-N11）
- `benchmarks/metrics.mjs` の Linux `perf stat`／Windows 時間・解放プローブ連携を `run-styles.mjs` に接続する。
- `benchmarks/run-handoff.mjs` に確保サイト別集計プローブと関数別シンボル集計を追加する。

### Phase 2: 融合後ループの SIMD ベクトル命令検査（FP-N13）
- `benchmarks/assembly.mjs` を用いて、指定した融合バリアントの生成機械語にベクトルレジスタ命令が出現するかを判定・記録する `--check-simd` オプションを `run-styles.mjs` に追加する。

## テスト計画

- `node tests/benchmark_handoff.mjs target/debug/tsuzuri`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `run-handoff.mjs` が `deflate`・`regex`・`dijkstra` の関数型実装における上位確保サイトと関数別内訳を出力する。
- [ ] `run-styles.mjs --check-simd` が融合済みベクトル化バリアントとスカラ落ちバリアント（現状の `max/map-max` 等）を正確に識別する。
- [ ] Linux・macOS・Windows の各環境で未対応カウンタによるクラッシュなく JSON が出力される。
