# PW45: Wave 45: マルチホストスタック予約（`test`／`bench`・Linux `RLIMIT_STACK`）、Clang 17〜20 `datalayout` 互換、およびスタイル計測基盤・arm64 ループ配置・WASI IR 検査（6 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW45 |
| 分類 | Wave（実装単位の親チケット。`ci:full`／`ci:targets`／`ci:windows` のマルチホスト CI 検証を要するスタック予約・Clang 17〜20 互換・スタイル計測基盤／Windows CI／arm64 配置／WASI `simd128` 検査 6 件の集約編成） |
| 優先度 | P2（`tsuzuri run` と `test`／`bench` のスタック予約不一致および定数スタック検査の検出力低下 `GE22`、Linux 固有の `RLIMIT_STACK` 子プロセス継承・間接再帰・拡張拒否テスト不足 `GE23`、`styles` 計測のノイズフロアと Windows CI 未実行 `PX11`、arm64 4 KiB 境界ホットループ遅延 `PS27`、`wasm32` WASI IR 出力と `simd128` 実 IR 検査 `GE24`、Clang 17〜20 `i128`／`datalayout` 保証 `GE28` を 1 回のマルチホスト CI トレインで完結させる） |
| 規模 | XL（子チケット 6 件：`GE22` M・`GE23` M・`PX11` M・`PS27` S・`GE24` S・`GE28` S） |
| 依存 | ([PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md)), ([PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md)), ([PW44](PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md)), [GE22](../../_features/_completed/GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md), [GE23](../../_features/_completed/GE23-linux-main-stack-reservation-child-limits-indirect-recursion-and-refused-growth.md), [PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md), [PS27](PS27-arm64-hot-loop-placement-near-4k-boundaries.md), [GE24](../../_features/_completed/GE24-emit-llvm-with-wasm-host-wasi.md), [GE28](../../_features/_completed/GE28-target-datalayout-table-for-clang-17-to-20.md) |
| 後続 | – |
| 関連 | [PM36](PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md)・[GE17](../../_features/_completed/GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md)・[PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md)・[PX10](PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md)・[PW32](PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md)・[PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md)・[PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md)・[G64](../../_features/G64-macos-test-process-heap-corruption-abort.md)（`blocked` 経過観察継続・Wave 外） |
| 子チケット | GE22, GE23, PX11, PS27, GE24, GE28 |
| 状態 | done |
| 起票 | 2027-01-02（Wave 33〜34 実装・レビュー検出チケットのうち、`targets.yml`・`windows.yml`・`src/runtime/`・マルチホスト実機検証を共有する 6 件を集約して起票） |
| 承認 | 一部要承認（`GE22` Phase 1、`GE23` Phase 1、`PX11`、`PS27`［新 CLI オプションを追加しない場合］、`GE28`［Clang 下限を引き上げない場合］は承認不要。`GE22` Phase 2 の `test`／`bench` 既定スタック予約適用、`GE23` Phase 2・3 の Linux 子プロセスリミット分離と拡張拒否対策、`GE24` の `--wasm-host wasi --emit llvm` 解禁は要承認） |
| 主な影響ファイル | `src/runtime/stack.c`, `src/runtime/os.c`, `src/driver.rs`, `src/driver/tests.rs`, `src/main.rs`, `src/test_runner.rs`, `src/llvm_abi.rs`, `src/llvm.rs`, `src/llvm_simd.rs`, `.github/workflows/targets.yml`, `.github/workflows/targets-host.yml`, `.github/workflows/windows-host.yml`, `benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `benchmarks/metrics.mjs`, `benchmarks/handoff/alloc_stats.c`, `tests/stack_overflow.mjs`, `tests/windows.mjs`, `tests/platforms.mjs`, `tests/os.mjs`, `tests/targets.rs`, `tests/wasm_heap.mjs`, `tests/benchmark_styles.mjs`, `tests/benchmark_handoff.mjs`, `tests/local_recursion.rs`, `tests/computations.mjs`, `tests/drop_plan.rs`, `tests/tail_recursion.rs`, `tests/test_runner.rs`, `README.md`, `_docs/language/02-io-trap-debug-test.md`, `_docs/language/06-numerics-recursion-abi.md`, `_docs/architecture/05-llvm-wasm-and-abi.md`, `_docs/benchmarks.md` |

## 実装者向け早見

- Wave 33〜34 の後続チケットのうち、**5 ホスト横断ランタイム・CI ワークフロー（`targets.yml`・`targets-host.yml`・`windows-host.yml`）およびマルチプラットフォーム計測基盤（`benchmarks/run-styles.mjs`）に関わる 6 件**を 1 つの Wave に集約します。
- これらを個別の PR で着地させると毎回 `ci:full`（`targets.yml`＋`windows.yml`＋`vscode.yml` の 30 ジョブ規模）を実行することになるため、G70 バッチトレインとして束ねて **レビュー収束後の `ci:full` 実行を 1 回に集約**します。
- 3 本の並列レーンで編成します。
  1. **Lane 1 — メインスレッド・`test`／`bench`・Linux `RLIMIT_STACK` スタック予約（`GE22` → `GE23`）**:
     - `GE22` Phase 1 で定数スタック検査テストを `--stack-size 8MiB`（Linux は 8 MiB ソフトリミット実行）へ固定して対照検査を追加し、Phase 2（承認後）で `tsuzuri test`・`bench` にもメインスレッド予約（既定 256 MiB・`[stack]`）を適用する。
     - `GE23` Phase 1 で Linux ハードリミット・拡張拒否・別スレッドフォルトのテストと Windows 予約テストおよび `targets-host.yml` での `stack_overflow.mjs` 実行を追加して Linux x86-64／arm64 実測を行い、Phase 2・3（承認後）で子プロセスへのソフトリミット非継承と間接再帰プログラムへの予約適用を実装する。
  2. **Lane 2 — スタイル比較ベンチマーク基盤・arm64 ループ配置・WASI IR `simd128` 検査（`PX11` → `PS27` → `GE24`）**:
     - `PX11` で `push-append`・`fuse-pick` の基準反復回数を引き上げてノイズフロア割れを解消し、`measured` と `counting` の解放回数差の原因を IR で確定して規約化し、`windows-host.yml` に `benchmark_styles.mjs` と `benchmark_handoff.mjs` を追加する。
     - `PS27` で arm64（Apple Silicon および Linux arm64）での 4 KiB／キャッシュライン境界付近のホットループ 14〜20% 遅延条件を 4 B 刻み実験で特定し、Clang ループアラインメント指定または `run-styles.mjs` での配置影響分離表示を導入する。
     - `GE24`（承認後）で `--target wasm32 --wasm-host wasi --emit llvm` を許可し、`run-styles.mjs --check-simd` の `simd128` を `wasm64` 近似から実際の `wasm32` IR 検査へ切り替える。
  3. **Lane 3 — Clang 17〜20 `i128` 実行保証と `target datalayout` 互換（`GE28`）**:
     - `targets.yml` に x86-64 Linux の Clang 17〜20 マトリクスを追加し、`i128` 複合型の native／`wasm32` `-O0`・`-O3` 実行と 12 ターゲット `target datalayout` 照合・対応を行う（Lane 1・Lane 2 とファイル非重複）。
- なお、macOS CI 経過観察中で `blocked` の [G64](../../_features/G64-macos-test-process-heap-corruption-abort.md) は `PW05`・`PW12`・`PW32` の経路 C に従い Wave 外（依存外）に維持します（本 Wave で `targets.yml` を実行した際、再発または通算 150 run 到達があれば `G64` の手順に従い記録を更新できます）。

## 目的

1. 全 5 ホストおよび `build`／`run`／`test`／`bench` の各サブコマンド間でメインスレッドのスタック予約・スタックオーバーフロートラップ報告・子プロセス分離・定数スタック回帰テストの検出力を一貫させる（`GE22`・`GE23`）。
2. README が対応範囲とする Clang 17〜20 での `i128` アラインメント安全性と `target datalayout` 整合を CI で保証する（`GE28`）。
3. `benchmarks/run-styles.mjs` のノイズフロア・arm64 ループ配置感度・`wasm32` `simd128` 実 IR 検査・Windows CI 自動検証を完備する（`PX11`・`PS27`・`GE24`）。

## 着手条件と停止条件

- **着手条件**:
  - `GE22` Phase 1、`GE23` Phase 1、`PX11`、`PS27`、`GE28`（CI ジョブ追加と採取比較）はすべて承認不要で直ちに並列着手できる。
  - `GE22` Phase 2、`GE23` Phase 2・3、`GE24`（および `GE28` で Clang 下限変更案を選ぶ場合）は、Phase 1 の計測結果とあわせて承認を確認してから実装する。
  - `src/driver.rs`・`src/main.rs`・`src/test_runner.rs` が `PW44` と、`tests/tail_recursion.rs`・`_docs/language/06-numerics-recursion-abi.md` が `PW43` と重なるため、統合は `PW43`・`PW44` の後に行うと競合がない（Phase 1 計測や `GE28`・`PX11` 単体は先行作業可能）。
- **停止条件**:
  - **S1**: いずれかのホストでスタックオーバーフローが `trap: stack overflow` を出力せず無言シグナル終了する経路が生じた場合、または非再帰小プログラム（`hello` 等）の最大 RSS・ビルド時間が増加した場合（`GE22`・`GE23`）。
  - **S2**: Clang 21〜23／Apple Clang 21 の既存 `--emit llvm` 出力が変化した場合、または `ci.yml`（全 PR 共通ゲート）の所要時間が増えた場合（`GE28` の旧 Clang マトリクスは `targets.yml` にのみ置く）。
  - **S3**: 共有 CI に実行速度や時間比の合否しきい値を追加する変更が含まれた場合（`AGENTS.md` により禁止）。

## 子チケット一覧

| ID | 領域 | 内容 | CI スコープ | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [GE22](../../_features/_completed/GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md) | スタック予約・テスト検出力 | 定数スタック検査の `8MiB` 固定＋対照検査追加（Phase 1）と `tsuzuri test`／`bench` へのメインスレッド予約適用（Phase 2） | `ci.yml`（`GE23` と統合で `ci:full`） | P2 | M | 承認済み（2027-01-02、委任決定） |
| [GE23](../../_features/_completed/GE23-linux-main-stack-reservation-child-limits-indirect-recursion-and-refused-growth.md) | Linux ランタイム・スタック | ハードリミット／拡張拒否テスト・5 ホスト CI 追加、子プロセス `RLIMIT_STACK` 分離、間接再帰対応、arm64 拒否確率実測 | `ci:full` | P2 | M | 承認済み（2027-01-02、委任決定） |
| [PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md) | 計測基盤・Windows CI | `push-append`／`fuse-pick` 基準反復回数分離、`measured` 対 `counting` 解放差の IR 解明と規約化、Windows CI 実行追加 | `ci:windows`・`ci:targets` | P2 | M | 不要 |
| [PS27](PS27-arm64-hot-loop-placement-near-4k-boundaries.md) | arm64 コード配置・計測 | arm64 での 4 KiB 境界直前ホットループ 14〜20% 遅延のアドレス条件特定と配置固定（または計測分離表示） | `ci.yml`（arm64 実測） | P2 | S | 不要 |
| [GE24](../../_features/_completed/GE24-emit-llvm-with-wasm-host-wasi.md) | WASI CLI・SIMD 検査 | `--target wasm32 --wasm-host wasi --emit llvm` の許可と `run-styles.mjs --check-simd` `simd128` の `wasm32` 実 IR 化 | `ci.yml` | P3 | S | 承認済み（2027-01-02、委任決定） |
| [GE28](../../_features/_completed/GE28-target-datalayout-table-for-clang-17-to-20.md) | Clang 17〜20 互換・CI | x86-64 Linux Clang 17〜20 での `i128` native／`wasm32` 実行 CI ジョブ追加と 12 ターゲット `target datalayout` 整合 | `ci:targets` | P3 | S | 不要 |

## 仕様・レーン構成（G70）

レビューラウンド中は `[skip ci]` でプッシュし、全レビューコメント収束後に **`ci:full` ラベル付きトリガーコミットを 1 回だけプッシュ**して `ci.yml`・`targets.yml`・`windows.yml`・`vscode.yml` を一括検証します。

- **Lane 1（スタック予約・ランタイム・`targets-host.yml`）**: `GE22` → `GE23`（`src/test_runner.rs`, `src/driver.rs`, `src/main.rs`, `src/llvm_abi.rs`, `src/runtime/stack.c`, `src/runtime/os.c`, `.github/workflows/targets-host.yml`, `tests/stack_overflow.mjs`, `tests/windows.mjs`, `tests/platforms.mjs`）
- **Lane 2（スタイル計測基盤・arm64 配置・WASI IR・`windows-host.yml`）**: `PX11` → `PS27` → `GE24`（`benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `benchmarks/metrics.mjs`, `.github/workflows/windows-host.yml`, `tests/benchmark_styles.mjs`, `tests/benchmark_handoff.mjs`。`PS27` 候補 1 または `GE24` で `src/driver.rs`／`src/main.rs` を編集する場合は Lane 1 マージ後にリベース統合する）
- **Lane 3（Clang 17〜20 `datalayout`・`targets.yml`）**: `GE28`（`.github/workflows/targets.yml`, `src/llvm.rs`, `src/llvm_simd.rs`, `tests/targets.rs`, `tests/wasm_heap.mjs` — Lane 1・Lane 2 と完全非重複）

## 決定事項

- **D1（マルチホスト CI チケットの単一 Wave 集約）**: `GE23`（`ci:full`）・`GE28`（`ci:targets`）・`PX11`（`ci:windows`）と、それらと `src/driver.rs`・`benchmarks/run-styles.mjs` を共有する `GE22`・`PS27`・`GE24` を 1 本の Wave にまとめ、5 ホスト CI の待機コストを最小化する。
- **D2（`G64` の Wave 外維持）**: `G64` は macOS arm64 runner の次回シグナル発生または 150 run 無再発完了待ちの `blocked` 調査チケットであるため、本 Wave の完了条件をブロックしないよう Wave 外に維持する。

## テスト計画

- ローカルで `sh scripts/check-runtime-includes.sh`、`node tests/platforms.mjs`、`node tests/stack.mjs`、`node tests/stack_overflow.mjs`、`node tests/os.mjs`、`node tests/computations.mjs`、`node tests/wasm_heap.mjs`、`node tests/codegen_units.mjs`、`node tests/benchmark_report.mjs`、`node tests/benchmark_styles.mjs`、`node tests/benchmark_handoff.mjs`、T2 フル Rust テスト、および `node scripts/check-pr-ready.mjs` を通過させた後、PR で `ci:full` を 1 回実行して Linux x64／arm64・macOS arm64・Windows x64／arm64・Clang 17〜20 マトリクスを全件確認する。

## 受け入れ条件

- [x] 全子チケット（`GE22`・`GE23`・`PX11`・`PS27`・`GE24`・`GE28`）が完了し、`_completed/` へ移動されている。
- [x] 定数スタック検査テストの `8MiB` 固定と対照検査、`test`／`bench` のスタック予約、Linux のハードリミット／拡張拒否／子プロセス分離／間接再帰対応、および Windows 予約検査が全対象ホストの CI で通過する。
- [x] Clang 17〜20（x86-64 Linux `targets.yml`）での `i128` native／`wasm32` テストと `target datalayout` 整合が通過し、Clang 21 以降の出力が不変である。
- [x] `push-append`・`fuse-pick` のノイズフロア割れ解消、`counting`／`measured` 解放回数規約、arm64 ループ配置計測結果、`wasm32` 実 IR による `simd128` 検査、および Windows CI での `benchmark_styles.mjs`・`benchmark_handoff.mjs` 成功が確認・記録されている。
- [x] `node scripts/check-pr-ready.mjs` および `ci:full` 全ワークフローが通過する。
