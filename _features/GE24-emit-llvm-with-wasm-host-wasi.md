# GE24: `--wasm-host wasi` と `--emit llvm` の併用を許可し、`--check-simd` の `simd128` を `wasm32` の IR で検査する

| 項目 | 内容 |
| --- | --- |
| ID | GE24 |
| 分類 | 機能（CLI オプションの組み合わせの制限の緩和と、計測スクリプトの検査対象の変更） |
| 優先度 | P3（`benchmarks/styles` のプログラムの `wasm32` 向けの IR を出力できないため、`run-styles.mjs --check-simd` の `simd128` は `wasm64` 向けの近似で検査している。実行時の動作には影響しない） |
| 規模 | S |
| 依存 | [PX10](../_perfs/_completed/PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md), ([PS27](../_perfs/PS27-arm64-hot-loop-placement-near-4k-boundaries.md)) |
| 後続 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [GE17](_completed/GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md)・[PX11](../_perfs/PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md)・[benchmarks.md](../_docs/benchmarks.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PX09・PX10 の実装報告の起票候補 2） |
| 承認 | 要承認（`E2000` で拒否している CLI オプションの組み合わせを受け付けるようにする。仕様書が拒否の理由を記載している） |
| 主な影響ファイル | `src/driver.rs`, `src/main.rs`, `src/driver/tests.rs`, `benchmarks/run-styles.mjs`, `tests/benchmark_styles.mjs`, `_docs/language/02-io-trap-debug-test.md`, `_docs/benchmarks.md` |

## 実装者向け早見

- `tsuzuri build --target wasm32 --wasm-host wasi --emit llvm` は `E2000` で拒否されます。仕様書は理由を「WASI ランタイム `src/runtime/os-wasi.c` を静的結合できず未解決インポートが残存してしまうため」と記載しています。
- `benchmarks/styles` のプログラムは `Env.args` を使うため、`--wasm-host wasi` なしの `--target wasm32 --emit llvm` でもビルドできません。この結果、`wasm32` 向けの IR を得る方法がありません。
- `run-styles.mjs --check-simd` は、64 ビットのホスト用の IR を Clang で各命令セット向けにコンパイルしてループを数えます。`simd128` は `--target=wasm64 -msimd128` でコンパイルしています。

## 目的

1. IR を調べる目的で、`--wasm-host wasi` を指定した `wasm32` のプログラムの LLVM IR を出力できるようにする。
2. `--check-simd` の `simd128` を、実際に出力する `wasm32` の IR で検査する。

## 現状と計測

- 再現:

  ```text
  target/release/tsuzuri build benchmarks/styles/fuse --target wasm32 --wasm-host wasi --emit llvm -O3 --no-kg -o x.ll
  error[E2000]: --wasm-host wasi requires wasm32 object or WASM output
  ```

- 検査の位置: `src/driver.rs` の `self.wasm_host.is_some() && (self.target != Target::Wasm32 || !matches!(self.emit, Emit::Object | Emit::Wasm))`（`DiagnosticKind::OptionRequiresBuild`）。`src/main.rs` と `src/driver/tests.rs` のテストが、`--emit llvm` との併用が拒否されることを検査している。
- 仕様書（`_docs/language/02-io-trap-debug-test.md`）: 「`--wasm-feature threads`、wasm64 ターゲット、`--emit llvm`、`--emit header`、ならびに `run` サブコマンドとの併用は `E2000` エラーとなります（`--emit llvm` は、WASI ランタイム `src/runtime/os-wasi.c` を静的結合できず未解決インポートが残存してしまうため拒否されます）。」
- `benchmarks/run-styles.mjs` の `SIMD_TARGETS.simd128` は `--target=wasm64 -msimd128` である。[_docs/benchmarks.md](../_docs/benchmarks.md) は「`simd128` は、64 ビットのホスト用の IR を `wasm64` 向けにコンパイルします（`benchmarks/styles` のプログラムは `Env.args` を使うので、`--target wasm32 --emit llvm` ではビルドできません）」と記載している。
- `wasm32` と `wasm64` でベクトル化の結果が一致するかどうかは、確認されていない。
- 比較: `--wasm-feature webgpu` と `--wasm-feature jspi` は、`--emit llvm` との併用を受け付ける（`src/driver.rs` の同じ検査の列）。

## 変えてはいけない意味

- `--wasm-host wasi` の `--emit object`・`--emit wasm` の出力を変えない。
- `--wasm-host wasi` と、`wasm64`・`--emit header`・`run`・`--wasm-feature threads` の併用は、引き続き `E2000` にする。
- `--wasm-host` を指定しない `--emit llvm` の出力を変えない。
- 出力する IR の先頭行（`target datalayout`・`target triple`）は、GE17 の規則に従う。

## 進め方

### Phase 1: `--emit llvm` の許可（要承認）
- `--target wasm32 --wasm-host wasi --emit llvm` を受け付け、プログラムの IR を出力する。WASI ランタイムの関数は宣言（`declare`）のまま残る。このことを仕様書に記載し、出力した IR だけでは実行できるモジュールにならないことを明記する。
- `src/main.rs`・`src/driver/tests.rs` の、拒否を検査しているテストを更新する。エラーメッセージの文言（`--wasm-host wasi requires wasm32 object or WASM output`）を、受け付ける出力に合わせて変更する。

### Phase 2: `--check-simd` の `simd128`
- `run-styles.mjs --check-simd` の `simd128` を、`--target wasm32 --wasm-host wasi --emit llvm` の IR から作ったアセンブリで検査する。
- `wasm64` 向けの近似と `wasm32` の結果を比べ、差がある書き方の対を [_docs/benchmarks.md](../_docs/benchmarks.md) に記録する。

## テスト計画

- `cargo nextest run --locked -p tsuzuri --lib`（`src/main.rs`・`src/driver/tests.rs` の単体テスト）
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [ ] `tsuzuri build benchmarks/styles/fuse --target wasm32 --wasm-host wasi --emit llvm -O3 --no-kg -o x.ll` が成功し、出力の `target triple` と `target datalayout` が `wasm32` のものである。
- [ ] 出力した IR を `clang --target=wasm32 -msimd128 -S` でコンパイルでき、エラーが出ない。
- [ ] `--wasm-host wasi` と `wasm64`・`--emit header`・`run`・`--wasm-feature threads` の併用が、引き続き `E2000` になることをテストが検査する。
- [ ] `run-styles.mjs --check-simd` の `simd128` が `wasm32` の IR を使い、`tests/benchmark_styles.mjs` が通過する。`wasm64` 向けの近似との差（ループの数とベクトル化されたループの数）を [_docs/benchmarks.md](../_docs/benchmarks.md) に記録する。
- [ ] `_docs/language/02-io-trap-debug-test.md` の `--wasm-host wasi` の記述と [_docs/benchmarks.md](../_docs/benchmarks.md) の `simd128` の記述が実装と一致し、`node scripts/gen-docs.mjs --check` と `node scripts/check-cli-docs.mjs` が通過する。
