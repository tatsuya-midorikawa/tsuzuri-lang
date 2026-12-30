# PM42: `small` アロケータのサイズ指定インライン解放、バッチ解放、大バッファ TLS キャッシュ、および ThinLTO アロケータ属性統一

| 項目 | 内容 |
| --- | --- |
| ID | PM42 |
| 分類 | メモリ・ランタイムアロケータ（`src/runtime/heap-small*` の解放パス高速化・一時大バッファ再利用・LLVM アロケータ認識属性の統一） |
| 優先度 | P1（静的にサイズクラスが確定するセル解放の呼び出しコスト、大規模木の一括破棄コスト、および 256 B 超一時バッファの OS `mmap`/`munmap` 往復を削減する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-L02、FP-L04、FP-L05、FP-L07、FP-L09、FP-L10）・[PM40](PM40-preserve-noalias-on-dynamic-small-allocator-array-builders.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-L02, FP-L04, FP-L05, FP-L07, FP-L09, FP-L10 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（FP-L04・FP-L07・FP-L10 の TLS キャッシュ上限変更はピーク RSS への影響を伴うため、D-75 に従い実測比較を提示した上で承認を得る。`src/runtime/` 変更を含むため `ci:full` 対象） |
| 主な影響ファイル | `src/runtime/heap-small-native.ll`, `src/runtime/heap-small.c`, `src/llvm.rs`, `src/llvm_recursive.rs`, `src/driver/lto.rs`, `tests/allocator.mjs`, `tests/small_allocator.mjs` |

## 実装者向け早見

- 取り下げとなった FP-L03（`go` 使用時の `@tz.alloc.fast` インライン展開による TLS アドレス移動 UB）を除き、`small` アロケータと LLVM アロケータ属性に関する 6 項目を安全に実装・検証します。
  1. **FP-L09**: 単一モジュール・分割 CGU・自動 ThinLTO の全 `@tz.alloc*`／`@tz.realloc`／`@tz.free*` 宣言で、`allockind`・`allocsize`・`"alloc-family"="tz_heap"`・`noalias` 属性を統一する（未使用確保・解放ペア除去は単体効果を検証した上で有効化可否を判断し、まずは宣言属性の完全統一を行う）。
  2. **FP-L02 / FP-L05**: コンパイル時にセルサイズ（≤ 256 B）が確定している解放箇所（共用体ノード・固定クロージャ環境・小配列）向けサイズクラス指定解放エントリ `@tz.free.sized(ptr, i64 class)`（`go` 未使用バイナリでのみインライン展開、`go` 使用時は `noinline` を厳守）と、再帰データ構造デストラクタ向けのフリーリスト連結バッチ返却を導入する。
  3. **FP-L04 / FP-L07 / FP-L10（要承認・計測駆動）**: 257 B〜64 KiB の中サイズ一時バッファの TLS 1〜2 スロットキャッシュ（FP-L04）、ページキャッシュ上限の再調整（FP-L07）、およびスラブページ返却ヒステリシス（FP-L10）について、それぞれピーク RSS 増加量と実行時間短縮量を実測して採否を判定する。

## 目的

1. 全 CGU・ThinLTO 境界でアロケータ関数の意味属性を統一し、サイズ確定セル解放のヘッダ逆引き・分岐コストを削減する。
2. 大規模な二分探索木やリストの破棄コスト、および中サイズ一時配列を繰り返し確保・解放するワークロードのシステムコール往復を削減する。

## 現状と計測

- 現行の `@tz.free(ptr)` は解放のたびにポインタからスラブヘッダ／サイズクラスを逆引きしており、型からサイズが静的に既知である共用体セル解放でも同じ汎用経路を通っている。
- また 256 B を超える一時配列（例: 数千要素の中間バッファ）が確保・解放を繰り返すと `small` のスラブ対象外となり下位アロケータ／OS への往復が発生する。

## 変えてはいけない意味

- **`go`（`tzroutine`）を使用するバイナリでは、TLS スロットを読むいかなる確保・解放関数もインライン展開しないこと**（非同期プリエンプションでコルーチンが別 OS スレッドへ移動した際、共通部分式除去でキャッシュされた旧スレッドの TLS アドレスへ書き込むとメモリ破壊が起きるため）。
- 再利用セル（FP-E03 でサイズが変わらない範囲を含む）と `@tz.free.sized` に渡すサイズクラスが常に実際の確保クラスと一致すること（異クラスの可能性が少しでもある経路では従来の `@tz.free` を使う）。

## 進め方

### Phase 1: アロケータ宣言属性の統一と `@tz.free.sized`・バッチ解放の実装（FP-L09、FP-L02、FP-L05）
- `src/llvm.rs` と分割 CGU ヘッダのアロケータ宣言属性を統一する。
- `heap-small-native.ll`／`heap-small.c` に `@tz.free.sized`（`go` 有無で `alwaysinline`／`noinline` を切り替え）および同クラス連結リストの一括返却ヘルパを追加し、静的にサイズクラスが一意確定する型のみのデストラクタから呼び出す。

### Phase 2: 中サイズ TLS キャッシュとページ返却ヒステリシスの実測評価（FP-L04、FP-L07、FP-L10、要承認）
- 257 B〜64 KiB の小容量 TLS キャッシュとスラブ返却ヒステリシスを試作し、`benchmarks/styles`・`benchmarks/algorithm` の実行時間と `max_rss` を計測して D-75 に基づき採否を決定する。

## テスト計画

- `sh scripts/check-runtime-includes.sh`
- `cargo nextest run --locked --test suite_codegen`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/small_allocator.mjs target/debug/tsuzuri`
- `node tests/tzroutine.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `sh scripts/check-runtime-includes.sh`・`allocator.mjs`・`small_allocator.mjs`・スレッド移動を伴う `tzroutine.mjs` が全件通過する。
- [ ] `tree/*` および一時バッファ確保・破棄プローブで解放命令数・実行時間が減少し、ピーク RSS の変化が承認範囲内に収まる。
