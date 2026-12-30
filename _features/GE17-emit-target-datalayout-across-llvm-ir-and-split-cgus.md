# GE17: 単一 LLVM IR および全分割 CGU 先頭への `target datalayout` 出力による `wasm32` ポインタ整列 UB の修正と全ターゲット整列情報の適正化

| 項目 | 内容 |
| --- | --- |
| ID | GE17 |
| 分類 | 不具合（コード生成正当性・アラインメント。32 ビットターゲットでの不正 `align 8` 付与による LLVM IR 未定義動作の解消および 64 ビット整列情報の適正化） |
| 優先度 | P0（`--target wasm32` でオフセット 4 のポインタフィールド読み書きに誤って `align 8` が焼き付けられ LLVM IR 上の未定義動作（UB）になっており、最優先で解消する必要がある） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW34](../_perfs/PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-M02）・[PB07](../_perfs/_completed/PB07-incremental-codegen.md)・[PB43](../_perfs/_completed/PB43-embedded-ir-runtime-reachability-pruning-and-auto-thinlto-release.md) |
| 親 | [PW34](../_perfs/PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-M02 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版の調査・実機 IR 検証に基づき起票。HEAD `cc81dddd` / `tsuzuri 2026.12.30+stable.1`） |
| 承認 | 不要（対象ターゲットの本来のデータレイアウトを LLVM パーサへ伝達する正当性修正であり、言語仕様・外部 ABI・診断コードを変更しない） |
| 主な影響ファイル | `src/llvm.rs`, `src/llvm_split.rs`, `src/driver.rs`, `src/driver/lto.rs`, `src/driver/units.rs`, `tests/codegen_units.mjs`, `tests/wasm_heap.mjs` |

## 実装者向け早見

- フロントエンドが出力する `.ll` および分割コード生成単位（CGU）の先頭に `target datalayout = "..."` が存在しないため、Clang の `LLParser` がパース時点でデフォルトのデータレイアウト（`p:64:64:64`・`i64:32:64`）を用いてアラインメント省略命令の整列値を確定させている問題を修正します（FP-M02）。
- `--target` オプションとの表記差で Clang が `-Woverride-module` 警告を出す `target triple` は出力せず、ターゲット別の固定表から `target datalayout` のみを単一モジュール IR と **PB07 の全分割 CGU** の先頭へ出力します。

## 目的

1. `--target wasm32` で 4 バイト境界のポインタ（例: `record Slot { tag: i32, tree: Tree }` のオフセット 4）の `load`／`store` に `align 8` が付与される LLVM IR 未定義動作（UB）を解消する。
2. 64 ビットネイティブ環境および `wasm64` でアラインメント指定を省略した `load i64`／`store i64` 等が `align 4` に低下する現象（1 プローブあたり約 267 か所）を解消し、本来の 8 バイト整列を LLVM 最適化器へ伝達する。

## 現状と計測

- `src/llvm.rs` のモジュール出力および `src/llvm_split.rs`・`src/driver/units.rs` の CGU 分割出力のいずれも、先頭に `target datalayout` 行を出力していない。
- Clang に `-x ir` でテキスト LLVM IR を渡すと、コマンドラインの `--target` より先に `LLParser` がモジュール先頭の `datalayout`（未指定時は LLVM 既定の `e-m:e-p:64:64:64-i64:32:64-...`）を参照して各 `load`・`store`・`alloca` の省略アラインメントを確定させる。後からターゲットの `datalayout` でモジュール属性が上書きされても、すでに命令へ焼き付けられた `align 4` や `align 8` は書き直されない。
- 実機確認では、`record Slot { tag: i32, tree: Tree }` を `--target wasm32` でビルドした際、オフセット 4 の `ptr` 読み出し命令に `align 8` が付与されることを確認した。また `wasm32`・ネイティブ `-O0`・自動 ThinLTO は PB07 の分割 CGU 単位で Clang を起動する（`src/driver.rs:6557`）ため、単一 `.ll` の先頭だけでなく全 CGU への付与が必須となる。

## 変えてはいけない意味

- `tsuzuri build`・`run`・`test` の全 5 ホスト＋`wasm32`・`wasm64` で `-Woverride-module` 等の新規 Clang 警告を発生させないこと（`target triple` は出力しない）。
- 生成される LLVM IR が決定的であり、同一ターゲット・同一入力に対して常に同一の `target datalayout` 文字列が出力されること。

## 設計

1. **ターゲット別 `target datalayout` 固定テーブル**:
   - サポートする全ターゲット（`aarch64-macos`、`x86_64-macos`、`aarch64-linux`、`x86_64-linux`、`aarch64-windows`、`x86_64-windows`、`wasm32`、`wasm64`）の `target datalayout` 文字列を `src/llvm.rs` の定数関数として保持する（`--emit llvm` は Clang プロセスを起動せずに完結させるため）。
2. **全出力経路（単一 IR・Bitcode・分割 CGU）への出力**:
   - `llvm::emit` の先頭ヘッダおよび PB07／自動 ThinLTO で分割される各 CGU セクションの共通ヘッダに `target datalayout = "..."` を含める。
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
- `node tests/wasm_heap.mjs target/debug/tsuzuri`
- `node tests/wasm64.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `--emit llvm`、通常ビルド、`-O0` 分割ビルド、自動 ThinLTO、`--target wasm32`、`--target wasm64` のすべての CGU 先頭に `target datalayout` が出力され、Clang の警告が発生しない。
- [ ] `--target wasm32` で `{ i32, ptr }` 構造体のオフセット 4 ポインタ読み書きに `align 8` が付与されず `align 4` になる。
- [ ] 64 ビットターゲットの最適化後 IR で省略時の `i64` ロード・ストアが `align 8` として解釈される。
- [ ] 固定テーブルと Clang の `target datalayout` 出力を照合するテストが通過する。
