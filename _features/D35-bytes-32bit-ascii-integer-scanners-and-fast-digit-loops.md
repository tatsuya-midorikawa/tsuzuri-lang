# D35: `std/Bytes.tz` の 18/19 桁高速整数走査ループと 32 ビット ASCII 整数スキャナ API（`read_i32`・`read_u32`・`parse_i32`・`parse_u32`）

| 項目 | 内容 |
| --- | --- |
| ID | D35 |
| 優先度 | P2（`Bytes.read_i64`／`read_u64` の 1 桁ごとの 64-bit オーバーフロー境界比較を削減するとともに、CSV・TSV・ネットワークプロトコルで頻出する 32-bit 整数フィールドのゼロ確保・純粋関数型スキャナを標準提供する） |
| 規模 | S |
| 依存 | [D20](_completed/D20-ascii-integer-byte-parse-and-format.md), [D30](_completed/D30-bytes-zero-copy-split-trim-and-ascii-case-ops.md) |
| 後続 | [PW41](../_perfs/PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR60](../_perfs/_completed/PR60-functional-bulk-bytes-and-scanner-stdlib-combinators.md)・[PS31](../_perfs/PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md)・[PS34](../_perfs/PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](../_perfs/PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` `build` における `Bytes.read_i64` 走査コスト分析および `std/Bytes.tz` API 監査から起票。`tsuzuri 2027.1.1+stable.4`。同日、Phase 1 の試作計測の結果を追記） |
| 承認 | Phase 1（既存 `read_i64`・`read_u64` の内部ループ高速化）は不要。Phase 2（公開関数 4 件 `read_i32`・`read_u32`・`parse_i32`・`parse_u32` の追加）は D-59・D-70 公開シグネチャとして **要承認** |
| 主な影響ファイル | `std/Bytes.tz`, `tests/bytes.rs`, `tests/std_argument_order.rs`, `tests/std_examples.rs`, `_docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- `std/Bytes.tz`（`D20`）の ASCII 10 進整数読み取りを、内部実装（Phase 1）と 32-bit 公開 API 拡充（Phase 2）の 2 段で強化します。
  1. **Phase 1（既存 `Bytes.read_i64`・`Bytes.read_u64` の先頭 18 / 19 桁オーバーフロー検査省略ループ、承認不要）**:
     - 現在の `Bytes.read_i64`（`std/Bytes.tz:28-51`）と `Bytes.read_u64`（`std/Bytes.tz:64-83`）は、1 桁読むたびに 64-bit 定数 `922337203685477580` / `1844674407370955161` との大小・等値比較と分岐を実行し、かつ文字判定も `byte < 48 || byte > 57` の 2 条件で行っている。
     - 任意の 18 桁以下の 10 進数（最大 `999_999_999_999_999_999`）は `i64` 最大値（`9_223_372_036_854_775_807`）に必ず収まり、19 桁以下は `i64u` 最大値に必ず収まる（先行ゼロを除くか、または先頭から最大 18 / 19 バイトの固定上限 `fast_end = Int.min bytes.length (digit_start + 18)` 範囲内では絶対に `i64` / `i64u` をオーバーフローしない）。
     - 先頭 `fast_end` までは `let d = Int.wrapping_sub byte 48` → `if d >= 10 then break` → `acc = acc * 10 + (d as i64u)` のみの軽量ループで走査し、19 桁目（`u64` は 20 桁目）以降が続く入力でのみ従来の厳密オーバーフロー検査ループを実行する。これにより公開 API や FP 側ソースを一切変えずに全呼び出し元を高速化する。
     - 試作では、オーバーフロー検査の省略だけでは `dijkstra/build` のサイクル数は減らず、数字の判定を 1 回の比較（`Int.wrapping_sub byte 48` の結果が 10 以上かどうか）にまとめた構成で 3.1〜3.6% 減った（「試作計測」の節）。2 つの変更は必ず組み合わせて実施する。
  2. **Phase 2（32-bit 整数スキャナ `read_i32`・`read_u32`・`parse_i32`・`parse_u32` の追加、要承認）**:
     - 頂点 ID・ポート番号・件数・重みなど 32-bit 整数を扱う純粋関数型パーサが、`i64` パース後の範囲検査を別途書かずに `(value, next_offset)` を 1 パスで取得できるよう、`read_i64` / `read_u64` / `parse_i64` / `parse_u64` と完全対称の 32-bit 版 4 関数を追加する（先頭 9 桁はオーバーフロー検査不要の 32-bit 乗加算、10 桁目以降のみ上限 `-2147483648..=2147483647` / `0..=4294967295` を検査）。

## 目的

1. 既存の `Bytes.read_i64`・`Bytes.read_u64`・`Bytes.parse_i64`・`Bytes.parse_u64` の 1 桁あたり命令数を削減する。
2. D-59（最終引数 `bytes: ref [ubyte]`）・D-70（簡潔命名）に準拠した `@no_alloc @no_copy @no_trap @terminates pure` の 32-bit ASCII 整数スキャナを標準ライブラリに揃える。

## 着手条件と停止条件

- **着手条件**: Phase 1 は独立に即着手可能。`tests/bytes.rs` が `PS31` と重なるため、同一トレイン内では `PS31` の後または別ステージで統合し、`_docs/language/05-control-and-expressions.md` を編集する Phase 2 は `PS28` と直列に統合する。Phase 2 は公開 API 承認後に着手する。
- **停止条件**: 先行ゼロが 20 個以上続く入力（例: `"0000000000000000000042"B`）や境界値（`-9223372036854775808`、`9223372036854775807`、`9223372036854775808`、`-2147483648`、`2147483647`、`4294967295`、`4294967296`、符号のみ `"+"B` / `"-"B`、負の `start`）で 1 件でも誤判定やトラップが発生した場合はマージしない。

## 現状と計測

- `dijkstra/tsuzuri_fp` の `build` では CSV 1 行あたり 3 回の整数読み取り＋小数点固定小数読み取りで CPU 時間の **50.3%**（`parse_csv_line` `35.3%`＋`parse_dist100` `15.0%`）を消費しており、頂点番号・距離はいずれも 1〜6 桁の非負 32-bit 整数範囲であるにもかかわらず、毎回 64-bit 符号・上限比較付きの `Bytes.read_i64` を通っている。

### 試作計測（2027-01-02）

計測条件は [PW41](../_perfs/PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、`dijkstra/build` の 1 反復あたり、5 回の中央値と［最小..最大］）。標準ライブラリのソースはコンパイラに埋め込まれているため、`read_i64` を FP 版のプロジェクトへ別名のモジュールとして複写し、その複写を変更しました。

| 構成 | 命令数（M） | サイクル数（M） |
| --- | ---: | ---: |
| 手続き型版 | 13.86 | 2.84 |
| FP 版（現状の `Bytes.read_i64`） | 23.35 | 5.49 ［5.47..5.58］ |
| `read_i64` を変更なしで複写 | 23.35 | 5.50 |
| 先頭 18 桁のオーバーフロー検査を省略 | 22.66 | 5.51 ［5.51..5.52］ |
| 上に加えて、数字の判定を 1 回の比較にまとめる | 21.92 | 5.30 ［5.30..5.38］ |

- 最後の構成は、別の回の計測でも 5.48 に対して 5.31 ［5.29..5.31］で、範囲は現状と重なりません。削減量は 0.17〜0.20 M サイクルで、FP 版と手続き型版の差 2.66 M サイクルの約 7% です。
- 手続き型版の CSV パーサを FP 版のパーサ（`Iter.lines_bytes`・`Bytes.find_from`・`Bytes.read_i64`）へ置き換えると、`build` は 1.34 M サイクル遅くなります。パースに由来する差の上限はこの 1.34 M で、`read_i64` の高速化で縮まるのはその一部です。
- 手続き型版のパーサは、数字以外の文字とオーバーフローを検査しません。FP 版は `Bytes.read_i64` の中でどちらも検査します。検査の有無による差は、標準ライブラリの側では縮められません。
- Phase 2 の 32 ビット版は、Phase 1 の高速ループと同じ処理を 9 桁までに適用する形です。1〜6 桁のフィールドでは Phase 1 の高速ループと同じ処理（1 桁あたり比較 1 回と乗算・加算）になるため、速度の改善は Phase 1 の範囲に留まる見込みです。Phase 2 の利点は、呼び出し側で範囲検査を書かずに 32 ビットの値を受け取れる点にあります。

## 変えてはいけない意味

1. **既存 `read_i64` / `read_u64` / `parse_i64` / `parse_u64` の完全互換**: 受理する構文（任意個の先行ゼロ、任意の先頭 `+`、`i64` の先頭 `-`、空白・アンダースコア・基数接頭辞の不許可）、停止位置 `next_offset`、およびオーバーフロー時の `Maybe.None` 返却を 1 ケースも変えない。特に `digit_start + 18` を超える位置に数字が続く先行ゼロ入力（`"000000000000000000001"B`）は 2 段目の厳密ループがそのまま引き継いで正しく `Some (1, 21)` を返すこと。
2. **エフェクト保証と標準ライブラリ規約**: 全関数が `@no_alloc`・`@no_copy`・`@no_trap`・`@terminates`・`pure` を満たし、`tests/std_argument_order.rs`（最終引数 `bytes`）および `tests/std_examples.rs` の doc-test 件数検査を通過すること。

## 仕様

### Phase 1（内部高速化、公開 API 不変）
- `Bytes.read_i64`（先頭 `min(bytes.length, digit_start + 18)` バイトの高速ループ＋残り `fast_end ..< bytes.length` の厳密上限検査ループ）
- `Bytes.read_u64`（先頭 `min(bytes.length, digit_start + 19)` バイトの高速ループ＋残り `fast_end ..< bytes.length` の厳密上限検査ループ）
- 両関数に `@no_alloc` を明示する。

### Phase 2（公開 API 追加、要承認）
- `Bytes.read_i32 :: own i64 -> ref [ubyte] -> Maybe<(i32 * i64)>`
- `Bytes.read_u32 :: own i64 -> ref [ubyte] -> Maybe<(i32u * i64)>`
- `Bytes.parse_i32 :: ref [ubyte] -> Maybe<i32>`
- `Bytes.parse_u32 :: ref [ubyte] -> Maybe<i32u>`
- すべて `read_i64` / `read_u64` / `parse_i64` / `parse_u64` と同一の規則（`read_u32` / `parse_u32` は任意の先頭 `+` のみ許容し `-` は `None`、`read_i32` / `parse_i32` は `+` / `-` と `-2147483648..=2147483647` を受理）とする。

## 進め方

### Phase 1: `read_i64`・`read_u64` の 2 段高速ループ化
- `std/Bytes.tz` の `read_i64`・`read_u64` を `for` ループ 2 段（`digit_start ..< fast_end` と `fast_end ..< bytes.length`、`while` 不使用で `@terminates` 維持）に書き換え、18 / 19 / 20 / 25 桁（先行ゼロ含む）の境界テストを `tests/bytes.rs` に追加する。
- `read_i64` は、試作で計測した次のコードを出発点にする。高速ループが数字以外の文字で止まったとき（`stopped`）は、2 段目の厳密なループを実行しない。

```text
pure def read_i64 :: own i64 -> ref [ubyte] -> Maybe<(i64 * i64)> = \start bytes ->
    if start >= 0 && start < bytes.length then
        let first = bytes[start]
        let negative = first == 45
        let digit_start = if negative || first == 43 then start + 1 else start
        let max_last = if negative then 8 else 7
        let fast_end = Int.min bytes.length (digit_start + 18)
        let mut magnitude = 0
        let mut next = digit_start
        let mut overflow = false
        let mut stopped = false
        for index in digit_start ..< fast_end do
            if index >= 0 && index < bytes.length then
                let digit = Int.wrapping_sub bytes[index] 48
                if digit >= 10 then
                    stopped = true
                    break
                magnitude = magnitude * 10 + (digit as i64u)
                next = index + 1
        if !stopped then
            for index in fast_end ..< bytes.length do
                if index >= 0 && index < bytes.length then
                    let byte = bytes[index]
                    if byte < 48 || byte > 57 then break
                    let digit = (byte - 48) as i64u
                    if magnitude > 922337203685477580 || (magnitude == 922337203685477580 && digit > max_last) then
                        overflow = true
                        break
                    magnitude = magnitude * 10 + digit
                    next = index + 1
        if overflow || next == digit_start then Maybe.None
        else
            let value = if negative then (Int.wrapping_sub 0 magnitude) as i64 else magnitude as i64
            Maybe.Some (value, next)
    else Maybe.None
```

### Phase 2: 32-bit 整数スキャナ 4 関数の追加と仕様書・`tsuzuri-docs` 同期
- 承認確認後、`std/Bytes.tz` に `read_i32`・`read_u32`・`parse_i32`・`parse_u32`（`@complexity O(n)` と G34 doc-test 付き）を追加する。
- `tests/std_examples.rs` の `Bytes` 件数、`_docs/language/05-control-and-expressions.md`（および統合時 `node scripts/gen-docs.mjs`）、コンパニオンリポジトリ `tsuzuri-docs` の `Bytes` ページを更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/bytes|std_argument_order|std_examples|std_tags/)'`
- `target/debug/tsuzuri test --doc std --filter Bytes.`
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri bytes`

## 受け入れ条件

- [ ] `Bytes.read_i64`・`Bytes.read_u64` が `i64::MIN`・`i64::MAX`・`i64::MAX + 1`・`u64::MAX`・`u64::MAX + 1`・25 桁先行ゼロ付き数値・空スライス・符号単独のすべてで既存結果と完全一致し、1〜8 桁整数読み取りの実行命令数が減少する。FP ソース無変更で `dijkstra/build` の 1 反復あたりのサイクル数が減る（試作値は −3.1〜−3.6%。変更前後の実測値を本チケットに記録する）。
- [ ] （Phase 2 承認時）`Bytes.read_i32`・`Bytes.read_u32`・`Bytes.parse_i32`・`Bytes.parse_u32` が `@no_alloc @no_copy @no_trap @terminates pure` を満たし、`i32::MIN`（`-2147483648`）・`i32::MAX`（`2147483647`）・`2147483648`（`None`）・`-2147483649`（`None`）・`u32::MAX`（`4294967295`）・`4294967296`（`None`）の全境界テスト、doc-test、`std_argument_order`、仕様書整合検査を通過する。
