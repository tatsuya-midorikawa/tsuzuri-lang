# PM45: 単一スレッド実行ファイルにおける大ブロック（`64 KiB < size <= 2 MiB`）遅延返却キャッシュの A/B 実測評価と採否判定

| 項目 | 内容 |
| --- | --- |
| ID | PM45 |
| 分類 | メモリ・ランタイムアロケータ（`src/runtime/heap-small*` における大サイズ一時バッファ再利用とピーク RSS トレードオフの検証） |
| 優先度 | P3（`deflate/inflate` 等の毎反復 1 MiB 級バッファ確保・解放に伴う OS `madvise`／ソフトページフォルト［`inflate` CPU 7.1%］に対する汎用ランタイム緩和策を計測評価し、ピーク RSS トレードオフに基づいて採否を決定する） |
| 規模 | S |
| 依存 | [PM42](_completed/PM42-sized-inline-small-free-large-buffer-tls-cache-and-alloc-attributes.md), ([PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md)) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PW39](_completed/PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md)・[PM15](_completed/PM15-default-compact-strings-and-small-allocator-on-native-exe.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/deflate` における 1 MiB 出力配列確保・解放のカーネル `madvise` プロファイルから起票。`tsuzuri 2027.1.1+stable.4`。同日、別のプロファイルの値を追記し、手続き型版の出力バッファの記述を訂正） |
| 承認 | Phase 1（試作と A/B 実測・採否記録）は不要。Phase 2（既定の保持上限を `64 KiB` 超へ拡大する切り替え）はピーク RSS を最大 +2 MiB 増加させ得るため **要承認**（`src/runtime/` を変更する場合のみ `ci:full` 対象） |
| 主な影響ファイル | `src/runtime/heap-small.c`, `src/runtime/heap-small.ll`, `src/runtime/heap-small-native.ll`, `src/runtime/generate_heap.py`, `tests/small_allocator.mjs` |

## 実装者向け早見

- 完了済みの `PM42` は、単一スレッド実行ファイル限定で `513 B..64 KiB`（合計保持上限 `128 KiB`）の 2 スロット中サイズキャッシュを導入しました。`64 KiB` を超えるブロックは現在すべて下位の `malloc` / `free` へ直行しており、macOS や Linux のシステムアロケータは 1 MiB 級の `free` ごとに `madvise(MADV_FREE / MADV_DONTNEED)` を発行し、直後の再確保でソフトページフォルトとゼロクリア（`__bzero`）を発生させます。
- 一方、`1..2 MiB` の解放済みブロックをランタイム内に保持し続ける設計には明確なトレードオフがあります。
  - **利点**: 関数が毎回 1 MiB 級の新しい配列や `Vec` を返して呼び出し側が消費後に破棄する反復処理（ファイル変換ループ、リクエスト処理ループ、`deflate` 単発関数の反復呼び出しなど、手続き型・関数型を問わない）で OS 往復が消える。
  - **欠点**: 起動直後に 1 回だけ 2 MiB の一時バッファを使った後、小メモリで長時間動作する一般のプログラムで、使われない最大 2 MiB がプロセス終了まで常駐しピーク／常駐 RSS を押し上げる。また、同じ 1 MiB 入力を数十回連続反復するベンチマークハーネス特有の反復構造で実際以上に有利に見えやすい。
- そのため、本チケットは **無条件の既定化を行わず**、Phase 1 で (a) `tsuzuri_fp` 無変更時、(b) `PS34`（線形 `Scratch` による出力 `Vec` 再利用）適用後、(c) 一般アプリ・スタイルベンチマークの 3 条件で実行時間と RSS を実測し、本当にランタイム既定キャッシュが必要かを判定します。

## 目的

1. 単一スレッド実行ファイルにおける `64 KiB < size <= 2 MiB` 1 スロット遅延返却キャッシュの効果と常駐 RSS 増加量を定量化する。
2. `PS34` の線形バッファ再利用だけで十分か、ランタイム側の保持キャッシュを併用すべきかを実測データで確定させる。

## 着手条件と停止条件

- **着手条件**: Phase 1 の計測は単独でも実施でき、`PS34` 完了後の残差とも比較する。Phase 2（既定有効化）は Phase 1 の実測提示と利用者の承認があるまで着手しない。
- **停止条件**:
  - **S1**: `go`（`tzroutine`）または `Parallel`・複数スレッドを含むバイナリでこのキャッシュが有効化される設計は禁止する（`PW39` D1 のスレッド移動安全性とクロススレッド解放安全性を厳守する）。
  - **S2**: `PS34` 適用後に一般ワークロード（`benchmarks/apps`・`benchmarks/styles`）で有意な速度改善が確認できない場合、または RSS 増加が許容されない場合は、Phase 2 を不採用（既定上限 `64 KiB` 維持）として実測表を記録し本チケットを完了とする。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`、macOS arm64、1 MiB コーパス 1 反復あたり）：

- `deflate/tsuzuri_fp` の OS アロケータ呼び出し：
  - `fast`: `65` 回（`1,284,800 B`）、CPU のうち `madvise` `1.6%`。
  - `default`: `65` 回（`1,284,688 B`）。
  - `inflate`: `47` 回（`2,192,384 B`）、CPU のうち `madvise` `6.1%`＋`__bzero` `1.0%`＝**`7.1%`**。
- 手続き型 `deflate` は、圧縮と展開のどちらも、呼び出し側が計測の前に 1 回だけ確保した出力スライス（`ref mut [ubyte..]`）へ書き込む（`benchmarks/algorithm/deflate/tsuzuri/Main.tz` の `Array.zero_create`）。作業領域は `Scratch` に保持するため、計測反復中の OS アロケータ呼び出しは `0` 回である。
- 別の計測（Apple M1 Max、[PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節の条件）では、FP 版 `inflate` のサンプルのうち `madvise` が 3.8%、`__bzero` が 1.2%（合計 5.0%）で、手続き型版のプロファイルにはどちらも現れない。このキャッシュで `inflate` から削減できる量は、この 5.0%（1 反復あたり約 `0.2 M` サイクル）が目安になる。`PS34` の A.3（`InflateScratch` による出力バッファの再利用）は、ランタイムを変更せずに同じコストを取り除く。

## 変えてはいけない意味

1. **`PW39` D1（`go` / マルチスレッド時の TLS 非インライン・単一スレッドキャッシュ無効化）の厳守**: 並行プリミティブ到達バイナリでは一切有効化しない。
2. **アロケータ統計・サニタイザ・`--allocator system` / `counting` 契約の維持**: ASan / UBSan / TSan・`--allocator counting`（終了時 `live == 0`）・`--trap-mode return` の動作を変えない。

## 進め方

### Phase 1: 単一スレッド限定 1 スロット大ブロックキャッシュの試作と A/B 計測（承認不要・既定変更なし）
- `target/scratch/pm45-ab/` 上の試作（または環境変数／非既定ビルド比較）で、単一スレッド限定 `64 KiB < size <= 2 MiB` 1 スロット保持（より大きい要求が来た場合は旧スロットを即 `free` して差し替え、合計保持上限 2 MiB）を計測する。
- `deflate`（`PS34` 適用前／適用後）、`benchmarks/apps`（`tokenize`・`csv_aggregate`・`tree_transform` 等）、および一過性 2 MiB 確保後に小確保のみを行うプローブで、実行時間とピーク／終了直前 RSS を比較記録する。

### Phase 2: 採否決定と既定化（要承認）
- Phase 1 の結果を提示し、承認された場合のみ `src/runtime/heap-small.c` と事前生成 `.ll`（`generate_heap.py`）へ反映して `sh scripts/check-runtime-includes.sh` と全アロケータスイートを通す。不採用と判定された場合はランタイムを無変更のまま決定事項に記録して閉じる。

## 決定事項

- **D1（Phase 2 の承認ゲート）**: 既定の保持サイズ上限（現行 `PM42` の `64 KiB` / 合計 `128 KiB`）を引き上げる変更は、一過性大配列を使った単一スレッドプログラムの常駐 RSS を増やすため `要承認` とする。Phase 1 の計測のみでは製品コードの既定値を変更しない。

## テスト計画

- Phase 1 のみで不採用終了する場合: コード変更なし（計測記録のみ）。
- Phase 2 を実装する場合:
  - `sh scripts/check-runtime-includes.sh`
  - `cargo fmt --all -- --check`
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --all-targets -- -D warnings`
  - `node scripts/slot.mjs -- node tests/allocator.mjs target/debug/tsuzuri`
  - `node scripts/slot.mjs -- node tests/small_allocator.mjs target/debug/tsuzuri`
  - `node scripts/slot.mjs -- node tests/tzroutine.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 単一スレッド 1 スロット大ブロックキャッシュ（上限 2 MiB）の A/B 実測表（`PS34` 適用前・`PS34` 適用後・`benchmarks/apps`・一過性確保 RSS プローブ）が本チケットに記録されている。
- [ ] Phase 2 を採用する場合は利用者の承認を得たうえで `check-runtime-includes.sh`・`allocator.mjs`・`small_allocator.mjs`・`tzroutine.mjs` が全件通過し、不採用とする場合は既定ランタイム無変更のまま根拠が「決定事項」に明記されている。
