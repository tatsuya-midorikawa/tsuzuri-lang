# PS32: `std/PriorityQueue.tz` のループ内境界検査消去と小サイズ平坦 `Copy` 要素向け単一パス 4 分ヒープシフト

| 項目 | 内容 |
| --- | --- |
| ID | PS32 |
| 分類 | 実行速度（標準ライブラリ `std/PriorityQueue.tz` の境界証明・ホットループ最適化） |
| 優先度 | P1（`dijkstra/bidir` FP 版の CPU 時間 36.4% を占める `PriorityQueue` 操作と、`dijkstra/sssp` の `+11.7 M` 命令差の主因を解消する） |
| 規模 | M |
| 依存 | [PS18](_completed/PS18-priority-queue-four-ary-replace-sift-smallvec-blit-and-name-hook-cleanup.md), [PR98](_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR58](_completed/PR58-priority-queue-owned-pop-hole-sift-and-tournament.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` の `Tsuzuri (FP)` 対 `Tsuzuri` 差分プロファイル・逆アセンブリ分析から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | 不要（公開シグネチャ・`NaN` 優先度順序・非 `Copy`／参照要素の所有権安全性を一切変更しない標準ライブラリ内部最適化） |
| 主な影響ファイル | `std/PriorityQueue.tz`, `tests/priority_queue.rs` |

## 実装者向け早見

- `PS18` で 4 分ヒープの `Array.replace_in` 2 段階シフト（Floyd ボトムアップ探索 `find_target`＋経路回転）へ移行した `std/PriorityQueue.tz` には、小サイズ整数ペア等を大量に出し入れするグラフ探索ワークロードで次の 2 つのボトルネックが残っています。本チケットは公開 API を一切変えず、所有版（`push`・`pop`・`pop_push`・`push_pop`）と可変参照版（`push_mut`・`pop_mut`・`pop_push_mut`・`push_pop_mut`）の双方を高速化します。
  1. **シフト回転ループ内のスライス再取得と境界検査の消去**:
     - `sift_up_insert`（`std/PriorityQueue.tz:41-46`）および `sift_down_replace`（`std/PriorityQueue.tz:95-100`）は `while` ループの各段で毎回 `Vec.as_mut_slice` を呼び出し、かつ `cursor` とスライス長の範囲関係が証明されていないため各段の `Array.replace_in` に境界検査分岐（ARM64 の `cmp` + `b.hs -> brk #1`）が残っている。
     - ループ手前で `let view = Vec.as_mut_slice ...` を 1 回だけ束縛し、`target < view.length`（および `sift_up` の経路オフセット境界）の事前証明を置くことでループ内の境界検査を消去する。
  2. **平坦・反射的要素における 2 パス往復と経路ビットパックの削減**:
     - 非 `Copy` や大サイズ要素（`String` 等）では比較回数を減らす 2 パス Floyd 法（無条件に葉まで降りてから親へ戻り、再度ルート側へ `Array.replace_in` で回転する）が有利だが、`(i32, i32)`（8 B）や `(i64, i64)`（16 B）のような 1〜2 レジスタ幅の要素では「葉までの無条件降下＋逆走＋2 パス目の再走査」と `sift_up_insert` の「2 ビット経路パック＋上から下への回転」が手書きの単一パス 4 分ヒープより多くの命令とメモリアクセスを実行する。
     - `sift_up_insert` は親から下へ回転する代わりに、下から上へ親要素を下ろすか、または `Copy` 経路（`pop_mut` / `pop_push_mut` 等）および反射的 `Ord` 経路での単一パス早期終了（`precedes moved best` が偽になった段で即停止）を実測比較し、`i32`/`i64` と `String` の両方で遅くならない最速構成を採用する。

## 目的

1. `std/PriorityQueue.tz` の `sift_up` / `sift_down` ホットループから段ごとの境界検査と冗長なスライス構築を除去する。
2. `dijkstra` 等のグラフ探索（整数頂点・整数距離ペア）で、標準 `PriorityQueue`（所有版・`*_mut` 版の双方）と手書き配列ヒープの命令数差を縮める。

## 着手条件と停止条件

- **着手条件**: 先行チケットの完了を待たずに独立着手できる。
- **停止条件**: 非 `Copy` 要素（独自デストラクタ・`String`）・参照要素（`[ref T]`、GE16・GB52）・`f64` の `NaN` 優先度（`NaN` を全非 `NaN` より先に出す契約）のいずれかで動作やドロップ回数が変化した場合、または `String` 要素ベンチマークで `PS18` 完了時点より有意に悪化した場合はマージしない。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`、1 MiB コーパス 1 反復あたり）：

- **`dijkstra/bidir`**:
  - 手続き型（手書き配列 4 分ヒープ）`4.343 ms`（`38.684 M` 命令）に対し、関数型（`std/PriorityQueue` 使用）`5.495 ms`（`54.665 M` 命令、`1.27×`）。
  - macOS `sample` では `PriorityQueue.sift_down_replace`（`28.2%`）・`PriorityQueue.push`（`4.9%`）・`PriorityQueue.pop`（`3.3%`）の計 **36.4%** を `PriorityQueue` が占めている。
- **`dijkstra/sssp`**:
  - 手続き型 `3.687 ms`（`28.069 M` 命令）に対し、関数型 `4.820 ms`（`39.744 M` 命令、`+11.675 M` 命令）。
- **`PriorityQueue` 内部コード（`std/PriorityQueue.tz:27-105, 307-388`）**:
  - `push` / `push_mut` で毎回 `Eq.eq priority priority` と `Eq.eq root_p root_p` を評価しており、整数優先度では定数畳み込みされる一方、`pop` では `if Vec.len items > count then Vec.truncate_mut count items` → `Vec.pop_mut items` → `sift_down_replace` の多段分岐を通っている。

## 変えてはいけない意味

1. **任意の非 `Copy` / `Drop` / 参照・関数要素への対応**: 所有版 `push`・`pop`・`pop_push`・`push_pop`・`of_array`・`of_seq` は `Copy` 制約を持たない公開シグネチャを維持し、要素の複製や二重解放を一切起こさない。
2. **`NaN` 優先度の全順序契約**: `f16` / `f32` / `f64` やそれを含む複合優先度で `NaN` が混在してもヒープ不変条件が壊れず、`NaN` が最小側（先頭）に並ぶ既存仕様を維持する。
3. **容量温存再利用**: `clear`・`clear_mut`・`pop_mut`・`pop`→`push` の反復で `Vec.cap` が維持され、余分なヒープ再確保が発生しないことを保証する。

## 進め方

### Phase 1: スライス束縛のホイスト・境界証明の付与・`pop` 冒頭処理の簡素化
- `sift_up_insert`・`sift_down_replace`・`sift_down_hole` で `Vec.as_mut_slice` をループ外へ 1 回だけ束縛し、インデックス範囲の事前条件を明示して `-O3` 機械語からシフト段ごとの `BoundsCheck` 分岐を消去する。
- `pop` で `count >= 2` のときに `Vec.truncate_mut` + `Vec.pop_mut` + `sift_down_replace` が重複して行っている長さ検査と末尾取り出しを整理する。

### Phase 2: 単一パス 4 分ヒープシフトと Floyd 2 パス方式の実測比較・最適化
- `sift_down_hole`（`Copy` 制約を持つ `pop_mut`・`pop_push_mut` 用）および所有版 `sift_down_replace` / `sift_up_insert` について、小サイズ要素（`(i32, i32)`・`(i64, i64)`）と非 `Copy` 要素（`(string, i64)`）の双方で命令数と実行時間を計測し、単一パス早期終了またはボトムアップ交換の最適化を適用する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/priority_queue|std_argument_order|std_element_types/)'`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `sift_down_replace`・`sift_down_hole`・`sift_up_insert` の `-O3` 逆アセンブリ（`(i32, i32)` 具体化）で、シフト回転ループ内部の境界検査トラップ分岐が除去されている。
- [ ] `dijkstra/tsuzuri_fp` のソース無変更のまま、`dijkstra` の `sssp` および `bidir` の 1 反復あたり実行命令数と実行時間が改善し、`PriorityQueue` の `(string, i64)` 要素テストでも命令数・実行時間が悪化しない（変更前後の実測値を本チケットに記録する）。
- [ ] `PriorityQueue` の全既存テスト（`NaN` 優先度、非 `Copy` ドロップカウンタ要素、参照要素、容量温存再利用、`tests/std_argument_order.rs`）が通過する。
