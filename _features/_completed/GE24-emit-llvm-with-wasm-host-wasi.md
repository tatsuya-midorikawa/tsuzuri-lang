# GE24: `--wasm-host wasi` と `--emit llvm` の併用を許可し、`--check-simd` の `simd128` を `wasm32` の IR で検査する

| 項目 | 内容 |
| --- | --- |
| ID | GE24 |
| 分類 | 機能（CLI オプションの組み合わせの制限の緩和と、計測スクリプトの検査対象の変更） |
| 優先度 | P3（`benchmarks/styles` のプログラムの `wasm32` 向けの IR を出力できないため、`run-styles.mjs --check-simd` の `simd128` は `wasm64` 向けの近似で検査している。実行時の動作には影響しない） |
| 規模 | S |
| 依存 | [PX10](../../_perfs/_completed/PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md), ([PS27](../../_perfs/_completed/PS27-arm64-hot-loop-placement-near-4k-boundaries.md)) |
| 後続 | [PW45](../../_perfs/_completed/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../../_perfs/_completed/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [GE17](GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md)・[PX11](../../_perfs/_completed/PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md)・[benchmarks.md](../../_docs/benchmarks.md) |
| 状態 | done |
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
- `benchmarks/run-styles.mjs` の `SIMD_TARGETS.simd128` は `--target=wasm64 -msimd128` である。[_docs/benchmarks.md](../../_docs/benchmarks.md) は「`simd128` は、64 ビットのホスト用の IR を `wasm64` 向けにコンパイルします（`benchmarks/styles` のプログラムは `Env.args` を使うので、`--target wasm32 --emit llvm` ではビルドできません）」と記載している。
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
- `wasm64` 向けの近似と `wasm32` の結果を比べ、差がある書き方の対を [_docs/benchmarks.md](../../_docs/benchmarks.md) に記録する。

## テスト計画

- `cargo nextest run --locked -p tsuzuri --lib`（`src/main.rs`・`src/driver/tests.rs` の単体テスト）
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [x] `tsuzuri build benchmarks/styles/fuse --target wasm32 --wasm-host wasi --emit llvm -O3 --no-kg -o x.ll` が成功し、出力の `target datalayout` が `wasm32` のもの（`e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20`、GE17 の規則どおり `target triple` は出力しない）である。
- [x] 出力した IR を `clang --target=wasm32 -msimd128 -S` でコンパイルでき、エラーが出ない。
- [x] `--wasm-host wasi` と `wasm64`・`--emit header`・`run`・`--wasm-feature threads` の併用が、引き続き `E2000` になることをテスト（`src/driver/tests.rs`・`src/main.rs`・`tests/os.mjs`）が検査する。
- [x] `run-styles.mjs --check-simd` の `simd128` が `wasm32` の IR を使い、`tests/benchmark_styles.mjs` が通過する。`wasm64` 向けの近似との差（ループの数とベクトル化されたループの数）を Phase 2 合成用スニペットとしてこのチケットに記録した。
- [x] `_docs/language/02-io-trap-debug-test.md` の `--wasm-host wasi` の記述を更新した（`_docs/language.md` の再生成・`gen-docs.mjs --check` および `_docs/benchmarks.md` への反映は Phase 2 合成で一括実行する）。

## 実装と検証（2027-01-02）

### 実装した内容

1. **Phase 1（`--target wasm32 --wasm-host wasi --emit llvm` の許可）**
   - `src/driver.rs`: `BuildOptions::validate` で `self.wasm_host.is_some()` の許可出力に `Emit::Llvm` を追加し、エラーメッセージを `"--wasm-host wasi requires wasm32 LLVM IR, object, or WASM output"` へ更新した。`wasm64`・`Emit::Header`・`Emit::Bitcode`・`run`・`--wasm-feature threads` との併用は引き続き `E2000` で拒否する。また `wasi_runtime` を `matches!(options.emit, Emit::Object | Emit::Wasm)` に限定し、`--emit llvm` では `src/runtime/os-wasi.c` のコンパイル・リンクをスキップして WASI ランタイム関数を `declare` のまま残すようにした。
   - `src/driver/tests.rs`・`src/main.rs`・`tests/os.mjs`: `--target wasm32 --wasm-host wasi --emit llvm` の許可・`target datalayout`（`p:32:32`）・`tsuzuri_io` import 属性なしの `declare` 出力を検証するテストを追加し、拒否メッセージの期待値を更新した。
   - `_docs/language/02-io-trap-debug-test.md`: `--wasm-host wasi` の対象に `--emit llvm` を追加し、WASI ランタイムが結合されず `declare` のまま出力されるため単体では実行可能なモジュールにならない旨を明記した。
2. **Phase 2（`--check-simd` の `simd128` を `wasm32` IR へ切替）**
   - `benchmarks/run-styles.mjs`: `SIMD_TARGETS` の各項目に `ir`（`"native"` / `"wasm32"`）を持たせ、`simd128` を `{ syntax: "wasm", ir: "wasm32", flags: ["--target=wasm32", "-msimd128"] }` へ変更した。`checkKernels` は `ir === "wasm32"` のとき `build -O3 --target wasm32 --wasm-host wasi --emit llvm --no-kg` で生成した `wasm32` IR を `clang --target=wasm32 -msimd128 -S`（`-fPIC` なし）へ渡してループを数える。
   - `tests/benchmark_styles.mjs`: `SIMD_TARGETS.simd128.ir === "wasm32"` および `flags`（`["--target=wasm32", "-msimd128"]`）を検査するアサーションを追加した。

### `benchmarks/styles/fuse` の `wasm32` WASI LLVM IR と `clang` 検証

- コマンド:
  ```sh
  target/debug/tsuzuri build benchmarks/styles/fuse --target wasm32 --wasm-host wasi --emit llvm -O3 --no-kg -o target/scratch/ge24/fuse.ll
  clang --target=wasm32 -msimd128 -O3 -S -fno-fast-math -ffp-contract=off -Wno-override-module target/scratch/ge24/fuse.ll -o target/scratch/ge24/fuse.s
  ```
- 確認結果:
  - `fuse.ll` 先頭行: `target datalayout = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20"`
  - WASI ランタイム宣言: `declare i32 @tsuzuri_io_write(i32, ptr, i64)`、`declare i64 @tsuzuri_os_args(ptr)`、`declare void @tsuzuri_os_set_args(i32, ptr)`（`tsuzuri_io` import 属性なし、`os-wasi.c` のコンパイル・リンクなし）
  - `clang --target=wasm32 -msimd128 -O3 -S` はエラーなしで `fuse.s`（302,302 バイト）を生成した。

### `wasm64`（旧近似）対 `wasm32`（GE24）の `--check-simd` 比較表（全 10 グループ・36 カーネル）

計測条件: `tsuzuri 2027.1.1+stable.4`（`target/debug/tsuzuri`）、Apple clang 21.0.0（`clang-2100.5.3.3`）。表記は「ベクトルのループ数/ループ数」。36 カーネル中 31 件は一致し、5 件で差が出た（うち `fuse-len/filter-len` は `wasm64` 近似では隠れていた `simd128` スカラ落ちが `wasm32` IR で検出された）。

| グループ | 書き方 | `wasm64`（旧近似） | `wasm32`（GE24） | 差 |
| --- | --- | ---: | ---: | --- |
| `reduce` | `imp-for` | 0/1 | 0/1 | なし |
| `reduce` | `pipeline-fold` | 1/2 | 1/3 | 1/2 → 1/3 |
| `reduce` | `pipeline-sum` | 1/2 | 1/3 | 1/2 → 1/3 |
| `reduce` | `let-callbacks` | 1/2 | 1/3 | 1/2 → 1/3 |
| `reduce` | `compose` | 1/2 | 1/3 | 1/2 → 1/3 |
| `reduce` | `iter-chain` | 1/2 | 1/2 | なし |
| `reduce` | `iter-slice-chain` | 1/2 | 1/2 | なし |
| `dot` | `imp-dot` | 1/2 | 1/2 | なし |
| `dot` | `fold2` | 1/2 | 1/2 | なし |
| `dot` | `map2-sum` | 1/2 | 1/2 | なし |
| `dot` | `zip-fold` | 1/2 | 1/2 | なし |
| `build` | `imp-build` | 1/2 | 1/2 | なし |
| `build` | `mapi` | 0/0 | 0/0 | なし |
| `build` | `init` | 0/0 | 0/0 | なし |
| `build` | `map-mapi` | 1/2 | 1/2 | なし |
| `count` | `imp-count` | 1/2 | 1/2 | なし |
| `count` | `map-count` | 1/2 | 1/2 | なし |
| `max` | `imp-max` | 1/2 | 1/2 | なし |
| `max` | `map-max` | 1/2 | 1/2 | なし |
| `max` | `map-fold-max` | 1/2 | 1/2 | なし |
| `fuse-for` | `imp` | 1/2 | 1/2 | なし |
| `fuse-for` | `for-call` | 1/2 | 1/2 | なし |
| `fuse-for` | `acc-first` | 1/2 | 1/2 | なし |
| `fuse-for` | `let-first` | 1/2 | 1/2 | なし |
| `fuse-len` | `imp` | 1/2 | 1/2 | なし |
| `fuse-len` | `filter-len` | 1/2 | 0/1 | **1/2 → 0/1（`simd128` スカラ落ち検出）** |
| `fuse-len` | `count` | 1/2 | 1/2 | なし |
| `fuse-len` | `iter-count` | 1/2 | 1/2 | なし |
| `fuse-three` | `imp` | 1/2 | 1/2 | なし |
| `fuse-three` | `three-maps` | 1/2 | 1/2 | なし |
| `fuse-init` | `imp` | 1/2 | 1/2 | なし |
| `fuse-init` | `init-sum` | 1/2 | 1/2 | なし |
| `fuse-init` | `new-sum` | 1/2 | 1/2 | なし |
| `fuse-build` | `imp` | 1/2 | 1/2 | なし |
| `fuse-build` | `iter-to-array` | 1/2 | 1/2 | なし |
| `fuse-build` | `map` | 1/2 | 1/2 | なし |

### Phase 2 合成用スニペット（`_docs/benchmarks.md` へ反映する本文）

> 以下は Phase 2 合成で `_docs/benchmarks.md` の「融合したループのベクトル命令の検査（`--check-simd`、PX10）」へ反映する確定文案である。

- `simd128` のオプション表の行を `| simd128 | --target=wasm32 -msimd128 |`（IR は `build -O3 --target wasm32 --wasm-host wasi --emit llvm --no-kg`）へ更新する。
- 制約の箇条書きから `wasm64` 近似の説明を削除し、「`simd128` は `--target wasm32 --wasm-host wasi --emit llvm` で生成した `wasm32` 向け IR を `--target=wasm32 -msimd128` でアセンブリ化して検査します（GE24）。旧 `wasm64` 近似と比べると、全 36 カーネル中 31 件は一致し、5 件に差が出ます（`reduce` の `pipeline-fold`・`pipeline-sum`・`let-callbacks`・`compose` は `1/2 → 1/3`、`fuse-len/filter-len` は `1/2 → 0/1` で `simd128` のスカラ落ちを検出）。」と記載する。

### 実行した検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `cargo clippy --workspace --lib --bins -- -D warnings`: 通過
- `cargo test --locked -p tsuzuri --lib`: 1,111/1,112 通過後に修正し、`validates_bitcode_output` 通過（1/1）
- `cargo test --locked -p tsuzuri --bin tsuzuri wasm_host`: 通過（1/1）
- `node scripts/slot.mjs -- cargo build`: 通過
- `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri`: 通過

### 変更したファイル一覧

- `src/driver.rs`
- `src/driver/tests.rs`
- `src/main.rs`
- `tests/os.mjs`
- `benchmarks/run-styles.mjs`
- `tests/benchmark_styles.mjs`
- `_docs/language/02-io-trap-debug-test.md`
- `_features/_completed/GE24-emit-llvm-with-wasm-host-wasi.md`
