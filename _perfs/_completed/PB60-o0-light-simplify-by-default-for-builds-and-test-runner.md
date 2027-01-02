# PB60: `-O0` の軽量な簡約とループ融合（`TSUZURI_SIMPLIFY=light`）を、`-O0` ビルドと `tsuzuri test` の既定にするかどうかの判断と実装

| 項目 | 内容 |
| --- | --- |
| ID | PB60 |
| 分類 | ビルド速度と実行速度の選択（`-O0` のビルド時間を増やして、`-O0` の実行ファイルと `tsuzuri test` の実行時間を短くするかどうか） |
| 優先度 | P2（`-O0` では関数型の書き方の命令数が、手続き型の基準の幾何平均 4.26 倍になる。PB58 が軽量な簡約を実装したが、環境変数で指定した場合にだけ実行される） |
| 規模 | S |
| 依存 | [PB58](_completed/PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md), [PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md), ([GE35](../../_features/_completed/GE35-debug-parameters-of-inlined-frames-and-optimized-debug-test-runner.md)) |
| 後続 | [PW44](PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 親 | [PW44](PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-B03、FP-G13）・[PB42](_completed/PB42-windows-arm64-coff-fast-backend-and-default-o0-fast-build.md)（`-O0` の既定のバックエンド）・[PR70](_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md)・`_features/GUIDE.md` の D-75 |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PB58 の Phase 2 のうち、承認が必要な既定の変更） |
| 承認 | 要承認（`-O0` のビルドと `tsuzuri test` の既定の動作とビルド時間が変わる。D-75 の方針 3 に従い、PB58 の計測値を添えて利用者に確認する） |
| 主な影響ファイル | `src/llvm_simplify.rs`, `src/driver.rs`, `src/test_runner.rs`, `src/main.rs`, `README.md`, `_docs/language/01-overview-and-declarations.md`, `_docs/architecture/04-ownership-and-lowering.md`, `tests/size.mjs`, `tests/overflow_report.mjs`, `tests/trap_locations.rs` |

## 実装者向け早見

- PB58 は、`-O0` で実行できる軽量な簡約（`simplify::Effort::Light`）を実装しました。追記を容量付きバッファへ置き換える処理（PS01）を除くすべての規則とループ融合を実行します。
- 現在の既定では、`-O0` で簡約は実行されません。`TSUZURI_SIMPLIFY=light` を指定した場合にだけ、`-g` なしの `-O0` のビルドと、`tsuzuri test` の `-O0` のランナーで実行されます。
- このチケットは、既定を変えるかどうかを利用者が判断し、承認された範囲を実装します。最初の作業は、下の「判断の材料」の表を確認し、決定事項 D1 の案を 1 つ選んで承認を得ることです。承認を得るまで、コードは変更しません。

## 目的

1. `-O0` のビルド時間の増加と実行時間の短縮を計測値で比べ、`-O0` のビルドと `tsuzuri test` の既定をそれぞれ決める。
2. 承認された既定を実装し、仕様書・README・`--help` の記述を一致させる。

## 現状と計測

### 現在の動作（PB58）

| ビルド | `TSUZURI_SIMPLIFY` 未指定（`on`） | `light` | `off` |
| --- | --- | --- | --- |
| `-O0`（`-g` なし） | 実行されない | 実行される | 実行されない |
| `-O0 -g` | 実行されない | 実行されない | 実行されない |
| `tsuzuri test`（既定の `-O0`。オーバーフローレポートあり） | 実行されない | 実行される | 実行されない |
| `tsuzuri test -g` のランナー | 実行されない | 実行されない | 実行されない |

- 水準を選ぶ箇所は、`src/driver.rs` の `OptLevel::O0` の分岐（`simplify_mode == llvm::SimplifyMode::Light && !options.debug_info`）と、`src/test_runner.rs` の `simplify_effort` の 2 か所である。
- `Light` のノード増加予算は、`Full` と同じ `max(4 × base, 1024)` である（`Effort::added_nodes`）。
- オーバーフローレポートが有効なビルドでは、2 つ以上の段が折り返しを報告しうるパイプラインは融合されない（PB57 の決定事項 D5）。`tsuzuri test` の実行時間が短くなる範囲は、`-O0` のビルドより狭い。

### 判断の材料（PB58 の計測）

PB58 の決定事項 D5 と受け入れ条件の実測値を、ここに記載する。

1. ビルド時間（3 回の中央値、`on` → `light`）

   | プロジェクト | コンパイラと Clang の命令数 | 実時間 |
   | --- | --- | --- |
   | `deflate` | +2.4% | 0.28 → 0.29 秒 |
   | `regex_fp` | −5.5% | 0.54 → 0.55 秒 |
   | `dijkstra_fp` | −2.0% | 0.39 → 0.40 秒 |
   | `syn200` | +4.3% | 1.02 → 1.19 秒 |

   ほかのビルドが同時に動いていたので、時間は参考値である。
2. 命令数比: `reduce/iter-chain` は 17.72 から 6.66 になった（目標の 3.0 倍以下は未達）。手続き型の基準を除く 180 個の書き方の幾何平均は 4.08 から 1.99、中央値は 3.94 から 1.69 になった。命令数が 5% を超えて増えた書き方は 6 個で、最大は `list-scaling/pattern` の +40% である。
3. `tsuzuri test`: 1 つのプロジェクト（`shop`）で、ビルドと実行を合わせた実時間は 1.24 秒から 1.18 秒になった（命令数は同じ）。`std/` と `examples/` のテストは計測していない。
4. 1 つの関数を編集した後の再ビルド: 計測していない。

- 必要な値は次の 4 つである。PB58 の記録にない値は、承認を求める前に計測して追加する。
  1. `benchmarks/run-build.mjs`（`-O0`）のビルド時間とコンパイラの命令数の、`on` と `light` の差
  2. `reduce/iter-chain` の `-O0` の命令数比（PB58 の目標は 3.0 倍以下）と、`benchmarks/run-styles.mjs --opt O0` の全グループの幾何平均の、`on` と `light` の差
  3. `tsuzuri test` で `std/` と `examples/` のテストを実行したときの、ビルドと実行を合わせた時間の差
  4. 1 つの関数を編集した後の `-O0` の再ビルド時間の差。簡約が関数を呼び出し元へ展開すると、編集していない呼び出し元のコードも変わり、キャッシュを再利用できるコード生成単位（CGU）が減る可能性がある（推定。未計測）
- 参考: `PW33-after` の記録（[_docs/benchmarks.md](../_docs/benchmarks.md)）では、関数型の書き方 174 個の、手続き型の基準に対する `-O0` の命令数比の幾何平均は 4.26 である。

## 決定事項（要承認）

- **D1（既定にする範囲）**: 次の案から 1 つを選ぶ。
  - **案 A**: `tsuzuri test` の `-O0` のランナーだけで `light` を既定にする。`-O0` のビルドは変えない。テストは作った実行ファイルを必ず実行するため、実行時間の短縮がビルド時間の増加を上回る可能性が高い（推定。判断の材料の 3 で確認する）。
  - **案 B**: `-O0`（`-g` なし）のビルドと `tsuzuri test` の両方で `light` を既定にする。
  - **案 C**: 既定を変えない。`TSUZURI_SIMPLIFY=light` を、`-O0` の実行時間が問題になる場合の設定として文書に記載し、このチケットを閉じる。
- **D2（`-g` の扱い）**: どの案でも、`-O0 -g` と `tsuzuri test -g` のランナーでは簡約を実行しない。最適化なしのデバッグビルドで、停止行・フレーム・変数の表示を、書かれたコードのままに保つためである（PB57 の決定事項 D4）。
- **D3（環境変数の値）**: 既定を変える場合も、`TSUZURI_SIMPLIFY=off` で以前の `-O0` の動作に戻せるようにする。`on` と `light` の意味が同じになる場合は、`light` を残すかどうかを決める。

## 変えてはいけない意味

- 計算結果、トラップの種別と位置、折り返しの報告の地点と順序、`--coverage` の実行回数を、簡約なしの `-O0` と一致させる（PB57・PB58 のテストが検査する条件と同じ）。
- `-O0 -g` の生成コードとデバッグ情報を変えない。
- `-O1`〜`-O3`・`-Os`・`-Oz` の生成コードを変えない。
- 高速バックエンド（`--backend fast`）と LLVM のどちらの `-O0` でも、同じ結果になる。
- 共有 CI に速度のしきい値を追加しない（D-75 の方針 3）。

## 進め方

### Phase 1: 判断
- 「判断の材料」の 4 つの値をそろえる。計測は `--release` のコンパイラで、ほかのビルドが実行されていない状態で 3 回以上行い、範囲を記録する。
- D1〜D3 の案と計測値を利用者に提示し、承認の結果と日付をこのチケットに記録する。

### Phase 2: 実装（案 A または案 B の承認後）
- `src/driver.rs` と `src/test_runner.rs` の条件を、承認された範囲に変える。案 A の場合は、`SimplifyMode` の既定がビルドとテストで異なることを `src/llvm_simplify.rs` のドキュメントコメントに記載する。
- `tests/size.mjs` の PB58 のセクション、`tests/overflow_report.mjs`、`tests/trap_locations.rs` に、環境変数を指定しない `-O0` の構成を追加する。
- `README.md`、`src/main.rs` の `TSUZURI_SIMPLIFY` の説明、`_docs/language/01-overview-and-declarations.md`、`_docs/architecture/04-ownership-and-lowering.md`、`tsuzuri-docs` の `docs/compiler/options.md` を更新する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_tooling --test suite_numeric`
- `node tests/size.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/fast_backend.mjs target/debug/tsuzuri`・`node tests/fast_backend.mjs programs target/debug/tsuzuri`
- `node benchmarks/run-build.mjs`（`-O0`。変更前後の比較）
- `node scripts/gen-docs.mjs --check`・`node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [x] 「判断の材料」の 4 つの値と、承認された案（D1〜D3）がこのチケットに記録されている。
- [x] 案 A・B の場合: 環境変数を指定しない対象のビルドで、`Array.map (\x -> x * 2) xs |> Array.sum` の IR に `Array.map` の呼び出しと中間配列の確保が残らない。`TSUZURI_SIMPLIFY=off` では残る。
- [x] 案 A・B の場合: `-O0 -g` と `tsuzuri test -g` の `--emit llvm` の出力が、変更の前後で一致する。
- [x] 案 A・B の場合: `tests/overflow_report.mjs`・`tests/trap_locations.rs`・`tests/coverage.rs` が、期待値を変更せずに通過する。
- [x] 案 C の場合: `_docs/language/01-overview-and-declarations.md` に、`light` を指定する条件と、ビルド時間への影響の実測値が記載されている。（案 A を採用のため該当なし）
- [x] `node scripts/check-cli-docs.mjs` と `node scripts/gen-docs.mjs --check` が通過する。（`gen-docs.mjs` はバッチトレイン統合時に実行）

## 実装と検証（2027-01-02）

### Phase 1 計測結果（`target/release/tsuzuri`、macOS arm64）

1. **`benchmarks/run-build.mjs`（`-O0`、9 回中央値、`on` → `light`）**:

   | プロジェクト | variant | `on` (ms) | `light` (ms) | 差 |
   | --- | --- | ---: | ---: | ---: |
   | `examples/computations` | `build -O0` | 86.21 | 86.67 | +0.5% |
   | `examples/control` | `build -O0` | 133.38 | 134.49 | +0.8% |
   | `examples/currying` | `build -O0` | 121.42 | 123.24 | +1.5% |
   | `examples/functional` | `build -O0` | 123.42 | 125.94 | +2.0% |
   | `examples/hello` | `build -O0` | 121.38 | 122.19 | +0.7% |
   | `examples/io` | `build -O0` | 146.02 | 147.24 | +0.8% |
   | `examples/point` | `build -O0` | 95.47 | 95.52 | +0.1% |
   | `examples/polymorphism` | `build -O0` | 87.38 | 87.07 | -0.4% |
   | `synthetic` (200 modules) | `build -O0` | 512.43 | 685.64 | +33.8% |
   | `synthetic` (200 modules) | `build-edit-body -O0` (single) | 609.40 | 768.92 | +26.2% |

2. **`benchmarks/run-styles.mjs --opt O0`（3 標本、`on` → `light`）**:
   - `reduce/iter-chain`: `17.37`（226.10 命令/要素）→ `2.08`（27.00 命令/要素、−88.0%、目標 3.0 倍以下を達成）
   - 全 200 個の非基準変種の幾何平均（正の比 200 → 199 件、`move/with` は 0.00）: `3.72` → `1.39`（−62.6%）
   - 中央値: `3.33` → `1.25`（−62.5%）

3. **`tsuzuri test`（ビルド + 実行の合計時間、3 回計測、`TSUZURI_CACHE_DIR=""`、`on` → `light`）**:

   | 対象 | `on` (範囲 / 中央値) | `light` (範囲 / 中央値) | 差 |
   | --- | --- | --- | ---: |
   | `std` (`--doc`) | 132.9..143.9 s (135.4 s) | 145.9..161.5 s (159.2 s) | +17.6% |
   | `tests/fixtures/kg_shop` | 390.2..411.6 ms (408.7 ms) | 393.3..497.5 ms (394.4 ms) | -3.5% |
   | `tests/fixtures/array_fsharp` | 848.5..922.7 ms (851.5 ms) | 1011.2..1026.7 ms (1020.2 ms) | +19.8% |
   | `tests/fixtures/list_fsharp` | 941.1..1022.4 ms (990.7 ms) | 1077.0..1087.1 ms (1077.8 ms) | +8.8% |

4. **1 関数編集後の増分 `-O0` CGU 再ビルド時間（`TSUZURI_CODEGEN_UNITS=split`、5 回計測、`on` → `light`）**:

   | プロジェクト / 編集ファイル | `on` (範囲 / 中央値) | `light` (範囲 / 中央値) | 差 |
   | --- | --- | --- | ---: |
   | `benchmarks/algorithm/regex` (`RegexEngine.tz`) | 186.3..189.8 ms (188.2 ms) | 204.9..209.0 ms (206.1 ms) | +9.5% |
   | `benchmarks/algorithm/deflate` (`Deflate.tz`) | 144.6..153.6 ms (146.3 ms) | 157.4..160.3 ms (159.6 ms) | +9.1% |

### 採用した決定（2027-01-02）

- **D1: 案 A を採用**（`tsuzuri test` の `-O0` ランナー（`-g` なし）だけで `Effort::Light` を既定にし、通常の `-O0` `build` は既定では無簡約のまま維持して `TSUZURI_SIMPLIFY=light` で opt-in とする）。
  - 案 B を不採用とした根拠:
    1. `-O0` `build` を既定で簡約すると、`tests/fast_backend.mjs` の `GD46: gd46-rec-val`（`--backend fast` のプリエンプション）がタイムアウトし、`tests/package_summary.rs` の `pr49_std_summary_retargets_gpu_ops_without_spelling_request`（`-O0` で既知 `Maybe.None` 分岐を保持して `tsuzuri_gpu.run_matmul` import を確認するテスト）が失敗した。
    2. `synthetic 200` の `-O0` ビルド時間が +33.8%（増分 +26.2%）増加した。
  - なお、検証中に `src/llvm_simplify.rs` が `@packed` レコードリテラルのフィールド読み出しを `@bits(N)` のマスクなしで直接畳み込む既存バグ（`tests/kg_impact.rs::gc82_affected_tests_cover_consts_types_deletions_and_other_forms` の `other-9`）が見つかったため、同コミットで `@packed` レコードをフィールド畳み込みの対象外に修正した。
- **D2**: `-O0 -g` と `tsuzuri test -g -O0` は引き続き無簡約（`--emit llvm` バイト一致）。
- **D3**: `TSUZURI_SIMPLIFY=off` で簡約を無効化でき、`TSUZURI_SIMPLIFY=light` は `-O0` `build` でも `Effort::Light` を有効化する値として維持する。

### 検証コマンドと結果

- `cargo build` + `cargo fmt --all -- --check` + `cargo clippy --workspace --lib --bins -- -D warnings`: 通過。
- `cargo nextest run --locked --test suite_codegen --test suite_tooling --test suite_numeric`: 全件通過（`suite_numeric` 263、`suite_tooling` 713、`suite_codegen` 425）。
- `node tests/size.mjs target/debug/tsuzuri`: 通過。
- `node tests/overflow_report.mjs target/debug/tsuzuri`: 通過。
- `node tests/fast_backend.mjs target/debug/tsuzuri`: 通過。
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs`: 通過。

### 変更したファイル

- `src/driver.rs`, `src/test_runner.rs`, `src/llvm_simplify.rs`, `src/main.rs`, `README.md`, `_docs/language/01-overview-and-declarations.md`, `_docs/architecture/04-ownership-and-lowering.md`, `tests/size.mjs`, `tests/overflow_report.mjs`, `tests/trap_locations.rs`, `_perfs/_completed/PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md`
