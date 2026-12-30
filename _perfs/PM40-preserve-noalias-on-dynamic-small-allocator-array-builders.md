# PM40: 既定 `small` アロケータにおける動的サイズ配列ビルダの `noalias` 保証復元と SIMD ベクトル化

| 項目 | 内容 |
| --- | --- |
| ID | PM40 |
| 分類 | メモリ・アロケータ・SIMD ベクトル化（`small` アロケータのインライン展開による `noalias` 消失の解消） |
| 優先度 | P0（`build/mapi` の 8.15〜8.54 倍、`build/init` の 1.98〜2.07 倍、`fuse-build/map` の 2.13〜2.18 倍を一括解消し、配列生成・融合ビルダ全般の SIMD ベクトル化を復活させる最優先項目） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-L01）・[fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md) |
| 親 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 担当提案 ID | FP-L01 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版の逆アセンブル調査に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（新規確保バッファが既存オブジェクトと別領域であるというアロケータ本来の `noalias` 不変条件を LLVM 最適化器へ正確に伝える内部修正。`src/runtime/` を触る場合は `ci:full` 対象） |
| 主な影響ファイル | `src/llvm.rs`, `src/llvm/emitter_builtins.rs`, `src/fusion_law.rs`, `src/runtime/heap-small-native.ll`, `tests/allocator.mjs`, `tests/small_allocator.mjs` |

## 実装者向け早見

- 既定の `--allocator small` で動的サイズ `N` の配列を確保すると、`@tz.alloc.fast` がインライン展開されて小サイズ経路（TLS フリーリストからの `ptr` 読み出し）と大サイズ経路（`@tz.alloc.slow`）の `phi` 値になり、関数戻り値属性の `noalias` が消失している問題を解決します（FP-L01）。
- TLS グローバルから読み出されたポインタと入力配列ポインタの非エイリアスを LLVM が証明できないため、現在 `build/mapi`・`build/init`・`fuse-build/map` のすべてで SIMD ベクトル化が無効になりスカラループへ劣化しています（`--allocator system` に切り替えるだけで `build/mapi` は 8.15 倍 → 同等の 162 ms → 19 ms へ高速化することを実機確認済み）。

## 目的

1. 既定の `--allocator small` のままで、動的サイズ配列を確保して書き込むすべてのループ（`Array.init`・`Array.map`・`Array.mapi`・融合後のビルダループ・手続き型の `Array.make_uninit` ループ）で新規バッファの非エイリアス性を LLVM に保証し、SIMD ベクトル化を有効にする。
2. 定数小サイズ（≤ 256 B）の短命セル確保における `@tz.alloc.fast` の高速性を損なわないようにする。

## 現状と計測

- `src/runtime/heap-small-native.ll` の `@tz.alloc.fast(i64)` は `noalias ptr` を返すが、`alwaysinline`／通常インライン展開後に `%fast = load ptr, ptr %tls_slot` と `%slow = call noalias ptr @tz.alloc.slow(i64)` の `phi` になると、LLVM の `ScopedNoAliasAA`／`BasicAA` は `%fast` が任意のヒープ・入力配列を指し得ると保守判定する。
- 実測（Apple M4 Max、`-O3`）:
  - `build/mapi`: `--allocator small` で時間比 **8.15〜8.54**（命令数比 **12.50**）。逆アセンブルで手続き型 `build/imp` は `ldp q`／`stp q` にベクトル化される一方、`mapi` はスカラ命令になっている（`build/imp` 側は定数長または別経路で `noalias` が残った差による）。
  - `build/init`: 時間比 **1.98〜2.07**、`fuse-build/map`: 時間比 **2.13〜2.18**。

## 変えてはいけない意味

- 新規確保バッファへのポインタを他へ保存・共有した後の読み書きに対して、誤った `!noalias` メタデータを付与して正当なエイリアス読み出しを壊さないこと。
- `go` 併用時のスレッド移動 TLS 安全性（`heap-small-native.ll` の `noinline` 制約）を破らないこと。

## 設計

次の 2 手法を組み合わせ、単一配列生成から複数ステージ融合ビルダまで漏れなくカバーする。

1. **動的サイズ・配列バッファ確保での非インライン `noalias` エントリ使い分け**:
   - サイズ引数がコンパイル時定数かつ `<= 256` B の小セル確保のみインライン `@tz.alloc.fast`（`go` 未使用時）を使い、サイズが実行時変数または `> 256` B の配列／`Vec` バッファ確保では `noalias` 戻り値属性を持つ非インラインラッパ（例: `@tz.alloc.buf`）を呼び出して `noalias` provenance を確実に保持する（配列確保 1 回あたりの関数呼び出し 1 回は要素ループに対して無視でき、256 B 超では元々 `@tz.alloc.slow` 呼び出しになる）。
2. **インライン確保時の `llvm.experimental.noalias.scope.decl`／`!noalias` 補強（必要時）**:
   - インライン展開される小サイズ確保経路でも、`@tz.alloc.fast` の出口またはビルダループの新規バッファ書き込み／入力スライス読み出しに専用エイリアススコープを付与できるか検証し、小配列ループのベクトル化も阻害しないことを確認する。

## 進め方

### Phase 1: 動的サイズバッファ確保の `noalias` 保持実装
- `src/runtime/heap-small-native.ll` および `src/llvm.rs` の配列・`Vec` 初期バッファ確保呼び出しを調整し、動的サイズまたは 256 B 超の確保結果ポインタが LLVM 最適化パス全体を通じて `noalias` provenance を維持するようにする。
- `sh scripts/check-runtime-includes.sh` でランタイム組み込み整合性を検証する。

### Phase 2: 逆アセンブルでの SIMD ベクトル化確認とアロケータ回帰テスト
- `build/mapi`・`build/init`・`fuse-build/map` の `-O3` 出力オブジェクトを `objdump -d`／`llvm-objdump -d` で検査し、`aarch64`（NEON `ldp q`／`add.4s` 等）および `x86_64` でベクトル命令が出力されることを確認する。
- 定数小セル（二分探索木ノード・`Cons` セル）確保のベンチマーク（`tree/*`・`lists/*`）で速度低下がないことを確認する。

## テスト計画

- `sh scripts/check-runtime-includes.sh`
- `cargo nextest run --locked --test suite_codegen --test suite_stdlib`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/small_allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 既定 `--allocator small -O3` で `build/mapi`・`build/init`・`fuse-build/map` の時間比・命令数比がすべて **1.10 以下**になり、逆アセンブルで SIMD ベクトル命令が確認できる。
- [ ] `tree/*` 等の小サイズ定数セル確保ベンチマークで性能悪化がない。
- [ ] `allocator.mjs` および `small_allocator.mjs` が全件通過する。
