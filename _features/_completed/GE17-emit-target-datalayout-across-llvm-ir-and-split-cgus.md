# GE17: 単一 LLVM IR および全分割 CGU 先頭への `target datalayout` 出力による `wasm32` ポインタ整列 UB の修正と全ターゲット整列情報の適正化

| 項目 | 内容 |
| --- | --- |
| ID | GE17 |
| 分類 | 不具合（コード生成正当性・アラインメント。32 ビットターゲットでの不正 `align 8` 付与による LLVM IR 未定義動作の解消および 64 ビット整列情報の適正化） |
| 優先度 | P0（`--target wasm32` でオフセット 4 のポインタフィールド読み書きに誤って `align 8` が焼き付けられ LLVM IR 上の未定義動作（UB）になっており、最優先で解消する必要がある） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW34](../../_perfs/_completed/PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-M02）・[PB07](../../_perfs/_completed/PB07-incremental-codegen.md)・[PB43](../../_perfs/_completed/PB43-embedded-ir-runtime-reachability-pruning-and-auto-thinlto-release.md) |
| 親 | [PW34](../../_perfs/_completed/PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-M02 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版の調査・実機 IR 検証に基づき起票。HEAD `cc81dddd` / `tsuzuri 2026.12.30+stable.1`） |
| 承認 | 不要（対象ターゲットの本来のデータレイアウトを LLVM パーサへ伝達する正当性修正であり、言語仕様・外部 ABI・診断コードを変更しない） |
| 主な影響ファイル | `src/llvm.rs`, `src/llvm_simd.rs`, `tests/targets.rs`, `tests/codegen_units.mjs`, `tests/wasm_heap.mjs`, `docs/architecture/05-llvm-wasm-and-abi.md`, `docs/language/01-overview-and-declarations.md`（`src/llvm_split.rs`・`src/driver.rs`・`src/driver/lto.rs`・`src/driver/units.rs` は変更不要。「決定事項」D2 を参照） |

## 実装者向け早見

- フロントエンドが出力する `.ll` および分割コード生成単位（CGU）の先頭に `target datalayout = "..."` が存在しないため、Clang の `LLParser` がパース時点でデフォルトのデータレイアウト（`p:64:64:64`・`i64:32:64`）を用いてアラインメント省略命令の整列値を確定させている問題を修正します（FP-M02）。
- `--target` オプションとの表記差で Clang が `-Woverride-module` 警告を出す `target triple` は出力せず、ターゲット別の固定表から `target datalayout` のみを単一モジュール IR と **PB07 の全分割 CGU** の先頭へ出力します。

## 目的

1. `--target wasm32` で 4 バイト境界のポインタ（例: `record Slot { tag: i32, tree: Tree }` のオフセット 4）の `load`／`store` に `align 8` が付与される LLVM IR 未定義動作（UB）を解消する。
2. 64 ビットネイティブ環境および `wasm64` でアラインメント指定を省略した `load i64`／`store i64` 等が `align 4` に低下する現象（1 プローブあたり約 267 か所）を解消し、本来の 8 バイト整列を LLVM 最適化器へ伝達する。

## 現状と計測

- `src/llvm.rs` のモジュール出力は、先頭に `target datalayout` 行を出力していない。`src/llvm_split.rs` はヘッダの `source_filename` と `target` で始まる行を全 CGU へ複写する（`parsed.header`）ため、分割出力にも行がない。
- Clang に `-x ir` でテキスト LLVM IR を渡すと、コマンドラインの `--target` より先に `LLParser` がモジュール先頭の `datalayout`（未指定時は LLVM 既定の `e-m:e-p:64:64:64-i64:32:64-...`）を参照して各 `load`・`store`・`alloca` の省略アラインメントを確定させる。後からターゲットの `datalayout` でモジュール属性が上書きされても、すでに命令へ焼き付けられた `align 4` や `align 8` は書き直されない。
- 実機確認では、`record Slot { tag: i32, tree: Tree }` を `--target wasm32` でビルドした際、オフセット 4 の `ptr` 読み出し命令に `align 8` が付与されることを確認した。また `wasm32`・ネイティブ `-O0`・自動 ThinLTO は PB07 の分割 CGU 単位で Clang を起動する（`src/driver.rs:6557`）ため、単一 `.ll` の先頭だけでなく全 CGU への付与が必須となる。

## 変えてはいけない意味

- `tsuzuri build`・`run`・`test` の全 5 ホスト＋`wasm32`・`wasm64` で `-Woverride-module` 等の新規 Clang 警告を発生させないこと（`target triple` は出力しない）。
- 生成される LLVM IR が決定的であり、同一ターゲット・同一入力に対して常に同一の `target datalayout` 文字列が出力されること。

## 設計

1. **ターゲット別 `target datalayout` 固定テーブル**:
   - サポートする全ターゲット（`aarch64-macos`、`x86_64-macos`、`aarch64-linux`、`x86_64-linux`、`aarch64-windows`、`x86_64-windows`、`wasm32`、`wasm64`）の `target datalayout` 文字列を `src/llvm.rs` の関数 `target_datalayout` が返す（`--emit llvm` は Clang プロセスを起動せずに完結させるため）。Linux の glibc と musl、Windows の MSVC と MinGW は同じ文字列を使う。
2. **全出力経路（単一 IR・Bitcode・分割 CGU）への出力**:
   - `emit_program` が `source_filename` の次の行に `target datalayout = "..."` を出力する。`llvm_split.rs` は既存の処理でヘッダの `target` 行を PB07／自動 ThinLTO の全 CGU へ複写する。
3. **同梱・ホスト Clang との一致検証テスト**:
   - `src/driver/lto.rs` の `probe_target_attributes` と同様に `clang -S -emit-llvm` で空 C 関数から取得した `target datalayout` と、コンパイラ内蔵の固定テーブルが一致することをテストで自動検証する。

## 進め方

### Phase 1: `target datalayout` テーブルの定義と単一 IR・全 CGU への出力
- Clang（Apple Clang および同梱 LLVM／Clang）の各ターゲットフラグに対する `target datalayout` を採取し、`src/llvm.rs` にターゲット別関数を実装する。
- 単一モジュール出力（`--emit llvm` を含む）および `src/llvm_split.rs`／`src/driver/units.rs` の全分割 CGU の先頭へ `target datalayout` を出力する。

### Phase 2: `wasm32` 整列検証テストと Clang 一致テストの追加
- `record Slot { tag: i32, tree: Tree }` 等のオフセット 4 ポインタを含むプログラムを `--target wasm32`（単一 IR および CGU 分割ビルド）でコンパイルし、`load ptr`／`store ptr` に `align 4` が付き `align 8` が 0 件であることを検査する。
- 利用可能な Clang に対して固定テーブルの `target datalayout` が一致する統合テストを追加する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen`
- `node tests/codegen_units.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs`（ヒープランタイム単体の検査で、コンパイラのパスを引数に取らない）
- `node tests/wasm64.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `--emit llvm`、通常ビルド、`-O0` 分割ビルド、自動 ThinLTO、`--target wasm32`、`--target wasm64` のすべての CGU 先頭に `target datalayout` が出力され、Clang の警告が発生しない。
- [x] `--target wasm32` で `{ i32, ptr }` 構造体のオフセット 4 ポインタ読み書きに `align 8` が付与されず `align 4` になる。
- [x] 64 ビットターゲットの最適化後 IR で省略時の `i64` ロード・ストアが `align 8` として解釈される。
- [x] 固定テーブルと Clang の `target datalayout` 出力を照合するテストが通過する。
- [x] `i128` を持つ型の `load`・`store` が、全ターゲットで 8 以下のアラインメントを明示する（D5）。

## 決定事項

- **D1（表は LLVM 21〜23 と Apple Clang 21 の文字列）**: 固定表は、Homebrew の Clang 21.1.8（CI と同梱ツールチェーンの版）・22.1.8・23.1.7 と Apple Clang 21.0.0 が全 12 ターゲット（9 個の `--target` 名、`x86_64-apple-macosx`、`wasm32`、`wasm64`）に出力した文字列で、4 つの Clang の出力は全ターゲットで一致した。これより古い Clang（README が下限とする 17 を含む）の文字列は未確認である。表と異なる文字列を使う Clang では、照合テスト（`the_datalayout_table_matches_clang`）が失敗し、`llvm-link` を使う経路（`--emit bitcode`、ランタイム IR の統合）は、レイアウトの異なるモジュールの連結を警告する。Clang はコード生成の前にモジュールのレイアウトを自身のターゲットの値で置き換えるが、構文解析の時点で確定した `load`・`store` のアラインメントは書き換えない。表が古い Clang のレイアウトより大きいアラインメントを与える `i128` の読み書きは、D5 の規則で扱う。
- **D2（出力箇所は `emit_program` の 1 か所）**: `llvm_split.rs` はヘッダの `target` 行を全 CGU へ複写し、高速バックエンド・`driver/prune.rs`・`llvm_preempt.rs` のテキスト処理も `target` 行を読み飛ばすため、分割側とドライバ側の変更は不要だった。LLVM 17 以降のパーサは `target` 行をモジュール先頭でだけ受け付けるので、行は `source_filename` の直後に置く。
- **D3（表にないホストアーキテクチャでは出力しない）**: `--target` なしのビルドは `Platform::HOST` のアーキテクチャとオブジェクト形式で表を引く。`aarch64`・`x86_64` 以外のホストでは行を出力せず、変更前と同じ IR になる。
- **D4（ヒープランタイム単体テストにも同じ行を付ける）**: `tests/wasm_heap.mjs` は `heap-wasm.ll`・`heap-wasm64.ll` をコンパイラなしで Clang に渡す。コンパイラのビルドと同じアラインメントで検査するため、ハーネスが Clang から採取した `target datalayout` を先頭に付ける。
- **D5（`i128` を持つ型の `load`・`store` は `align 8` を明示する）**: 表は全ターゲットで `i128` を 16 バイト境界に揃える（`i128:128`）。x86-64 の `i128` は LLVM 17 まで 8 バイト境界で、WebAssembly も古い LLVM では 8 バイト境界である。そのような Clang でビルドすると、`{ i8, i128 }` の `i128` はオフセット 8 に配置されるのに、構文解析で確定した `align 16` が残り、未定義動作になる（行を出力する前は、既定レイアウトの `align 4` で安全だった）。そこで、行を出力するモジュールでは、`emit_program` の最後のパス `simd::with_wide_integer_alignment` が、`i128` 自体と、`i128` をフィールドまたは要素に持つ構造体・配列・名前付き型の `load`・`store` に `align 8` を明示する。8 は下限モデル（`layout_bound(.., true)`）の値で、8 より大きい明示は 8 に下げ、8 以下の明示は変更しない。パック構造体、ベクトル、名前に `i128` を含むだけの型、`alloca` は対象外である。方式を選んだ理由と適用範囲は次のとおりである。
  - `load`・`store` の出力箇所は約 60 ファイルの 1,700 か所に分かれ、ランタイム IR の手書きの行もあるので、出力箇所ごとにアラインメントを書く方式では漏れを検査できない。256-bit ベクトルの `align 16` を明示する既存のパス（`simd::with_vector_alignment`）と同じ探索を共有するテキストのパスにした（`with_access_alignment`）。
  - Clang のバージョンを調べて行の出力を切り替える方式は、生成 IR が Clang のバージョンに依存し、古い Clang では `wasm32` のポインタの修正も失われるので採用しなかった。規則は全ターゲット共通で、表の文字列は変更していない。
  - コード生成単位のセクションを直接組み立てる経路（`emit_program_sections_direct`）は、セクションごとにパスを適用する。型の定義と読み書きは別のセクションにあるので、`i128` を持つ名前付き型があるプログラムは、全体を 1 つのテキストにしてから分割する経路を使う（256-bit ベクトルを使うプログラムと同じ扱い）。

## 実装と検証（2026-12-31）

- **変更内容**:
  - `src/llvm.rs`: `pub fn target_datalayout(wasm, memory64, platform) -> Option<&'static str>` を追加し、`emit_program_in_sections` がヘッダへ `target datalayout` 行を出力する。
  - `tests/targets.rs`（`suite_codegen`）: `every_target_states_its_datalayout_and_no_triple`（全 9 トリプル・ホスト・`wasm32` の IR ヘッダ）と `the_datalayout_table_matches_clang`（Clang の出力との照合）を追加した。
  - `tests/codegen_units.mjs`: `GE17 target datalayout in every unit`（native `-O0` の全単位、`--lto thin` の全単位、`--emit llvm` の native・`wasm32`・`wasm64`、`wasm32` の全単位、Clang が確定したアラインメント）を追加した。
  - `tests/wasm_heap.mjs`: ヒープランタイム単体の IR に Clang の `target datalayout` を付ける。
  - `docs/architecture/05-llvm-wasm-and-abi.md`（「モジュール先頭の `target datalayout`（GE17）」）と `docs/language/01-overview-and-declarations.md`（`--emit llvm` の説明）を更新した。
- **実測（Apple M 系 macOS、Homebrew Clang 23.1.7、`record Slot { tag: i32, tree: Tree }` のプローブ、`--target wasm32 --emit llvm` を `clang -x ir -O0 -Xclang -disable-llvm-passes -S -emit-llvm` で再出力して集計）**:

  | 項目 | 変更前 | 変更後 |
  | --- | --- | --- |
  | `load`／`store ptr` の `align 8` | 73 | 0 |
  | `load`／`store ptr` の `align 4` | 0 | 73 |
  | `load`／`store i64` の `align 4` | 12 | 0 |
  | `load`／`store i64` の `align 8` | 0 | 12 |

- **Clang の警告**: native の `-O0`・`-O3`・`-O3 --lto thin`・`-O2 --emit bitcode`・`-O0 --emit object`・`-g -O0`、`wasm32` と `wasm64` の `-O0`・`-O3` のビルドで、標準エラー出力は空だった。
- **検証結果**: `cargo nextest run --locked --test suite_codegen`（370 件通過、うち `targets::` 21 件）、`node tests/codegen_units.mjs target/debug/tsuzuri`（36 ケース通過）、`node tests/wasm_heap.mjs`（`wasm32`・`wasm64` 通過）、`node tests/wasm64.mjs target/debug/tsuzuri`（通過）、`cargo fmt --all -- --check`、`node tests/features.mjs target/debug/tsuzuri`（117 スイート通過）、`cargo clippy --workspace --lib --bins -- -D warnings`。変更前のコンパイラで `GE17 target datalayout in every unit` が失敗することも確認した。
- **統合後の修正（`i128` のアラインメント）**: 統合ブランチのセルフレビューで、表の `i128:128` により、`align` のない `i128` の `load`・`store` が全ターゲットで `align 16` に確定することが指摘された。LLVM 17 の x86-64 のように `i128` を 8 バイト境界に配置する Clang でビルドすると、`{ i8, i128 }` の `i128`（オフセット 8）を `align 16` で読み書きする未定義動作になる。D5 の規則を追加し、D1 の記述を直した。
  - `src/llvm_simd.rs`: 256-bit ベクトルのパスの探索部分を `with_access_alignment` に切り出し、`with_wide_integer_alignment`・`wide_integer_types`・`holds_wide_integer` を追加した。`src/llvm.rs`: `with_layout_alignment` を、`emit_program` の最後と `emit_program_sections_direct` から呼ぶ。
  - テスト: `tests/targets.rs` に `accesses_of_an_i128_state_the_alignment_of_every_layout`（全 9 トリプルと `wasm32` の IR で、`i128`・レコード・タプル・共用体の全 `load`・`store` が 8 以下のアラインメントを明示する）と `records_tuples_and_unions_with_an_i128_keep_their_values`（native と `wasm32` の `-O0`・`-O3` の実行結果）を追加した。`tests/codegen_units.mjs` の `GE17` は、`i128` のフィールドを持つレコードをフィクスチャに加え、native と `wasm32` の全単位で、Clang が確定した `i128` とレコードのアラインメントが 8 以下であることを検査する。`src/llvm_simd.rs` の単体テスト `accesses_that_hold_an_i128_state_at_most_8` は、対象外の型（パック構造体、ベクトル、名前に `i128` を含むだけの型）の行が変わらないことを確かめる。
  - 実測（Apple M 系 macOS。`record Wide { tag: i8, value: i128 }` の配列・タプル・共用体を読み書きするプローブの `--emit llvm` を、LLVM 23.1.7 の `opt -S` で再出力して集計）: `i128` を持つ型の `load`・`store` は native で 16 か所、`wasm32` で 17 か所あり、すべて `align 8` 以下である。`align 16` の `load`・`store` は 0 か所である。
  - 検証結果（PS02 と PS05 の修正を含むツリー）: `cargo nextest run --locked --no-fail-fast --test suite_codegen --test suite_ownership --test suite_types`（1,611 件通過、1 件はスキップ指定）、`cargo nextest run --locked --lib`（上記の単体テストと `layout_bounds_cover_actual_sizes` を含む 3 件）、`node tests/codegen_units.mjs target/debug/tsuzuri`（36 ケース通過）、`node tests/wasm_heap.mjs wasm32`・`wasm64`、`node tests/wasm64.mjs target/debug/tsuzuri`、`node tests/control.mjs target/debug/tsuzuri`（755 ケース通過）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`。`node tests/primitives.mjs target/debug/tsuzuri` は `lent_capture(): 1 heap allocations` の 1 件だけが失敗し、この失敗は別の修正の対象である。
  - 残る制限: 表の文字列は LLVM 21 以降の Clang のもので、LLVM 17〜20 の Clang では、`llvm-link` を使う経路がレイアウトの不一致を警告する（D1）。LLVM 17〜20 の Clang でのビルドと実行は確認していない。
