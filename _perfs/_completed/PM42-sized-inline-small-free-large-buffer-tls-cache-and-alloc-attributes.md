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
| 状態 | done |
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

- [x] `sh scripts/check-runtime-includes.sh`・`allocator.mjs`・`small_allocator.mjs`・スレッド移動を伴う `tzroutine.mjs` が全件通過する。
- [x] `tree/*` および一時バッファ確保・破棄プローブで解放命令数・実行時間が減少し、ピーク RSS の変化が承認範囲内に収まる。

## 決定事項

- **PW39 D1（`go` / `tzroutine` 存在時の TLS ヘルパ `noinline` 不変条件）**: `concurrency.spawns || concurrency.tzroutine` が真のバイナリでは、`src/llvm.rs` と `llvm_preempt::thread_bound` の双方で `@tz.alloc.fast`・`@tz.free.sized`・`@tz.free.batch` に `noinline` を付与し、単一スレッド専用の中サイズキャッシュも無効化する。
- **Phase 2（FP-L04 / FP-L07 / FP-L10）の A/B 計測と採否**:
  - 計測条件: macOS arm64、`-O3 --allocator small`、A（Phase 1 のみ）と B（Phase 2: 単一スレッド限定 2 スロット中サイズキャッシュ `513 B..64 KiB`・上限 128 KiB ＋ `tsuzuri_small_free_batch` の単一ロック一括フラッシュ）を交互実行 9 往復の中央値と `/usr/bin/time -l` ピーク RSS で比較した。

| ワークロード | Phase 1 (A) | Phase 2 (B) | 実行時間差 | RSS (A) | RSS (B) | RSS 差 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `styles/tree` mode 2 (`N=150000`, 15 reps) | 161.00 ms | 160.56 ms | -0.3% | 7.47 MiB | 7.47 MiB | +0 KiB |
| `styles/tree` mode 3 (`N=150000`, 15 reps) | 166.92 ms | 164.60 ms | -1.4% | 7.47 MiB | 7.47 MiB | +0 KiB |
| `styles/arrays` mode 13 (`32 KiB`, 40000 reps) | 35.82 ms | 35.75 ms | -0.2% | 1.77 MiB | 1.75 MiB | -16 KiB |
| `styles/arrays` mode 21 (`32 KiB`, 40000 reps) | 85.38 ms | 86.55 ms | +1.4% | 1.97 MiB | 1.97 MiB | +0 KiB |
| 中サイズ混合プローブ（4/16/64 KiB `Array.init`+`map`） | 66.31 ms | 66.85 ms | +0.8% | 1.78 MiB | 1.77 MiB | -16 KiB |
| 中サイズ混合プローブ（4/16/64 KiB `Array.zero_create`） | 251.15 ms | 245.43 ms | -2.3% | 1.78 MiB | 1.78 MiB | +0 KiB |
| 同サイズ中サイズプローブ（32 KiB `Array.init`+`map`） | 81.09 ms | 75.61 ms | -6.8% | 1.72 MiB | 1.67 MiB | -48 KiB |
| 同サイズ中サイズプローブ（16 KiB `Array.zero_create`） | 355.96 ms | 346.39 ms | -2.7% | 1.70 MiB | 1.69 MiB | -16 KiB |

  - **FP-L04（採用）**: 単一スレッド実行ファイル限定の 2 スロット中サイズキャッシュ（`513 B..64 KiB`、保持上限 128 KiB、`tsuzuri_small_alloc_med` / `tsuzuri_small_free_med` / `tsuzuri_small_realloc_med`）を採用した。同サイズ中サイズ一時バッファの確保・解放が最大 -6.8% 短縮され、ピーク RSS は +0 KiB〜-48 KiB に収まった。マルチスレッドや `go` を含むバイナリでは一切有効化されないため、スレッド間解放や TLS 移動の危険がない。
  - **FP-L07（不採用）**: `slot->limit` は `2 * batch`（1 スレッドあたり約 264 KiB）が `tests/heap_small_test.c` の厳密不変条件であり、上限引き上げはスレッドごとの保持メモリ増加を招くため現行値を維持した。
  - **FP-L10（部分採用）**: `heap-small.c` は OS への `munmap` 返却を持たず、TLS から中央スタックへの返却には `2 * batch` 到達時に `1 * batch` を返すヒステリシスが既に組み込まれている。既存のヒステリシス閾値を維持したまま、`tsuzuri_small_free_batch` の超過バッチ返却を 1 回のロック取得で一括実行する改善のみ採用した（`tree` mode 3 で -1.4%、RSS 増加なし）。

## 実装と検証（2026-12-31）

- **Phase 1（FP-L09 / FP-L02 / FP-L05）**:
  - `src/driver/lto.rs` に `unify_allocator_attributes` を追加し、単一モジュール・分割 CGU・ThinLTO 全体で `@tz.alloc*`・`@tz.free*`・`@tz.realloc`・`@tsuzuri_small_alloc*`・`@tsuzuri_small_free*` の `allockind`・`allocsize`・`"alloc-family"="tz_heap"`・`noalias`・`allocptr`（OOM トラップ保持のため `willreturn` なし）を統一した。
  - `src/runtime/heap-small.c`・`src/runtime/generate_heap.py`・`src/runtime/heap-small.ll`・`src/runtime/heap-small-native.ll` に `fallback_used` フラグと `@tz.free.sized(ptr, i64 class)`・`@tz.free.batch(ptr, ptr, i64, i64)`・`tsuzuri_small_flush_sized`・`tsuzuri_small_free_batch` を追加した。
  - `src/llvm.rs` で `go` / `Parallel` 到達時の `noinline` 強制（PW39 D1）と固定サイズクロージャ環境の `@tz.free.sized` 呼び出しを配線し、`src/llvm_recursive.rs` で再帰共用体の単一セル解放へ `@tz.free.sized`、反復デストラクタへフリーリスト連結＋`@tz.free.batch` 一括返却を配線した。
- **Phase 2（FP-L04 / FP-L10）**:
  - `src/runtime/heap-small.c`・`src/runtime/generate_heap.py`・`src/runtime/heap-small.ll`・`src/llvm.rs` に単一スレッド専用 2 スロット中サイズキャッシュと単一ロック一括バッチフラッシュを実装した。
- **検証**:
  - `sh scripts/check-runtime-includes.sh`: 通過（74 files tracked）。
  - `cargo fmt --all -- --check`・`cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過。
  - `cargo test --locked --test suite_codegen lto::`: 33/33 通過（`pm42_unifies_allocator_attributes_across_split_cgus_and_thinlto` を含む）。
  - `cargo test --locked --test suite_ownership allocator::`: 17/17 通過（`pm42_sized_free_batch_drop_and_go_noinline_invariant`・`pm42_medium_buffer_cache_single_threaded_only_and_executes` を含む）。
  - `cargo test --locked --test suite_types recursive_types::pm41`: 2/2 通過。
  - `node tests/allocator.mjs target/debug/tsuzuri`: 通過。
  - `node tests/small_allocator.mjs target/debug/tsuzuri`: 全件通過（O0・O3・ASan+UBSan・TSan・threaded・nested・PM40）。
  - `node tests/tzroutine.mjs target/debug/tsuzuri`: 289/289 通過。
