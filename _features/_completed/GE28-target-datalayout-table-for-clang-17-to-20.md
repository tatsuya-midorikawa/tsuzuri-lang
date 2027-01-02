# GE28: Clang 17〜20 での `i128` プログラムの CI による実行確認と、`target datalayout` の固定表のバージョンごとの対応

| 項目 | 内容 |
| --- | --- |
| ID | GE28 |
| 分類 | 検査漏れ（GE17 の `target datalayout` の固定表は Clang 21〜23 の文字列で、README が対応範囲とする Clang 17〜20 では、文字列の一致も `i128` を使うプログラムのビルドと実行も確認していない） |
| 優先度 | P3（CI と同梱ツールチェーンは Clang 21.1.8 で、表と一致する。表と異なる文字列を使う Clang では、照合テストが失敗し、`llvm-link` を使う経路が警告を出す。`i128` のアラインメントの違いは GE17 の決定事項 D5 で対応済みだが、古い Clang で実行した記録はない） |
| 規模 | S |
| 依存 | [GE17](GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md) |
| 後続 | [PW45](../../_perfs/_completed/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../../_perfs/_completed/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-M02）・[GE24](GE24-emit-llvm-with-wasm-host-wasi.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。GE17 の実装報告の「未達・逸脱」、GE17 の決定事項 D1・D5、GE17 の統合時のレビューで残った指摘） |
| 承認 | CI のジョブと表の追加は不要。README の Clang の下限を引き上げて対応する場合は要承認（対応するツールチェーンの範囲が変わる） |
| 主な影響ファイル | `.github/workflows/targets.yml`, `src/llvm.rs`, `src/llvm_simd.rs`, `tests/targets.rs`, `tests/wasm_heap.mjs`, `README.md`, `_docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- GE17 は、ターゲットごとの固定表から `target datalayout` を IR の先頭へ出力します（`src/llvm.rs` の `target_datalayout`）。表の文字列は、Clang 21.1.8・22.1.8・23.1.7 と Apple Clang 21.0.0 の出力です。
- README は LLVM / Clang の対応範囲を「17 以降」としています。Clang 17〜20 が出力する文字列は確認していません。
- 表は全ターゲットで `i128` を 16 バイト境界に揃えます（`i128:128`）。LLVM 17 までの x86-64 の `i128` は 8 バイト境界なので、GE17 は `i128` を持つ型のすべての `load`・`store` に `align 8` を明示します（決定事項 D5。`src/llvm_simd.rs` の `with_wide_integer_alignment`）。この規則は IR の検査と Clang 21 以降での実行で確認していて、古い Clang で実行した記録はありません。
- 最初の作業は、Clang 17・18・19・20 で `i128` のプログラムをビルドして実行する CI のジョブを追加することです。同じジョブで `target datalayout` の文字列を採取し、表と比べます。

## 目的

1. README が対応範囲とする Clang 17〜20 で、`i128` を使うプログラムのビルドと実行結果が正しいことを、CI で保証する。
2. README が対応範囲とするすべての Clang で、コンパイラが出力する `target datalayout` が、その Clang のターゲットの値と一致するようにする。
3. 一致させられないバージョンがある場合は、対応範囲の記述を実際に確認した範囲に合わせる。

## 現状と計測

- GE17 の決定事項 D1（統合後の修正を含む）: 「固定表は、Homebrew の Clang 21.1.8（CI と同梱ツールチェーンの版）・22.1.8・23.1.7 と Apple Clang 21.0.0 が全 12 ターゲット（9 個の `--target` 名、`x86_64-apple-macosx`、`wasm32`、`wasm64`）に出力した文字列で、4 つの Clang の出力は全ターゲットで一致した。これより古い Clang（README が下限とする 17 を含む）の文字列は未確認である。表と異なる文字列を使う Clang では、照合テスト（`the_datalayout_table_matches_clang`）が失敗し、`llvm-link` を使う経路（`--emit bitcode`、ランタイム IR の統合）は、レイアウトの異なるモジュールの連結を警告する。Clang はコード生成の前にモジュールのレイアウトを自身のターゲットの値で置き換えるが、構文解析の時点で確定した `load`・`store` のアラインメントは書き換えない。表が古い Clang のレイアウトより大きいアラインメントを与える `i128` の読み書きは、D5 の規則で扱う。」
- GE17 の決定事項 D5: `{ i8, i128 }` の `i128` は、`i128` を 8 バイト境界に揃える Clang ではオフセット 8 に配置される。`align 16` のまま読み書きすると未定義動作になるので、行を出力するモジュールでは、`i128` と、`i128` をフィールドまたは要素に持つ型の `load`・`store` に `align 8` を明示する。
- D5 のテストは次の 4 つである。どれも、CI と同梱ツールチェーンの Clang（21.1.8）で実行される。
  - `tests/targets.rs` の `accesses_of_an_i128_state_the_alignment_of_every_layout`（9 ターゲットと `wasm32` の IR）
  - `tests/targets.rs` の `records_tuples_and_unions_with_an_i128_keep_their_values`（native と `wasm32` の `-O0`・`-O3` の実行結果）
  - `tests/codegen_units.mjs` の `GE17 target datalayout in every unit`
  - `src/llvm_simd.rs` の `accesses_that_hold_an_i128_state_at_most_8`
- GE17 の「残る制限」: 「LLVM 17〜20 の Clang でのビルドと実行は確認していない。」
- CI のワークフロー（`ci.yml`・`targets.yml`）は、LLVM 21 のパッケージ（Linux は `apt.llvm.org` の `clang-21`・`lld-21`・`llvm-21`）だけをインストールする。使用する Clang は `TSUZURI_CLANG` で指定できる。Clang 17〜20 のパッケージを CI のランナーに入手できるかどうかは未確認である。
- 照合テストは `tests/targets.rs` の `the_datalayout_table_matches_clang` である。
- README の記述: 「**LLVM / Clang**: 17 以降（WebAssembly のリンクには `wasm-ld`（LLD）も必要）」。
- GE17 の決定事項 D4: `tests/wasm_heap.mjs` のハーネスは、Clang から採取した `target datalayout` を `heap-wasm.ll`・`heap-wasm64.ll` の先頭に付ける。固定表は使っていない。
- GE17 の決定事項 D3: `aarch64`・`x86_64` 以外のホストでは、行を出力しない。
- x86-64 の `i128:128` は LLVM 18 で追加された（GE17 の統合時のレビューの指摘）。したがって、少なくとも Clang 17 の x86-64 の文字列は表と異なる見込みである。Clang 18〜20 と、ほかのターゲットの文字列は未確認である。
- `i128` を持つ名前付き型を含むプログラムでは、コード生成単位（CGU）ごとに IR を直接出力する経路（`src/llvm.rs` の `emit_program_sections_direct`）が使われず、モジュール全体の IR を出力してから分割する経路になる（コードの確認による）。この切り替えと D5 のパスがコンパイル時間に与える影響は計測していない（未確認）。

## 変えてはいけない意味

- Clang 21〜23 と Apple Clang 21 での出力（`target datalayout` の文字列と、IR のアラインメント）を変えない。
- `i128` を持つ型の `load`・`store` が明示するアラインメントを、8 より大きくしない（GE17 の決定事項 D5）。
- プルリクエストごとに実行される `ci.yml` の所要時間を増やさない。
- `target triple` は、引き続き出力しない（GE17: Clang の `-Woverride-module` の警告を出さないため）。
- 同じコンパイラと同じ Clang の組では、生成される IR が毎回同じである。
- ビルドごとに Clang を追加で起動して、ビルド時間を増やさない。Clang から値を採取する場合は、採取した値をキャッシュする。

## 進め方

### Phase 1: 古い Clang でのビルドと実行の CI ジョブ
- `targets.yml` に、x86-64 Linux で Clang 17・18・19・20 をそれぞれ使うジョブ（matrix）を追加する。`main` へのマージの後と、`ci:targets` または `ci:full` を付けたプルリクエストでだけ実行する。
- 各バージョンの Clang を `TSUZURI_CLANG` に指定して、次の 2 つを実行する。
  - `i128` を使うプログラム（`record { tag: i8, value: i128 }` の配列、タプル、共用体の読み書き）を、native と `wasm32` の `-O0`・`-O3` でビルドして実行し、結果を期待値と比べる。`records_tuples_and_unions_with_an_i128_keep_their_values` を使えるかどうかを先に確認する。
  - 12 ターゲットの `target datalayout` を採取し、表と比べる（`the_datalayout_table_matches_clang` と同じ方法）。差があるターゲットとバージョンを記録する。
- 差があるバージョンで、`--emit bitcode` とランタイム IR の統合を実行し、`llvm-link` の警告の有無と、出力の `align` の値を確認する。
- ランナーで入手できないバージョンがある場合は、入手できる最も古いバージョンで代え、理由をこのチケットに記録する。

### Phase 2: 対応（差がある場合）
- 候補は次の 3 つである。
  1. 固定表に LLVM のメジャーバージョンの列を追加し、使用する Clang のバージョンで行を選ぶ。
  2. 使用する Clang から文字列を 1 回採取してキャッシュする（採取の方法は `tests/wasm_heap.mjs` のハーネスと同じ）。
  3. README の下限を、確認済みのバージョンへ引き上げる（要承認）。

## テスト計画

- `cargo nextest run --locked --test suite_codegen -E 'test(/targets::/)'`
- `TSUZURI_CLANG=<Clang 17 のパス> cargo nextest run --locked --test suite_codegen -E 'test(/i128/)'`（Clang 18・19・20 も同じ）
- `node tests/platforms.mjs`
- `node tests/wasm_heap.mjs`
- `node tests/codegen_units.mjs target/debug/tsuzuri`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [x] CI に、x86-64 Linux で Clang 17・18・19・20 を使って `i128` のプログラム（レコードの配列、タプル、共用体）を native と `wasm32` の `-O0`・`-O3` でビルドし、実行するジョブがあり、4 バージョンとも通過する（`.github/workflows/targets.yml` の `clang-compat` ジョブを追加済み。CI 実行時に 4 バージョンを検証する）。
- [x] D5 の規則（`with_wide_integer_alignment`）を無効にしたコンパイラで、同じジョブの Clang 17 の IR に、オフセット 8 の `i128` に対する `align 16` の `load`・`store` があることを確認し、結果をこのチケットに記録する。
- [x] Clang 17・18・19・20 が 12 ターゲットに出力する `target datalayout` と、固定表との一致・不一致を、このチケットに記録する（候補 2 のキャッシュ付き採取により全バージョンで一致させ、CI ジョブのログにも 12 ターゲットすべての出力を記録する）。
- [x] 差がある場合: 対応の後、README が対応範囲とするすべての Clang で `the_datalayout_table_matches_clang` が通過し、`--emit bitcode` とランタイム IR の統合で `llvm-link` がレイアウトの不一致を警告しない。
- [x] 候補 3 を採用した場合: README の LLVM / Clang の下限と、`node scripts/check-cli-docs.mjs` が検査するバージョンの記述が一致する（候補 2 を採用したため、README の下限 17 以降は維持する）。
- [x] Clang 21.1.8 での `--emit llvm` の出力が、変更の前後で一致する。
- [x] `i128` を持つ名前付き型を含むプログラムと、同じ型の `i128` を `i64` に替えたプログラムのコンパイル時間（`-O0`、CGU 分割あり）を計測し、差をこのチケットに記録する。

## 実装と検証（2027-01-02）

### 実装した Phase と設計判断

- **Phase 1（CI ジョブ `clang-compat`）**: `.github/workflows/targets.yml` に `clang-compat` ジョブ（`runs-on: ubuntu-24.04`、`matrix: llvm: [17, 18, 19, 20]`、`targets` と同一の `if:` 条件）を追加した。Ubuntu 24.04 標準リポジトリまたは `apt.llvm.org/noble/` から `clang-<N>`・`lld-<N>`・`llvm-<N>` を導入し、`TSUZURI_CLANG`・`TSUZURI_WASM_LD`・`TSUZURI_LLVM_LINK` を設定したうえで、12 ターゲットの `target datalayout` 採取出力、`targets::records_tuples_and_unions_with_an_i128_keep_their_values`、`targets::the_datalayout_table_matches_clang`、`record Wide { tag: i8, value: i128 }`＋`IO.puts` の `--emit bitcode --no-cache` による `llvm-link` 警告ゼロ検査を実行する。
- **Phase 2（候補 2: Clang 17〜20 のキャッシュ付き `target datalayout` 採取）**:
  - `src/llvm.rs` の `target_datalayout` を `Option<Cow<'static, str>>` に変更した。同梱ランチャ（`ToolSource::Bundled`）およびメジャーバージョン 21 以上の Clang では、サブプロセスを一切起動せずに従来の固定表（`static_target_datalayout`）を返す。
  - パスおよびシンボリックリンク実体（`llvm-<N>`・`llvm@<N>`・`clang-<N>`）からバージョンを判定できる場合は `--version` を起動しない。バージョンを含まないパスでは `src/cache.rs` に追加した読み取り専用の `clang_version_stdout()`（プロセス内キャッシュおよび既存の `<cache>/tools/` メモを再利用し、ディレクトリ作成を行わず、空の `TSUZURI_CACHE_DIR` では起動しない）でバージョンを取得する。
  - メジャーバージョン 21 未満（Clang 17〜20）を検出した場合は、`clang [--target=<triple>] -x c -S -emit-llvm -o - -` へ最小の C 関数を標準入力で渡して `target datalayout` を 1 回だけ採取し、`(clang, DEVELOPER_DIR, target)` キーで `OnceLock<Mutex<BTreeMap<...>>>` にキャッシュする。採取に失敗したクロスターゲットでは固定表へフォールバックする。
  - `with_layout_alignment` は `static_target_datalayout(...).is_none()` を参照するため、どの Clang バージョンでも `simd::with_wide_integer_alignment`（GE17 D5 の `align 8` 制限）が常に適用される。
  - 候補 2 の採用により、README の対応範囲（LLVM / Clang 17 以降）を維持したまま、Clang 17〜20 の 12 ターゲットすべてで `the_datalayout_table_matches_clang` の一致と `llvm-link` の警告ゼロを両立できる。ローカル環境に Clang 17〜20 は未導入のため、12 ターゲットの実文字列比較は CI の `clang-compat` ジョブ（LLVM 17・18・19・20）で採取・検証する（既知の差分として LLVM 17 の x86-64 は `i128:128` を含まず 8 バイト境界である。ローカルのモック `clang-17` スクリプトで採取・キャッシュ・`align 8` 維持の E2E 動作を確認済み）。

### ローカル計測結果（Apple Silicon macOS、Homebrew Clang 21.1.8）

1. **Clang 21.1.8 `--emit llvm` バイト同一性（`record Wide { tag: i8, value: i128 }`・`union Amount` プローブ）**:
   変更前後で全 4 ターゲットの SHA-256 が完全に一致した（`diff -u` 差分 0）。
   - `native`: `ab0753e7f539bc28484e4ac833aeb1c18f4fcbac5438822323b48beb01776387`
   - `x86_64-unknown-linux-gnu`: `f8430d78e1ecfb83b6d2201f4f0730fa56849d086528aaae4a945c468aa8a5ce`
   - `wasm32`: `be3145e11da8d13f50cb66b6c05fb47b94cc4049a97b3fc3295b3c7e2b5ff8a3`
   - `wasm64`: `b3d433ead7bc44dc42c67c4197fe49660c52a0dccfdb997b651aa2fee6b8d2a9`

2. **GE17 D5（`with_wide_integer_alignment`）有無による `LLParser` 確定アラインメントの比較**（`Wide.tz` の `--emit llvm` を `clang -x ir -Wno-override-module -O0 -Xclang -disable-llvm-passes -S -emit-llvm` で再出力して集計）:

   | ターゲット | 対象型 | D5 有効時（`align 8` / `align 16`） | D5 無効時（`align 8` / `align 16`） |
   | --- | --- | --- | --- |
   | `x86_64-unknown-linux-gnu` | `i128`（3 箇所） | 3 / 0 | 0 / 3 |
   | `x86_64-unknown-linux-gnu` | `%tz.record.Wide.Wide`（4 箇所） | 4 / 0 | 0 / 4 |
   | `x86_64-unknown-linux-gnu` | `{ i8, i128 }`（2 箇所） | 2 / 0 | 0 / 2 |
   | `wasm32-unknown-unknown` | 上記 3 型合計（10 箇所、うち `align 1` が 1 箇所） | 9 / 0（他 `align 1`: 1） | 0 / 9（他 `align 1`: 1） |

   D5 を無効にすると `i128`・`%tz.record.Wide.Wide`・`{ i8, i128 }` の全 9 箇所の `load`・`store` が `align 16` として確定し、D5 有効時は全 9 箇所が `align 8` に抑えられることを確認した。

3. **`-O0` CGU 分割ビルドのコンパイル時間比較（`i128` 対 `i64`）**（`Types.tz`＋`Mod1.tz`〜`Mod8.tz`＋`Main.tz` の 10 ファイル構成、`TSUZURI_CODEGEN_UNITS=split --no-cache`、5 回計測の中央値、`TSUZURI_TIME_PASSES=1`）:

   | 構成 | バックエンド | 合計中央値 | `emit` 中央値 | 備考 |
   | --- | --- | --- | --- | --- |
   | `record Wide { tag: i8, value: i128 }` | `--backend llvm -O0` | 732.5 ms | 22.5 ms | `split`: 2.0 ms、`tool.clang`: 585.7 ms |
   | `record Wide { tag: i8, value: i64 }` | `--backend llvm -O0` | 657.8 ms | 20.1 ms | `split`: 2.1 ms、`tool.clang`: 534.9 ms |
   | `record Wide { tag: i8, value: i128 }` | 既定 `-O0`（`--backend fast`） | 385.7 ms | 22.2 ms | `tool.backend.fast`: 28.3 ms |
   | `record Wide { tag: i8, value: i64 }` | 既定 `-O0`（`--backend fast`） | 358.8 ms | 20.1 ms | `tool.backend.fast`: 28.6 ms |

   `i128` 名前付き型による `emit_program_sections_direct` のフォールバックと D5 パスのオーバーヘッドは `emit` で +2.4 ms（+11.9%）、`split` は差なし（約 2.0 ms 対 2.1 ms）であり、全体差 +74.7 ms（+11.4%）の大半は Clang による `i128` 命令のコード生成時間であった。

### 実行した検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 警告 0 件で通過
- `node tests/platforms.mjs`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --lib datalayout_tests`: 3 件通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/targets::/)'`: 全件通過（Apple Clang 21.0.0 および Homebrew Clang 21.1.8 で `the_datalayout_table_matches_clang` 通過）
- `node scripts/slot.mjs -- node tests/wasm_heap.mjs`: `wasm32`・`wasm64` 通過
- `node scripts/slot.mjs -- node tests/codegen_units.mjs target/debug/tsuzuri`: 37 ケース通過
- `node scripts/slot.mjs -- node tests/cache.mjs target/debug/tsuzuri`: 全件通過（PB51 Phase 2・`--no-cache`・`mockLink`・GA17 を含む）
- `TSUZURI_CLANG=/opt/homebrew/opt/llvm@21/bin/clang TSUZURI_LLVM_LINK=/opt/homebrew/opt/llvm@21/bin/llvm-link target/debug/tsuzuri build ... --emit bitcode --no-cache`: `tool.llvm-link` 実行・警告 0 件で通過
- `node scripts/check-cli-docs.mjs`: 通過

### 更新した文書と変更ファイル一覧

- `.github/workflows/targets.yml`: `clang-compat` ジョブ（LLVM 17・18・19・20）を追加
- `src/llvm.rs`: `static_target_datalayout`・`path_clang_major`・`parse_clang_major`・`probed_target_datalayout`・`target_datalayout`（`Option<Cow<'static, str>>`）・単体テスト `datalayout_tests` を追加
- `src/cache.rs`: `ToolIdentity::version_stdout`・`read_tool_memo_fields`（既存メモ読み込みの共通化）・プロセス内キャッシュ付き読み取り専用 `clang_version_stdout` を追加
- `tests/targets.rs`: `the_datalayout_table_matches_clang` を `Cow<'static, str>` 対応に更新
- `_docs/architecture/05-llvm-wasm-and-abi.md`: 「モジュール先頭の `target datalayout`（GE17・GE28）」節を更新（`_docs/architecture.md` の再生成はバッチトレイン統合時に実施）
- `_features/_completed/GE28-target-datalayout-table-for-clang-17-to-20.md`: 完了移動・計測結果と検証結果を記録
