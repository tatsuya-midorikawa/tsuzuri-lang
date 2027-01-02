# PS31: `@tz.bytes.repeat_copy` の非重複短一致レジスタ直接複写化と `Bytes.find`／`find_from` の短スパン SWAR 高速経路

| 項目 | 内容 |
| --- | --- |
| ID | PS31 |
| 分類 | 実行速度（バイト列反復複写・1 バイト検索組み込みの短スパン高速経路 / `src/llvm_bulk.rs`・`src/llvm_bytes_search.rs`） |
| 優先度 | P1（`deflate/inflate` FP 版の CPU 時間 30.5% を占める外部 `memcpy`／`_platform_memmove` 呼び出しと、`dijkstra/build` 等の短トークン `Bytes.find_from` におけるベクタ準備・1 バイト走査オーバーヘッドを解消する） |
| 規模 | M |
| 依存 | [D18](../_features/_completed/D18-unaligned-byte-word-load-store.md), [D24](../_features/_completed/D24-branchless-select-and-periodic-repeat-copy.md), [D25](../_features/_completed/D25-simd-byte-search-memchr-memmem.md), ([PS11](_completed/PS11-string-chars-encoding-hoist-split-fusion-simd-ranges-and-join-producers.md)) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR60](_completed/PR60-functional-bulk-bytes-and-scanner-stdlib-combinators.md)・[D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm` の `Tsuzuri (FP)` 対 `Tsuzuri` 差分プロファイルから起票。`tsuzuri 2027.1.1+stable.4`。同日、削減量の上限の計測結果を追記） |
| 承認 | 不要（公開 API・トラップ条件・自己重複周期意味論・検索結果インデックスを 1 ビットも変えない内部コード生成最適化） |
| 主な影響ファイル | `src/llvm_bulk.rs`, `src/llvm_bytes_search.rs`, `tests/bytes.rs` |

## 実装者向け早見

- `tsuzuri_fp` のソースコードを変更せず、手続き型・関数型の双方から共有される `Bytes` 組み込みのコード生成 2 箇所を改善します。
  1. **`@tz.bytes.repeat_copy`（`src/llvm_bulk.rs:67-235`）の非重複短一致（`distance >= count` かつ `count <= 16`）レジスタ複写化**:
     - `Bytes.copy_within_repeat`（`ref mut [ubyte..]`）・`Bytes.extend_repeat_within`（`ref mut Vec<ubyte>`）・`Bytes.repeat_within`（`own Vec<ubyte>`）が共有する `@tz.bytes.repeat_copy(ptr %dst, i64 %distance, i64 %count)` は現在、`distance >= count`（非重複）の分岐（`src/llvm_bulk.rs:171-193`）で `count` が動的値であるため無条件に `@llvm.memcpy.p0.p0.i64` を呼び出している。
     - LZ77 / DEFLATE / LZ4 展開で頻出する一致長は `3..=16` バイトであり、動的長さの `@llvm.memcpy` は毎回外部 `memcpy` / `_platform_memmove` 呼び出しに変換される。`count <= 16` の非重複一致を先頭・末尾オーバーラップ非整列ロード／ストア（`8..=16` B は `i64`×2、`4..=7` B は `i32`×2、`2..=3` B は `i16`＋末尾 `i8`、`1` B は `i8`）で処理し、`count >= 17` のみ `@llvm.memcpy` を呼ぶ。
  2. **`Bytes.find`・`Bytes.find_from`（`src/llvm_bytes_search.rs:143-196`）の短スパン GPR SWAR 高速経路**:
     - 1 バイト検索組み込み `Bytes.find`（`BytesFindByte`）および `Bytes.find_from`（`BytesFindByteFrom`）は現在、残りバイト数 `rem = length - start` を見る前にエントリブロックで無条件に 16 バイト SIMD ベクタの `splat` を生成し、さらに `rem < 16` の端数では 1 バイトずつのスカラループを実行している。
     - `PS11` が `String.__find_from` に導入した 8 バイト Mycroft SWAR 比較（`i64` 汎用レジスタ演算＋`@llvm.cttz.i64`）を `Bytes` の 1 バイト前方検索にも適用し、残り `<= 16` B の短スパン（および長スパンの先頭 8〜16 B 早期一致）をベクタレジスタ転送なし・関数呼び出し最小コストで解決する。

## 目的

1. `Bytes.copy_within_repeat`・`Bytes.extend_repeat_within`・`Bytes.repeat_within` の非重複短一致（`1..=16` B）から外部 `memcpy` 呼び出しを除去する。
2. CSV・TSV・HTTP ヘッダなどの短い区切りトークンに対する `Bytes.find`・`Bytes.find_from`（およびそれを内部で呼ぶ `Bytes.split_byte`・`Iter.split_byte`）の検索コストを削減する。

## 着手条件と停止条件

- **着手条件**: 先行チケットの完了を待たずに独立着手できる。
- **停止条件**: `distance < count`（自己重複周期コピー）の出力バイト列、境界外引数に対する `BoundsCheck` トラップ、または WebAssembly（`wasm32` / `wasm64`、`simd128` 有無の両方）での検索結果に 1 件でも差異が出た場合はマージしない。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`、1 MiB コーパス 1 反復あたり）：

- **`deflate/inflate`**:
  - 手続き型 `0.588 ms`（`8.882 M` 命令）に対し、関数型は `0.799 ms`（`10.481 M` 命令、`1.36×`）。
  - macOS `sample` プロファイルでは、関数型 `inflate` の CPU 時間の **30.5%** を `_platform_memmove`（`24.9%`）＋`tz.bytes.repeat_copy`（`3.6%`）＋`DYLD-STUB$$memcpy`（`2.0%`）が占めている（手続き型はスライス全体への余裕があるときに 16 B 非整列ストアで過書き複写しているため外部 `memcpy` を呼ばない）。
- **`dijkstra/build`**:
  - 手続き型 `1.202 ms`（`13.858 M` 命令）に対し、関数型は `2.307 ms`（`21.854 M` 命令、`1.92×`）。
  - `parse_csv_line`（CPU `35.3%`）が約 18〜45 B の行に対して `Bytes.find_from ','B` を 3 回呼び出しており、2 回目・3 回目の呼び出しでは残り `< 16` B のため SIMD `splat` 準備後に 1 バイトずつのループへフォールバックしている。

### 試作計測（2027-01-02）

計測条件は [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、1 反復あたりの CPU サイクル数、単位は M、5 回の中央値と［最小..最大］）。本チケットの変更そのものは試作していません。次の値は、削減できる量の上限です。

| 構成（`deflate/inflate`） | サイクル数（M） |
| --- | ---: |
| 手続き型版（一致の複写は 16 B 非整列ストアのインライン展開） | 2.766 |
| 手続き型版の一致の複写を、すべて `Bytes.copy_within_repeat`（`@tz.bytes.repeat_copy`）の呼び出しへ置き換えた版 | 3.167 ［3.165..3.172］ |
| FP 版（`Bytes.repeat_within` を一致ごとに呼び出す） | 4.038 |

- **Phase 1 の上限**: 一致ごとに `@tz.bytes.repeat_copy` を通すコストは 0.40 M サイクルです。Phase 1 で削減できるのは最大でこの 0.40 M（FP 版 `inflate` の約 10%、手続き型版との差 1.27 M の約 32%）です。
- **プロファイルの比率との関係**: 置き換えた版でも `_platform_memmove` がサンプルの 31.0%、`tz.bytes.repeat_copy` が 3.8% を占めます（FP 版は 28.0% と 3.2%）。この比率は複写そのものの時間を含むため、`_platform_memmove` の比率がそのまま削減量にはなりません。
- **Phase 2 の上限**: FP 版 `dijkstra/build` で、`Bytes.find_from` は 126 命令の独立した関数として呼び出され、サンプルの 2.1% を占めます。`dijkstra/build` に対する Phase 2 の削減量は、最大でこの 2.1% です。

## 変えてはいけない意味

1. **スライス終端を超える過書き・過読みの禁止**: `@tz.bytes.repeat_copy` の書き込み範囲は厳密に `[dst, dst + count)`、読み取り範囲は `[dst - distance, dst - distance + count)` のみとする。容量余剰が保証されない `Bytes.copy_within_repeat` でも共有されるため、`count` バイトを 1 バイトでも超える過書き・過読み（例: `count = 3` で 8 B ロード／ストアする操作）は絶対に行わない。
2. **オーバーラップ 2 ワード読み書きの順序**: `8..=16` B（`src[0..8]` と `src[count-8..count]`）および `4..=7` B（`src[0..4]` と `src[count-4..count]`）では、必ず**先頭ワードと末尾ワードの両方をレジスタへ `load` し終えてから** `dst` へ 2 回 `store` する（`distance == count` で隣接する場合でも安全であり、万一エイリアス解析が保守的でも再ロードが発生しない）。
3. **`Bytes.find_from` の負の `start` と範囲外 `start` の仕様維持**: `start < 0` は `0` として扱い、`start >= bytes.length` はトラップせず `Maybe.None` を返す既存仕様（`D25`）を維持する。
4. **エンディアン独立性**: SWAR マスクからの最初の一致バイト位置算出（リトルエンディアン前提の `@llvm.cttz.i64`）は、Tsuzuri がサポートする全ターゲット（x86-64 / ARM64 / wasm32 / wasm64、すべてリトルエンディアン）と整合することを確認する。

## 進め方

### Phase 1: `@tz.bytes.repeat_copy` の非重複 `1..=16` B レジスタ複写経路と `inlinehint` 調整
- `src/llvm_bulk.rs` の `emit_bytes_repeat_copy` 内の `non_overlap`（`distance >= count`）分岐を、`count <= 16` と `count > 16` に分ける。
- `count <= 16` 分岐では以下のサイズ別非整列（`align 1`）ロード→ストアを生成する（`count == 0` は既存の関数先頭ガードで早期 `ret void` 済み）：
  - `count >= 8`（`8..=16` B）: `src` と `src + count - 8` から `i64` を 2 個 `load align 1` し、`dst` と `dst + count - 8` へ `store align 1` する。
  - `4 <= count < 8`（`4..=7` B）: `src` と `src + count - 4` から `i32` を 2 個 `load align 1` し、`dst` と `dst + count - 4` へ `store align 1` する。
  - `2 <= count < 4`（`2..=3` B）: `src` から `i16`（`align 1`）と `src + count - 1` から `i8` を `load` し、`dst` と `dst + count - 1` へ `store` する。
  - `count == 1`: `src` から `i8` を `load` し、`dst` へ `store` する。
- `count > 16` 分岐のみ既存の `@llvm.memcpy.p0.p0.i64(ptr align 1 %dst, ptr align 1 %src, i64 %count, i1 false)` を呼び出す。

### Phase 2: `Bytes.find`・`Bytes.find_from` の短スパン 8B SWAR 高速経路
- `src/llvm_bytes_search.rs` の 1 バイト前方検索（`BytesFindByte`・`BytesFindByteFrom`）で、`start` 正規化と `start >= length` 早期終了を SIMD `splat` より前に移動し、空振り時や `rem < 16` 時の不要なベクタ命令生成をなくす。
- `rem < 16` の端数区間（または先頭 16 B プローブ）で、`8 <= rem < 16` なら先頭 `i64` と末尾オーバーラップ `i64`（または 8 B SWAR 1 回＋`4`/スカラ端数）による GPR Mycroft SWAR 判定を行い、64 B / 16 B SIMD ループは `rem >= 16` で先頭プローブ不一致のときのみ実行する構成にして A/B 命令数を比較する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/bytes/)'`
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri bytes bytes_ascii`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `@tz.bytes.repeat_copy` の非重複 `count = 1..=16`（全 16 長 × `distance = count, count + 1, 32`）および `count = 17, 31, 32, 64, 258`、さらに重複 `distance = 1..=15 < count` の境界テストが Native / `wasm32` / `wasm64` × `-O0` / `-O3` で完全一致し、バッファ末尾直後への過書きが 0 バイトであることが検証される。
- [ ] `deflate/tsuzuri_fp` のソース無変更のまま、`inflate` の 1 反復あたり実行命令数と実行時間が改善し、プロファイル上の外部 `_platform_memmove` / `memcpy` 占有率が大幅に低下する（変更前後の実測値を本チケットに記録する。削減量の上限は 1 反復あたり 0.40 M サイクル）。
- [ ] `Bytes.find`・`Bytes.find_from` の長さ `0..=80` B × 全一致位置・不一致・負の `start`・範囲外 `start` の網羅テストが Native / `wasm32`（`simd128` 有無）/ `wasm64` × `-O0` / `-O3` で通過し、短スパン（`<= 15` B）検索の実行命令数が減少する。
