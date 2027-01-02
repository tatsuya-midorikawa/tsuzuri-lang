# PS32: `std/PriorityQueue.tz` の子選択での優先度再読み込みの除去・ループ内境界検査消去と小サイズ平坦 `Copy` 要素向け単一パス 4 分ヒープシフト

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
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` の `Tsuzuri (FP)` 対 `Tsuzuri` 差分プロファイル・逆アセンブリ分析から起票。`tsuzuri 2027.1.1+stable.4`。同日、試作計測の結果と Phase 1・Phase 4 を追記） |
| 承認 | Phase 1〜3 は不要（公開シグネチャ・`NaN` 優先度順序・非 `Copy`／参照要素の所有権安全性を一切変更しない標準ライブラリ内部最適化）。Phase 4（所有版へ単一パスを適用する方法の選択。内部組み込み関数の追加か、コンパイル時の型判定の追加を伴う）は **要承認**（D2） |
| 主な影響ファイル | `std/PriorityQueue.tz`, `tests/priority_queue.rs` |

## 実装者向け早見

- `PS18` で 4 分ヒープの `Array.replace_in` 2 段階シフト（Floyd ボトムアップ探索 `find_target`＋経路回転）へ移行した `std/PriorityQueue.tz` には、小サイズ整数ペア等を大量に出し入れするグラフ探索ワークロードで次の 3 つのボトルネックが残っています。本チケットは公開 API を一切変えず、所有版（`push`・`pop`・`pop_push`・`push_pop`）と可変参照版（`push_mut`・`pop_mut`・`pop_push_mut`・`push_pop_mut`）の双方を高速化します。
  1. **子選択での優先度の再読み込み（Phase 1。試作で計測済み）**:
     - `find_target`（`std/PriorityQueue.tz:59-90`）は、4 個の子を 2 組に分けて比べたあと、組ごとの勝者を `view[best23].priority` と `view[best01].priority` で比べる。この比較は、選ばれた添字でスライスを読み直す。LLVM は読み込み済みの 4 個の優先度を再利用しないため、1 段あたりの優先度の読み込みは 4 回ではなく 6 回になり、追加の 2 回の読み込みアドレスは直前の比較結果に依存する。
     - 勝者の添字と同時に、優先度への参照を選ぶ形へ書き換える。`find_target` は所有版・可変参照版・`heapify` が共有するため、この 1 か所の変更で `pop` 系の全経路が速くなる。試作では `dijkstra/sssp` が 8.7%、`bidir` が 5.5%、`i64`／`i32` 優先度の単体計測が約 25% 速くなり、遅くなる型はなかった（「試作計測」の節）。
  2. **シフト回転ループ内のスライス再取得と境界検査の消去（Phase 2）**:
     - `sift_up_insert`（`std/PriorityQueue.tz:41-46`）および `sift_down_replace`（`std/PriorityQueue.tz:95-100`）は `while` ループの各段で毎回 `Vec.as_mut_slice` を呼び出し、かつ `cursor` とスライス長の範囲関係が証明されていないため各段の `Array.replace_in` に境界検査分岐（ARM64 の `cmp` + `b.hs -> brk #1`）が残っている。
     - ループ手前で `let view = Vec.as_mut_slice ...` を 1 回だけ束縛し、`target < view.length`（および `sift_up` の経路オフセット境界）の事前証明を置くことでループ内の境界検査を消去する。
  3. **平坦・反射的要素における 2 パス往復と経路ビットパックの削減（Phase 3・Phase 4）**:
     - 非 `Copy` や大サイズ要素（`String` 等）では比較回数を減らす 2 パス Floyd 法（無条件に葉まで降りてから親へ戻り、再度ルート側へ `Array.replace_in` で回転する）が有利だが、`(i32, i32)`（8 B）や `(i64, i64)`（16 B）のような 1〜2 レジスタ幅の要素では「葉までの無条件降下＋逆走＋2 パス目の再走査」と `sift_up_insert` の「2 ビット経路パック＋上から下への回転」が手書きの単一パス 4 分ヒープより多くの命令とメモリアクセスを実行する。
     - `sift_up_insert` は親から下へ回転する代わりに、下から上へ親要素を下ろすか、または `Copy` 経路（`pop_mut` / `pop_push_mut` 等）および反射的 `Ord` 経路での単一パス早期終了（`precedes moved best` が偽になった段で即停止）を実測比較し、`i32`/`i64` と `String` の両方で遅くならない最速構成を採用する。
     - 所有版の `pop` を `Copy` 要素専用の単一パスへ置き換えた試作では、Phase 1 に加えて `sssp` が 7.5%、`bidir` が 5.6% 速くなった。所有版は `Copy` 制約を持たないため（`PR58` D1）、所有版への適用には D2 の承認が必要になる。

## 目的

1. `std/PriorityQueue.tz` の `sift_up` / `sift_down` ホットループから、子選択での優先度の再読み込み、段ごとの境界検査、冗長なスライス構築を除去する。
2. `dijkstra` 等のグラフ探索（整数頂点・整数距離ペア）で、標準 `PriorityQueue`（所有版・`*_mut` 版の双方）と手書き配列ヒープの命令数差を縮める。

## 着手条件と停止条件

- **着手条件**: Phase 1〜3 は先行チケットの完了を待たずに独立着手できる。Phase 1 を最初に、単独で実施する（D1）。Phase 4 は D2 の承認後に着手する。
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

### 試作計測（2027-01-02）

計測条件は [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、`-O3 --cpu generic --no-kg`、1 反復あたりの CPU サイクル数、単位は M、5 回の中央値）。標準ライブラリのソースはコンパイラに埋め込まれているため、`std/PriorityQueue.tz` をベンチマークのプロジェクトへ別名のモジュールとして複写し、その複写を変更しました。変更なしの複写は標準ライブラリと同じ速度です（`sssp` 18.38 対 18.36、`bidir` 21.64 対 21.70）。

| 構成 | `sssp` | `bidir` |
| --- | ---: | ---: |
| 手続き型版（手書きの 4 分ヒープ） | 13.26〜13.31 | 17.62〜17.88 |
| FP 版（現状の `std/PriorityQueue`、所有版 API） | 18.36〜18.45 | 21.64〜22.01 |
| FP 版＋Phase 1 | 16.77〜16.83 | 20.40〜20.59 |
| FP 版＋Phase 1＋`Copy` 要素専用の単一パス `pop`（`@inline(never)` 付き） | 15.54 ［15.40..15.61］ | 19.36 ［19.28..19.61］ |
| 手続き型版のヒープを `std/PriorityQueue` の `*_mut` API へ置き換えた版 | 17.05〜17.07 | 22.13〜22.36 |
| 同＋Phase 1 | 15.31 ［15.30..15.33］ | 20.77 ［20.72..20.81］ |

- 手続き型版のヒープを標準の `PriorityQueue` へ置き換えると、FP 版とほぼ同じ速度まで遅くなります。`sssp` と `bidir` の差の原因は FP 形式の書き方ではなく、標準の `PriorityQueue` です。
- Phase 1 と単一パスを合わせた構成の手続き型比は、`sssp` が 1.17×、`bidir` が 1.09× です（現状は 1.39× と 1.23×）。

`PriorityQueue` 単体の計測値は次のとおりです。要素数 N のキュー 2 個のあいだで、所有版の `pop` と `push` を使って全要素を移し替える処理を繰り返し、1 回の移し替えあたりの CPU サイクル数（単位は K）を比べました。

| 優先度の型 | 要素数 | 現状 | Phase 1 | 差 |
| --- | ---: | ---: | ---: | ---: |
| `i64` | 4,096 | 543.6 | 403.3 | −25.8% |
| `i32` | 4,096 | 552.1 | 411.9 | −25.4% |
| `string` | 4,096 | 1882.5 ［1881.0..1889.0］ | 1791.2 ［1768.1..1862.4］ | −4.8% |
| `i64` | 500 | 46.6 | 35.6 | −23.6% |
| `i32` | 500 | 46.9 | 35.4 | −24.5% |
| `string` | 500 | 148.7 ［146.2..157.6］ | 140.7 ［136.5..147.7］ | −5.4%（範囲が重なる） |

そのほかの計測結果は次のとおりです。

- **`pop` のインライン展開**: 単一パスにすると `pop` が小さくなり、LLVM が探索ループへインライン展開します。インライン展開された構成では、`bidir` が 19.36 から 21.17 へ悪化しました（`sssp` は 15.54 から 15.95）。Phase 1 だけの構成で `pop` を強制的にインライン展開した場合も、`bidir` が 20.5 から 22.28 へ悪化しました。表の単一パスの行は `pop` に `@inline(never)` を付けた値です。
- **`PS18` の前後**: `PS18` より前の実装を同じ方法で複写すると、`sssp` が 17.66、`bidir` が 23.24 でした。`PS18` の 2 パス方式は `bidir` を 1.5 M サイクル速くし、`sssp` を 0.7 M サイクル遅くしています。
- **未計測の項目**: Phase 2（スライス束縛のホイストと境界証明）と、可変参照版（`sift_down_hole`）への単一パスの適用は試作していません。

## 変えてはいけない意味

1. **任意の非 `Copy` / `Drop` / 参照・関数要素への対応**: 所有版 `push`・`pop`・`pop_push`・`push_pop`・`of_array`・`of_seq` は `Copy` 制約を持たない公開シグネチャを維持し、要素の複製や二重解放を一切起こさない。
2. **`NaN` 優先度の全順序契約**: `f16` / `f32` / `f64` やそれを含む複合優先度で `NaN` が混在してもヒープ不変条件が壊れず、`NaN` が最小側（先頭）に並ぶ既存仕様を維持する。
3. **容量温存再利用**: `clear`・`clear_mut`・`pop_mut`・`pop`→`push` の反復で `Vec.cap` が維持され、余分なヒープ再確保が発生しないことを保証する。

## 進め方

### Phase 1: 子選択での優先度の再読み込みの除去

- `find_target` の 4 子の比較（`std/PriorityQueue.tz:71-79`）を次の形へ書き換える。比較回数（4 子で 3 回）、`NaN` の扱い（`precedes::<NAN>`）、公開 API は変わらない。

```text
                    let p0 = ref view[first].priority
                    let p1 = ref view[c1].priority
                    let p2 = ref view[c2].priority
                    let p3 = ref view[c3].priority
                    let lt01 = precedes::<NAN> p1 p0
                    let lt23 = precedes::<NAN> p3 p2
                    let best01 = if lt01 then c1 else first
                    let best23 = if lt23 then c3 else c2
                    let r01 = if lt01 then p1 else p0
                    let r23 = if lt23 then p3 else p2
                    best = if precedes::<NAN> r23 r01 then best23 else best01
```

- 子が 4 個そろわない末端の `for` ループは変更しない。
- `dijkstra/{sssp,bidir}` と、`i64`・`i32`・`string` 優先度の `PriorityQueue` 単体計測を変更前後で記録する。

### Phase 2: スライス束縛のホイスト・境界証明の付与・`pop` 冒頭処理の簡素化
- `sift_up_insert`・`sift_down_replace`・`sift_down_hole` で `Vec.as_mut_slice` をループ外へ 1 回だけ束縛し、インデックス範囲の事前条件を明示して `-O3` 機械語からシフト段ごとの `BoundsCheck` 分岐を消去する。
- `pop` で `count >= 2` のときに `Vec.truncate_mut` + `Vec.pop_mut` + `sift_down_replace` が重複して行っている長さ検査と末尾取り出しを整理する。

### Phase 3: 可変参照版の単一パス 4 分ヒープシフトと Floyd 2 パス方式の実測比較・最適化
- `sift_down_hole`（`Copy` 制約を持つ `pop_mut`・`pop_push_mut`・`push_pop_mut` 用）および `sift_up_insert` について、小サイズ要素（`(i32, i32)`・`(i64, i64)`）と非 `Copy` 要素（`(string, i64)`）の双方で命令数と実行時間を計測し、単一パス早期終了またはボトムアップ交換の最適化を適用する。
- 単一パスの `sift_down_hole` は、試作で使った次のコードを出発点にする。根の空きスロットを子の位置へ順に移し、移動する要素より前に来る子がなくなった段で止める。

```text
private def sift_down_top<const NAN: bool> :: (Ord<'priority>, Copy<'element>, Copy<'priority>) => ref mut [Entry<'element, 'priority>..] -> own i64 -> own i64 -> own Entry<'element, 'priority> -> unit = \view start count moved ->
    if count > 0 && count <= view.length && start >= 0 && start < count then
        let mut hole = start
        let mut going = true
        while going do
            let first = (hole <<< 2) + 1
            if first >= 0 && first < count then
                let mut best = first
                let mut promote = false
                let c3 = first + 3
                if c3 >= 3 && c3 < count then
                    let c1 = c3 - 2
                    let c2 = c3 - 1
                    let p0 = ref view[first].priority
                    let p1 = ref view[c1].priority
                    let p2 = ref view[c2].priority
                    let p3 = ref view[c3].priority
                    let lt01 = precedes::<NAN> p1 p0
                    let lt23 = precedes::<NAN> p3 p2
                    let best01 = if lt01 then c1 else first
                    let best23 = if lt23 then c3 else c2
                    let r01 = if lt01 then p1 else p0
                    let r23 = if lt23 then p3 else p2
                    let lt = precedes::<NAN> r23 r01
                    best = if lt then best23 else best01
                    let rb = if lt then r23 else r01
                    promote = precedes::<NAN> rb moved.priority
                else
                    for child in first + 1 ..< count do
                        if precedes::<NAN> view[child].priority view[best].priority then best = child
                    promote = precedes::<NAN> view[best].priority moved.priority
                if promote then
                    let promoted = view[best]
                    Array.write hole promoted view
                    hole = best
                else
                    going = false
            else
                going = false
        Array.write hole moved view
```

- 単一パスにした関数を LLVM が呼び出し元のループへインライン展開する場合は、`@inline(never)` の有無の両方を計測し、速いほうを採用する。
- `NaN` 優先度の経路（`sift_down_hole_nan`）は、現在と同じく `Eq.eq` による振り分けを残す。試作は `NaN` のない `i32` 優先度だけで計測している。

### Phase 4: 所有版（`pop`・`pop_push`・`push_pop`）への単一パスの適用（要承認: D2）
- D2 で承認された方法で、所有版の `sift_down_replace` を `Copy` 制約なしの単一パスへ置き換える。
- `(string, i64)` 要素で 2 パス方式より遅くなる場合は、所有版の非 `Copy` 要素を 2 パス方式のまま残す。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/priority_queue|std_argument_order|std_element_types/)'`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `find_target` の `-O3` 逆アセンブリ（`(i32, i32)` 具体化）で、4 子の段の優先度の読み込みが 4 回になり、`dijkstra/tsuzuri_fp` のソース無変更のまま `sssp` と `bidir` の 1 反復あたりのサイクル数が減る（Phase 1。変更前後の実測値を本チケットに記録する）。
- [ ] `sift_down_replace`・`sift_down_hole`・`sift_up_insert` の `-O3` 逆アセンブリ（`(i32, i32)` 具体化）で、シフト回転ループ内部の境界検査トラップ分岐が除去されている。
- [ ] `dijkstra/tsuzuri_fp` のソース無変更のまま、`dijkstra` の `sssp` および `bidir` の 1 反復あたり実行命令数と実行時間が改善し、`PriorityQueue` の `(string, i64)` 要素テストでも命令数・実行時間が悪化しない（変更前後の実測値を本チケットに記録する）。
- [ ] `PriorityQueue` の全既存テスト（`NaN` 優先度、非 `Copy` ドロップカウンタ要素、参照要素、容量温存再利用、`tests/std_argument_order.rs`）が通過する。

## 決定事項

- **D1（既定案。Phase 1 を最初に、単独で実施する）**: Phase 1 は `find_target` の 9 行を 11 行へ置き換える変更で、全経路への効果を試作で計測済みです。Phase 2 以降と同じ変更に含めると効果を分離できないため、Phase 1 だけを先に実装して計測値を記録します。
- **D2（要承認。所有版へ単一パスを適用する方法）**: 所有版の `pop`・`pop_push`・`push_pop` は `Copy` 制約を持ちません（`PR58` D1）。標準ライブラリには、型が `Copy` かどうかをコンパイル時に判定する手段と、所有権を保ったままスロット間で要素を移す手段がどちらもありません（スライスの要素を書き換える組み込み関数は `Array.write`・`Array.replace_in`・`Array.swap_in` だけです）。Phase 3 のコードは `view[best]` を複写するため、`Copy` 制約のない所有版には使えません。選択肢は次の 3 つです。`PR58` D1（公開 API に `Copy` 制約を増やさない）はどの案でも維持します。
  - (a) スロットの要素を別のスロットへムーブし、移動元を未初期化として扱う内部組み込み関数（標準ライブラリ専用）を追加する。非 `Copy` 要素にも同じ単一パスを使えます。誤用するとメモリ安全性を壊す関数が 1 つ増えます。
  - (b) 型が `Copy` のときだけ単一パスを選ぶ、コンパイル時の型判定を追加する。安全性は型検査で保たれますが、型クラス制約による分岐という言語機能の追加になります。
  - (c) 所有版は 2 パス方式のまま残す。コンパイラの変更は不要ですが、所有版 API を使うプログラム（FP 形式の `dijkstra` を含む）は Phase 1 の効果までに留まります。
