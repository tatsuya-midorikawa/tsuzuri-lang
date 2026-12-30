# Tsuzuri 関数型スタイルの性能改善案: 計測プログラム、計測スクリプト、IR 調査のプローブ

[fp-perf-100x-improvement-plan.md](fp-perf-100x-improvement-plan.md) の計測に使用したプログラムとスクリプト、および生成 IR の調査に使用したプローブを収録する。調査用の作業ディレクトリ（`target/scratch/fp-gap/` と `target/scratch/fp-survey-*/`）は調査完了後に削除しているため、再計測や IR の再確認を行う際は本文書から復元する。

## 1. 配置と実行手順

- 計測スクリプトは `target/scratch/fp-gap/` に配置する。相対パスで `../../../benchmarks/metrics.mjs` と `../../../benchmarks/styles/cases.mjs` を読み込むため、リポジトリルートから 3 階層下に配置する必要がある。
- 各計測プログラムは `target/scratch/fp-gap/<プログラム名>/Main.tz` に配置する。
- すべてのプログラムは `<実行ファイル> MODE N REPS` の引数で実行する。`MODE` はバリアント番号、`N` は要素数、`REPS` は反復回数である。入力データの構築のみを行うセットアップモードは `0`（`fn2` の `table` グループのみ `9`）であり、各バリアントは計算結果のチェックサムを 1 行出力する。同一グループ内のバリアントはすべて同一のチェックサムを出力する。
- 実行命令数の取得には `/usr/bin/time -l` を使用するため、macOS 環境で実行する。

レポート本体の計測では次のコマンドを実行した。`<t>` は試行番号（`1`〜`3`）である。すべての計測コマンドは `node scripts/slot.mjs --` 経由で実行し、標準出力と標準エラー出力を `target/perf/` 配下に保存した。

```sh
# 既存のスタイル比較ベンチマーク（命令数、解放回数、最大 RSS）
node benchmarks/run-styles.mjs target/release/tsuzuri --metrics target/perf/FP100-styles-t<t>
# 追加グループのうち 31 グループ（解放回数を計測する --frees は試行 1 のみ指定）
node target/scratch/fp-gap/run-gap.mjs target/release/tsuzuri target/perf/FP100-gap-t<t> --samples 3 --frees
# 実行時間（-O3 と -O0、中央値・1 反復チェックサム照合付き）
node target/scratch/fp-gap/time-gap.mjs target/release/tsuzuri target/perf/FP100-timemed-t<t>
node target/scratch/fp-gap/time-gap.mjs target/release/tsuzuri target/perf/FP100-timemed-t<t> --opt O0
# ビルド条件ごとの命令数
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label plain --only fn2,fuse --samples 1 --frees
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label trapinfo --flags "--trap-info" --samples 1
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label debug --flags "-g" --samples 1
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label O0 --opt O0 --only gap --samples 1
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label ltofull --flags "--lto full"
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-profile-t<t> --label ltothin --flags "--lto thin"
# concat と format の再計測（gap-groups.mjs の要素数を 100,000 に統一した後。--frees は plain の試行 1 のみ指定）
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label plain --only concat,format --frees
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label trapinfo --flags "--trap-info" --only concat,format
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label debug --flags "-g" --only concat,format
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label ltofull --flags "--lto full" --only concat,format
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label ltothin --flags "--lto thin" --only concat,format
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-strfix-t<t> --label O0 --opt O0 --only concat,format
# 比較基準を揃えた 5 グループの再計測（--frees は plain の試行 1 のみ指定）
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label plain --only hof,lists,lists-owned,state,state-inline --frees
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label trapinfo --flags "--trap-info" --only hof,lists,lists-owned,state,state-inline
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label debug --flags "-g" --only hof,lists,lists-owned,state,state-inline
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label ltofull --flags "--lto full" --only hof,lists,lists-owned,state,state-inline
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label ltothin --flags "--lto thin" --only hof,lists,lists-owned,state,state-inline
node target/scratch/fp-gap/profile-gap.mjs target/release/tsuzuri target/perf/FP100-revfix-t<t> --label O0 --opt O0 --only hof,lists,lists-owned,state,state-inline
# アプリ規模ベンチマークの命令数と benchmarks/handoff（1 試行）
node benchmarks/run-handoff.mjs target/release/tsuzuri --metrics target/perf/FP100-handoff
# 3 試行データの統合
node target/scratch/fp-gap/merge.mjs target/perf target/perf/FP100-merged.json
```

`plain` プロファイルの `--frees` も試行 1 のみに付与した（同一プログラム・同一入力における解放回数は決定的であり実行ごとに変化しない）。

## 2. 計測プログラム

| プログラム | 内容 | グループ |
| --- | --- | --- |
| `hof` | 関数値（部分適用、関数合成、`flip`、`twice`、関数を保持するレコード、利用者定義のコンビネータ、継続渡し） | `hof`、`hof-cps` |
| `lists` | 永続リスト `[\|T\|]`（再帰、`List` モジュールの関数） | `lists-owned`、`lists` |
| `maps` | 連想コレクションと配列の非破壊的更新 | `count`、`histogram`、`distinct` |
| `strings` | 文字列（分割、文字走査、連結、フォーマット） | `split`、`upper`、`concat`、`format`、`format-fold` |
| `tree` | 再帰的共用体による二分探索木と、インデックス配列で表現する二分探索木 | `bst-sum`、`bst-map`、`bst-height` |
| `lazy` | `Iter` と `Seq` の遅延評価パイプライン | `range`、`take`、`find` |
| `records` | レコードとタプルの配列（非破壊的更新、`partition`・`pairwise`・`collect`・ソート） | `move`、`weighted`、`partition`、`pairwise`、`flat`、`sort`、`rev-append` |
| `multi` | 複数回走査、浮動小数点演算、`Result` の連鎖、末尾追加による累積、クイックソート | `stats3`、`fsum`、`fdot`、`result`、`push`、`push-append`、`qsort` |
| `fn2` | コンパイラが呼び出し先を静的に解決しないコールバック、64 バイト超の状態、セル再利用、パイプ演算子で記述した自己末尾呼び出し | `callback`、`table`、`state`、`state-inline`、`state-result`、`reuse`、`pipe` |
| `fuse` | ループ融合が適用されないパイプライン | `fuse-table`、`fuse-for`、`fuse-len`、`fuse-array`、`fuse-three`、`fuse-init`、`fuse-prefix`、`fuse-pick`、`fuse-build` |

### 2.1 `hof/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `hof` | `imp`（1） | `partial2`（2）、`compose5`（3）、`flip`（4）、`twice`（5）、`levels`（6）、`record-passed`（8）、`user-combinators`（9） | 1,000,000 | 10 |
| `hof-cps` | `imp`（1） | `cps`（10） | 100,000 | 10 |

````text
// FP gap probe: function values. Usage: hof MODE N REPS (MODE 0 only builds the input).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// reference kernel: total of ((v * 3 + 1) ^ 5) + 7
def imp :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in xs do total = total + (((v * 3 + 1) ^ 5) + 7)
    total

def add3 :: own i64 -> own i64 -> own i64 -> i64 = \a b v -> ((v * a + 1) ^ b) + 7

// 2: two-step partial application of a top-level function
def fp_partial2 :: ref [i64] -> i64 = \xs ->
    let f = add3 3
    let g = f 5
    Array.fold (\acc v -> acc + g v) 0 xs

// 3: five composed lambdas
def fp_compose5 :: ref [i64] -> i64 = \xs ->
    let f = (\v -> v * 3) >> (\v -> v + 1) >> (\v -> v ^ 5) >> (\v -> v + 3) >> (\v -> v + 4)
    Array.fold (\acc v -> acc + f v) 0 xs

def flip :: own ('a -> 'b -> 'c) -> own 'b -> own 'a -> 'c = \f b a -> f a b
def step :: own i64 -> own i64 -> i64 = \v acc -> acc + (((v * 3 + 1) ^ 5) + 7)

// 4: point-free fold through a user flip
def fp_flip :: ref [i64] -> i64 = \xs -> Array.fold (flip step) 0 xs

def twice :: own (i64 -> i64) -> (i64 -> i64) = \f -> f >> f
def half_step :: own i64 -> i64 = \v -> v + 1

// 5: twice (twice f): the kernel is ((v * 3 + 1) ^ 5) + 3 + 4 as four +1 steps and one +3
def fp_twice :: ref [i64] -> i64 = \xs ->
    let four = twice (twice half_step)
    Array.fold (\acc v -> acc + (four (((v * 3 + 1) ^ 5) + 3))) 0 xs

// 6: a callback passed down three user functions
def lvl3 :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs -> Array.fold (\acc v -> acc + f v) 0 xs
def lvl2 :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs -> lvl3 f xs
def lvl1 :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs -> lvl2 f xs
def fp_levels :: ref [i64] -> i64 = \xs -> lvl1 (\v -> ((v * 3 + 1) ^ 5) + 7) xs

// 8: closures in a record passed to another function
record Strategy { scale: i64 -> i64, shift: i64 -> i64 }
def run_strategy :: ref Strategy -> ref [i64] -> i64 = \s xs ->
    Array.fold (\acc v -> acc + s.shift (s.scale v)) 0 xs
def fp_record_passed :: ref [i64] -> i64 = \xs ->
    let s = Strategy { scale: \v -> v * 3 + 1, shift: \v -> (v ^ 5) + 7 }
    run_strategy (ref s) xs

// 9: user-defined generic combinators (materializing map, then fold)
def my_map :: own ('a -> 'b) -> ref ['a] -> ['b] = \f xs -> new ['b](xs.length, \i -> f xs[i])
def rec my_fold :: own ('s -> 'a -> 's) -> own 's -> own i64 -> ref ['a] -> 's = \f acc i xs ->
    if i >= xs.length then acc else my_fold f (f acc xs[i]) (i + 1) xs
def fp_user_combinators :: ref [i64] -> i64 = \xs ->
    let ys = my_map (\v -> v * 3 + 1) xs
    let zs = my_map (\v -> (v ^ 5) + 7) (ref ys)
    my_fold (\acc v -> acc + v) 0 0 (ref zs)

// 10: continuation-passing style
def rec sum_cps :: ref [i64] -> own i64 -> own (i64 -> i64) -> i64 = \xs i k ->
    if i >= xs.length then k 0
    else
        let v = xs[i]
        sum_cps xs (i + 1) (\r -> k (r + (((v * 3 + 1) ^ 5) + 7)))
def fp_cps :: ref [i64] -> i64 = \xs -> sum_cps xs 0 (\r -> r)

def run :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp xs
    | 2 -> fp_partial2 xs
    | 3 -> fp_compose5 xs
    | 4 -> fp_flip xs
    | 5 -> fp_twice xs
    | 6 -> fp_levels xs
    | 8 -> fp_record_passed xs
    | 9 -> fp_user_combinators xs
    | 10 -> fp_cps xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs)
        IO.puts total
        0
````

### 2.2 `lists/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `lists-owned` | `imp-copy`（13） | `map-rec`（2）、`map-acc-rev`（3）、`sum-rec`（4） | 1,000,000 | 5 |
| `lists` | `imp`（1） | `fold-back`（5）、`map-filter-sum`（6）、`choose-sum`（7）、`zip`（8）、`rev-fold`（9）、`indexed`（10）、`to-array`（11）、`item`（12） | 1,000,000 | 5 |

````text
// FP gap probe: persistent list idioms. Usage: lists MODE N REPS (MODE 0 only builds the input).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// reference: total of v * 3 + 1 over the list
def imp :: ref [|i64|] -> i64 = \xs ->
    let mut total = 0
    for v in xs do total = total + (v * 3 + 1)
    total

// 2: user recursion that rebuilds the list (not a tail call), then a fold
def rec map_rec :: own (i64 -> i64) -> own [|i64|] -> [|i64|] = \f xs ->
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (f v) (map_rec f rest)
def fp_map_rec :: ref [|i64|] -> i64 = \xs ->
    map_rec (\v -> v * 3 + 1) (List.copy xs) |> List.fold (\acc v -> acc + v) 0

// 3: accumulate in reverse with cons, then List.rev, then fold
def rec map_acc :: own (i64 -> i64) -> own [|i64|] -> own [|i64|] -> [|i64|] = \f xs acc ->
    match xs with
    | [||] -> acc
    | v :: rest -> map_acc f rest (List.cons (f v) acc)
def fp_map_acc_rev :: ref [|i64|] -> i64 = \xs ->
    map_acc (\v -> v * 3 + 1) (List.copy xs) [||] |> List.rev |> List.fold (\acc v -> acc + v) 0

// 4: non-tail recursive sum over an owned list
def rec sum_rec :: own [|i64|] -> i64 = \xs ->
    match xs with
    | [||] -> 0
    | v :: rest -> (v * 3 + 1) + sum_rec rest
def fp_sum_rec :: ref [|i64|] -> i64 = \xs -> sum_rec (List.copy xs)

// 5: List.fold_back (right fold)
def fp_fold_back :: ref [|i64|] -> i64 = \xs -> List.fold_back (\v acc -> acc + (v * 3 + 1)) 0 xs

// 6: List.map |> List.filter |> List.sum
def fp_map_filter_sum :: ref [|i64|] -> i64 = \xs ->
    xs |> List.map (\v -> v * 3 + 1) |> List.filter (\v -> v != 0 - 1) |> List.sum

// 7: List.choose |> List.sum
def fp_choose_sum :: ref [|i64|] -> i64 = \xs ->
    xs |> List.choose (\v -> Maybe.Some (v * 3 + 1)) |> List.sum

// 8: List.zip with itself, then fold over pairs
def fp_zip :: ref [|i64|] -> i64 = \xs ->
    List.zip xs xs |> List.fold (\acc (a, b) -> acc + (a * 2 + b + 1)) 0

// 9: List.rev |> List.fold
def fp_rev_fold :: ref [|i64|] -> i64 = \xs -> xs |> List.rev |> List.fold (\acc v -> acc + (v * 3 + 1)) 0

// 10: List.indexed |> List.fold
def fp_indexed :: ref [|i64|] -> i64 = \xs ->
    xs |> List.indexed |> List.fold (\acc (i, v) -> acc + (v * 3 + 1) + (i - i)) 0

// 11: List.to_array then Array.fold (conversion to leave the list)
def fp_to_array :: ref [|i64|] -> i64 = \xs ->
    List.to_array xs |> Array.fold (\acc v -> acc + (v * 3 + 1)) 0

// 12: indexed access in a recursion (List.item)
def rec by_item :: ref [|i64|] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc else by_item xs (i + 1) (acc + (List.item i xs) * 3 + 1)
def fp_item :: ref [|i64|] -> i64 = \xs -> by_item xs 0 0

// 13 (fair reference for modes 2..4): the same List.copy, then the imperative loop
def imp_copy :: ref [|i64|] -> i64 = \xs ->
    let ys = List.copy xs
    let mut total = 0
    for v in ys do total = total + (v * 3 + 1)
    total

def run :: own i64 -> ref [|i64|] -> i64 = \mode xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp xs
    | 2 -> fp_map_rec xs
    | 3 -> fp_map_acc_rev xs
    | 4 -> fp_sum_rec xs
    | 5 -> fp_fold_back xs
    | 6 -> fp_map_filter_sum xs
    | 7 -> fp_choose_sum xs
    | 8 -> fp_zip xs
    | 9 -> fp_rev_fold xs
    | 10 -> fp_indexed xs
    | 11 -> fp_to_array xs
    | 12 -> fp_item xs
    | 13 -> imp_copy xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [|i64|](count, \i -> mix i)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs)
        IO.puts total
        0
````

### 2.3 `maps/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `count` | `imp-hash`（1） | `map-change`（2）、`map-get-insert`（3）、`hash-fold`（4）、`count-by`（5） | 1,000,000 | 2 |
| `histogram` | `imp-write`（10） | `update-at`（11） | 100,000 | 2 |
| `distinct` | `imp-hashset`（20） | `set-fold`（21）、`distinct`（22）、`sort-runs`（23） | 1,000,000 | 2 |

````text
// FP gap probe: associative collections and immutable updates. Usage: maps MODE N REPS (MODE 0 only builds the input).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// ---- count occurrences of (v & 1023): 1,024 distinct keys ----
// 1 (reference): mutable hash map updated in place
def imp_hash_count :: ref [i64] -> i64 = \xs ->
    let mut m: HashMap<i64, i64> = HashMap.with_cap 2048
    for v in xs do
        let k = v & 1023
        let slot = HashMap.get_or_insert_mut k 0 (ref mut m)
        let _old = HashMap.insert_mut k (slot + 1) (ref mut m)
    HashMap.fold (\acc k c -> acc + (deref k) * (deref c)) 0 (ref m)

// 2: persistent ordered map threaded through a fold with Map.change
def fp_map_change :: ref [i64] -> i64 = \xs ->
    let m = Array.fold (\m v -> Map.change (v & 1023) (\old -> Maybe.Some ((Maybe.or 0 old) + 1)) m) (Map.empty()) xs
    Map.fold (\acc k c -> acc + (deref k) * (deref c)) 0 (ref m)

// 3: persistent ordered map with get + insert
def fp_map_get_insert :: ref [i64] -> i64 = \xs ->
    let m = Array.fold (\m v ->
        let k = v & 1023
        let c = Maybe.or 0 (Map.get k (ref m))
        Map.insert k (c + 1) m) (Map.empty()) xs
    Map.fold (\acc k c -> acc + (deref k) * (deref c)) 0 (ref m)

// 4: hash map threaded through a fold by value (consuming insert)
def fp_hash_fold :: ref [i64] -> i64 = \xs ->
    let m = Array.fold (\m v ->
        let k = v & 1023
        let c = Maybe.or 0 (HashMap.get k (ref m))
        HashMap.insert k (c + 1) m) (HashMap.with_cap 2048) xs
    HashMap.fold (\acc k c -> acc + (deref k) * (deref c)) 0 (ref m)

// 5: Array.count_by (std group counting)
def fp_count_by :: ref [i64] -> i64 = \xs ->
    Array.count_by (\v -> v & 1023) xs |> Array.fold (\acc (k, c) -> acc + k * c) 0

// ---- histogram into a dense array of 1,024 buckets ----
// 10 (reference): in-place writes
def imp_histogram :: ref [i64] -> i64 = \xs ->
    let mut h: [i64] = Array.zero_create 1024
    for v in xs do
        let k = v & 1023
        Array.write k (h[k] + 1) (ref mut h)
    let mut total = 0
    for i in 0 ..< 1024 do total = total + i * h[i]
    total

// 11: immutable array threaded through a fold with Array.update_at
def fp_histogram_update :: ref [i64] -> i64 = \xs ->
    let h = Array.fold (\h v ->
        let k = v & 1023
        let c = h[k]
        Array.update_at k (c + 1) h) (Array.zero_create 1024) xs
    Array.mapi (\i c -> i * c) h |> Array.sum

// ---- distinct values of (v & 65535) ----
// 20 (reference): mutable hash set
def imp_distinct :: ref [i64] -> i64 = \xs ->
    let mut s: HashSet<i64> = HashSet.with_cap 131072
    for v in xs do
        let _added = HashSet.insert_mut (v & 65535) (ref mut s)
    HashSet.len (ref s)

// 21: persistent ordered set threaded through a fold
def fp_set_fold :: ref [i64] -> i64 = \xs ->
    let s = Array.fold (\s v -> Set.insert (v & 65535) s) (Set.empty()) xs
    Set.len (ref s)

// 22: Array.map |> Array.distinct |> length
def fp_distinct :: ref [i64] -> i64 = \xs ->
    let d = xs |> Array.map (\v -> v & 65535) |> Array.distinct
    d.length

// 23: sort then count runs (a common functional formulation of distinct)
def fp_sort_runs :: ref [i64] -> i64 = \xs ->
    let sorted = xs |> Array.map (\v -> v & 65535) |> Array.sort
    let (count, _last) = Array.fold (\(count, last) v -> if v == last then (count, last) else (count + 1, v)) (0, 0 - 1) (ref sorted)
    count

def run :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_hash_count xs
    | 2 -> fp_map_change xs
    | 3 -> fp_map_get_insert xs
    | 4 -> fp_hash_fold xs
    | 5 -> fp_count_by xs
    | 10 -> imp_histogram xs
    | 11 -> fp_histogram_update xs
    | 20 -> imp_distinct xs
    | 21 -> fp_set_fold xs
    | 22 -> fp_distinct xs
    | 23 -> fp_sort_runs xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs)
        IO.puts total
        0
````

### 2.4 `strings/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `split` | `imp-scan`（1） | `split`（2）、`split-ranges`（3） | 200,000 | 5 |
| `upper` | `imp-scan`（10） | `chars-count`（11）、`chars-filter`（12）、`iter-chars`（13） | 200,000 | 5 |
| `concat` | `imp-append`（20） | `fold-concat`（21）、`concat`（22） | 100,000 | 5 |
| `format` | `imp-append`（30） | `format-join`（31） | 100,000 | 5 |
| `format-fold` | `imp-append`（30） | `format-fold`（32） | 20,000 | 2 |

````text
// FP gap probe: string idioms. Usage: strings MODE N REPS (MODE 0 only builds the inputs).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

def word :: own i64 -> string = \index ->
    match index & 7 with
    | 0 -> "Alpha"
    | 1 -> "beta"
    | 2 -> "Gamma42"
    | 3 -> "delta"
    | 4 -> "Epsilon7"
    | 5 -> "zeta"
    | 6 -> "eta"
    | _ -> "Theta"

// ---- A: total length of the words longer than 4 units in a space separated text ----
// 1 (reference): one scan, no allocation
def imp_scan :: ref string -> i64 = \text ->
    let mut total = 0
    let mut run = 0
    for c in text do
        if c == 32 then
            if run > 4 then total = total + run
            run = 0
        else run = run + 1
    if run > 4 then total = total + run
    total

// 2: String.split |> mapr length |> filter |> sum
def fp_split :: ref string -> i64 = \text ->
    let sep = " "
    String.split (ref sep) text |> Array.mapr (\w -> w.length) |> Array.filter (\l -> l > 4) |> Array.sum

// 3: Iter.split_ranges (no copies) |> map |> filter |> fold
def fp_split_ranges :: ref string -> i64 = \text ->
    let sep = " "
    Iter.split_ranges (ref sep) text |> Iter.map (\(a, b) -> b - a) |> Iter.filter (\l -> (deref l) > 4) |> Iter.fold (\acc l -> acc + l) 0

// ---- B: count the upper case letters ----
// 10 (reference)
def imp_upper :: ref string -> i64 = \text ->
    let mut total = 0
    for c in text do
        if c >= 65 && c <= 90 then total = total + 1
    total

// 11: String.chars |> Array.count
def fp_chars_count :: ref string -> i64 = \text -> String.chars text |> Array.count (\c -> Char.is_upper c)

// 12: String.chars |> filter |> length
def fp_chars_filter :: ref string -> i64 = \text ->
    let kept = String.chars text |> Array.filter (\c -> Char.is_upper c)
    kept.length

// 13: Iter.chars |> filter |> count
def fp_iter_chars :: ref string -> i64 = \text ->
    Iter.chars text |> Iter.filter (\c -> Char.is_upper (deref c)) |> Iter.count

// ---- C: concatenate all words, result length ----
// 20 (reference): append in a loop to a mutable string
def imp_append :: ref [string] -> i64 = \words ->
    let mut out = ""
    for i in 0 ..< words.length do out = out + (ref words[i])
    out.length

// 21: fold with +
def fp_fold_concat :: ref [string] -> i64 = \words ->
    let out = Array.foldr (\acc w -> acc + w) "" words
    out.length

// 22: String.concat
def fp_concat :: ref [string] -> i64 = \words ->
    let out = String.concat words
    out.length

// ---- D: format numbers and join with commas, result length ----
// 30 (reference): append in a loop
def imp_format :: ref [i64] -> i64 = \xs ->
    let mut out = ""
    for i in 0 ..< xs.length do
        if i > 0 then out = out + ","
        out = out + str (xs[i] & 65535)
    out.length

// 31: map str |> String.join
def fp_format_join :: ref [i64] -> i64 = \xs ->
    let sep = ","
    let parts = Array.map (\v -> str (v & 65535)) xs
    let out = String.join (ref sep) (ref parts)
    out.length

// 32: interpolation in a fold
def fp_format_fold :: ref [i64] -> i64 = \xs ->
    let out = Array.fold (\acc v -> if acc.length == 0 then str (v & 65535) else $"{acc},{v & 65535}") "" xs
    out.length

def run :: own i64 -> ref string -> ref [string] -> ref [i64] -> i64 = \mode text words xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_scan text
    | 2 -> fp_split text
    | 3 -> fp_split_ranges text
    | 10 -> imp_upper text
    | 11 -> fp_chars_count text
    | 12 -> fp_chars_filter text
    | 13 -> fp_iter_chars text
    | 20 -> imp_append words
    | 21 -> fp_fold_concat words
    | 22 -> fp_concat words
    | 30 -> imp_format xs
    | 31 -> fp_format_join xs
    | 32 -> fp_format_fold xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let words = new [string](count, \i -> word (Bits.ushr (mix i) 20))
        let xs = new [i64](count, \i -> mix i)
        let sep = " "
        let text = String.join (ref sep) (ref words)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref text) (ref words) (ref xs)
        IO.puts total
        0
````

### 2.5 `tree/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `bst-sum` | `imp-arena`（1） | `insert-sum`（2） | 200,000 | 2 |
| `bst-map` | `imp-arena`（11） | `insert-map-sum`（3） | 200,000 | 2 |
| `bst-height` | `imp-arena`（12） | `insert-height`（4） | 200,000 | 2 |

````text
// FP gap probe: a binary search tree as a recursive union against index arrays. Usage: tree MODE N REPS.
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

union Tree = Leaf | Node of Tree * i64 * Tree

def rec insert :: own i64 -> own Tree -> Tree = \key tree ->
    match tree with
    | Leaf -> Node (Leaf, key, Leaf)
    | Node (l, k, r) ->
        if key < k then Node (insert key l, k, r)
        elif key > k then Node (l, k, insert key r)
        else Node (l, k, r)

def rec tree_sum :: ref Tree -> i64 = \tree ->
    match tree with
    | Leaf -> 0
    | Node (l, k, r) -> tree_sum (ref l) + k + tree_sum (ref r)

def rec tree_map :: own (i64 -> i64) -> own Tree -> Tree = \f tree ->
    match tree with
    | Leaf -> Leaf
    | Node (l, k, r) -> Node (tree_map f l, f k, tree_map f r)

def rec tree_height :: ref Tree -> i64 = \tree ->
    match tree with
    | Leaf -> 0
    | Node (l, _, r) -> 1 + Int.max (tree_height (ref l)) (tree_height (ref r))

def build :: ref [i64] -> Tree = \xs -> Array.fold (\t v -> insert (v & 1048575) t) Leaf xs

// 2: build by folding insert, then sum by recursion
def fp_insert_sum :: ref [i64] -> i64 = \xs ->
    let t = build xs
    tree_sum (ref t)

// 3: build, map every key (rebuilding the tree), then sum
def fp_insert_map_sum :: ref [i64] -> i64 = \xs ->
    let t = tree_map (\k -> k + 1) (build xs)
    tree_sum (ref t)

// 4: build, then height
def fp_insert_height :: ref [i64] -> i64 = \xs ->
    let t = build xs
    tree_height (ref t)

record Arena { keys: Vec<i64>, left: Vec<i64>, right: Vec<i64> }

def imp_build :: ref [i64] -> Arena = \xs ->
    let mut keys: Vec<i64> = Vec.with_cap xs.length
    let mut left: Vec<i64> = Vec.with_cap xs.length
    let mut right: Vec<i64> = Vec.with_cap xs.length
    for v in xs do
        let key = v & 1048575
        let fresh = Vec.len (ref keys)
        let mut cur = 0
        let mut searching = fresh > 0
        let mut add = fresh == 0
        while searching do
            let k = keys[cur]
            if key < k then
                if left[cur] < 0 then
                    left[cur] = fresh
                    add = true
                    searching = false
                else cur = left[cur]
            elif key > k then
                if right[cur] < 0 then
                    right[cur] = fresh
                    add = true
                    searching = false
                else cur = right[cur]
            else searching = false
        if add then
            Vec.push key keys
            Vec.push (0 - 1) left
            Vec.push (0 - 1) right
    Arena { keys: keys, left: left, right: right }

// 1 (reference): index arrays, iterative insert, sum over the key array
def imp_insert_sum :: ref [i64] -> i64 = \xs ->
    let a = imp_build xs
    let mut total = 0
    for k in a.keys do total = total + k
    total

// 11 (reference for 3): build, add 1 to every key in place, sum
def imp_insert_map_sum :: ref [i64] -> i64 = \xs ->
    let mut a = imp_build xs
    for i in 0 ..< Vec.len (ref a.keys) do a.keys[i] = a.keys[i] + 1
    let mut total = 0
    for k in a.keys do total = total + k
    total

// 12 (reference for 4): build, height by an explicit stack
def imp_insert_height :: ref [i64] -> i64 = \xs ->
    let a = imp_build xs
    let n = Vec.len (ref a.keys)
    if n == 0 then 0
    else
        let mut depth: [i64] = Array.zero_create n
        let mut best = 0
        Array.write 0 1 (ref mut depth)
        for i in 0 ..< n do
            let d = depth[i]
            if d > best then best = d
            if a.left[i] >= 0 then Array.write a.left[i] (d + 1) (ref mut depth)
            if a.right[i] >= 0 then Array.write a.right[i] (d + 1) (ref mut depth)
        best

def run :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_insert_sum xs
    | 2 -> fp_insert_sum xs
    | 3 -> fp_insert_map_sum xs
    | 4 -> fp_insert_height xs
    | 11 -> imp_insert_map_sum xs
    | 12 -> imp_insert_height xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs)
        IO.puts total
        0
````

### 2.6 `lazy/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `range` | `imp`（1） | `iter-range`（2）、`iter-unfold`（3）、`seq-unfold`（4）、`iter-step`（5） | 1,000,000 | 10 |
| `take` | `imp`（10） | `iter-enum-take`（11）、`iter-zip`（12）、`array-take`（13） | 1,000,000 | 10 |
| `find` | `imp`（20） | `map-find`（21）、`iter-any`（22）、`map-exists`（23） | 1,000,000 | 10 |

````text
// FP gap probe: lazy Iter and Seq pipelines. Usage: lazy MODE N REPS (MODE 0 only builds the input).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// ---- A: sum of i * 3 + 1 for even i in 0 ..< n ----
def imp_range :: own i64 -> i64 = \n ->
    let mut total = 0
    for i in 0 ..< n do
        if (i & 1) == 0 then total = total + i * 3 + 1
    total

// 2: Iter.range |> filter |> map |> fold
def fp_iter_range :: own i64 -> i64 = \n ->
    Iter.range 0 n |> Iter.filter (\i -> ((deref i) & 1) == 0) |> Iter.map (\i -> i * 3 + 1) |> Iter.fold (\acc v -> acc + v) 0

// 3: Iter.unfold producing the range
def step_range :: own i64 -> ref mut i64 -> Maybe<i64> = \n s ->
    if (deref s) >= n then Maybe.None
    else
        let cur = deref s
        deref s = cur + 1
        Maybe.Some cur

def fp_iter_unfold :: own i64 -> i64 = \n ->
    Iter.unfold (step_range n) 0
        |> Iter.filter (\i -> ((deref i) & 1) == 0) |> Iter.map (\i -> i * 3 + 1) |> Iter.fold (\acc v -> acc + v) 0

// 4: Seq.unfold |> Seq.filter |> Seq.map, consumed by for
def fp_seq_unfold :: own i64 -> i64 = \n ->
    let mut total = 0
    for v in Seq.map (\i -> i * 3 + 1) (Seq.filter (\i -> ((deref i) & 1) == 0) (Seq.unfold (\s -> if s >= n then Maybe.None else Maybe.Some (s, s + 1)) 0)) do total = total + v
    total

// 5: Iter.range |> step_by 2 |> map |> fold
def fp_iter_step :: own i64 -> i64 = \n ->
    Iter.range 0 n |> Iter.step_by 2 |> Iter.map (\i -> i * 3 + 1) |> Iter.fold (\acc v -> acc + v) 0

// ---- B: over an array: sum of xs[i] * i for the first n / 2 elements whose value is even ----
def imp_take :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    let limit = xs.length / 2
    for i in 0 ..< limit do
        if (xs[i] & 1) == 0 then total = total + xs[i] * i
    total

// 11: Iter.slice |> enumerate |> take |> filter |> map |> fold
def fp_iter_enum_take :: ref [i64] -> i64 = \xs ->
    Iter.slice xs |> Iter.enumerate |> Iter.take (xs.length / 2)
        |> Iter.filter (\(p: ref (i64 * ref i64)) -> match deref p with | (_, v) -> ((deref v) & 1) == 0)
        |> Iter.map (\(i, v) -> (deref v) * i) |> Iter.fold (\acc v -> acc + v) 0

// 12: Iter.zip of a range and the slice
def fp_iter_zip :: ref [i64] -> i64 = \xs ->
    Iter.zip (Iter.range 0 (xs.length / 2)) (Iter.slice xs)
        |> Iter.fold (\acc (i, v) -> if ((deref v) & 1) == 0 then acc + (deref v) * i else acc) 0

// 13: Array.take |> Array.mapi |> Array.sum (materializing prefix)
def fp_array_take :: ref [i64] -> i64 = \xs ->
    Array.take (xs.length / 2) xs |> Array.mapi (\i v -> if (v & 1) == 0 then v * i else 0) |> Array.sum

// ---- C: early exit: index of the first element equal to the middle element's value ----
def imp_find :: ref [i64] -> i64 = \xs ->
    let target = xs[xs.length / 2]
    let mut found = 0 - 1
    let mut i = 0
    while i < xs.length && found < 0 do
        if xs[i] * 3 + 1 == target * 3 + 1 then found = i
        i = i + 1
    found

// 21: Array.map |> Array.find_index (the map must not be materialized to stay equal)
def fp_map_find :: ref [i64] -> i64 = \xs ->
    let target = xs[xs.length / 2]
    xs |> Array.map (\v -> v * 3 + 1) |> Array.find_index (\w -> w == target * 3 + 1)

// 22: Iter.slice |> map |> any (exists) as a count of 0/1
def fp_iter_any :: ref [i64] -> i64 = \xs ->
    let target = xs[xs.length / 2]
    let hit = Iter.slice xs |> Iter.map (\(v: ref i64) -> (deref v) * 3 + 1) |> Iter.any (\w -> (deref w) == target * 3 + 1)
    if hit then xs.length / 2 else 0 - 1

// 23: Array.exists over a mapped array
def fp_map_exists :: ref [i64] -> i64 = \xs ->
    let target = xs[xs.length / 2]
    let hit = xs |> Array.map (\v -> v * 3 + 1) |> Array.exists (\w -> w == target * 3 + 1)
    if hit then xs.length / 2 else 0 - 1

def run :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_range xs.length
    | 2 -> fp_iter_range xs.length
    | 3 -> fp_iter_unfold xs.length
    | 4 -> fp_seq_unfold xs.length
    | 5 -> fp_iter_step xs.length
    | 10 -> imp_take xs
    | 11 -> fp_iter_enum_take xs
    | 12 -> fp_iter_zip xs
    | 13 -> fp_array_take xs
    | 20 -> imp_find xs
    | 21 -> fp_map_find xs
    | 22 -> fp_iter_any xs
    | 23 -> fp_map_exists xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs)
        IO.puts total
        0
````

### 2.7 `records/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `move` | `imp`（1） | `with`（2）、`two-maps`（3）、`owned`（4） | 1,000,000 | 5 |
| `weighted` | `imp`（10） | `filter-map-sum`（11）、`tuples`（12）、`sum-by`（13） | 1,000,000 | 5 |
| `partition` | `imp`（20） | `partition`（21） | 1,000,000 | 5 |
| `pairwise` | `imp`（30） | `pairwise`（31）、`windowed`（32） | 1,000,000 | 5 |
| `flat` | `imp`（40） | `collect`（41） | 1,000,000 | 5 |
| `sort` | `imp-sort-mut`（50） | `sort-by`（51）、`sort-with`（52） | 200,000 | 2 |
| `rev-append` | `imp`（60） | `rev-append`（61） | 1,000,000 | 5 |

````text
// FP gap probe: arrays of records and tuples, immutable updates, structural combinators. Usage: records MODE N REPS.
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

record P { x: i64, y: i64, w: i64 }

def checksum :: ref [P] -> i64 = \ps -> if ps.length == 0 then 0 else ps[ps.length / 2].x + ps[ps.length - 1].y + ps.length

// ---- A: move every point: x += 1, y = y * 3 (array of 24-byte records) ----
// 1 (reference): owned copy updated in place
def imp_move :: ref [P] -> i64 = \ps ->
    let mut out = Array.copy ps
    for i in 0 ..< out.length do
        out[i].x = out[i].x + 1
        out[i].y = out[i].y * 3
    checksum (ref out)

// 2: Array.map with a record update expression
def fp_move_with :: ref [P] -> i64 = \ps ->
    let out = Array.map (\p -> { p with x = p.x + 1, y = p.y * 3 }) ps
    checksum (ref out)

// 3: two maps, one field each
def fp_move_two_maps :: ref [P] -> i64 = \ps ->
    let out = ps |> Array.map (\p -> { p with x = p.x + 1 }) |> Array.map (\p -> { p with y = p.y * 3 })
    checksum (ref out)

// 4: Array.map over an owned copy that is not read again (buffer reuse opportunity)
def fp_move_owned :: ref [P] -> i64 = \ps ->
    let own_copy = Array.copy ps
    let out = Array.map (\p -> { p with x = p.x + 1, y = p.y * 3 }) (ref own_copy)
    checksum (ref out)

// ---- B: total of x * w over points with even y ----
// 10 (reference)
def imp_weighted :: ref [P] -> i64 = \ps ->
    let mut total = 0
    for i in 0 ..< ps.length do
        if (ps[i].y & 1) == 0 then total = total + ps[i].x * ps[i].w
    total

// 11: filter |> map |> sum over records
def fp_weighted :: ref [P] -> i64 = \ps ->
    ps |> Array.filter (\p -> (p.y & 1) == 0) |> Array.map (\p -> p.x * p.w) |> Array.sum

// 12: project to tuples first, then fold
def fp_weighted_tuples :: ref [P] -> i64 = \ps ->
    ps |> Array.map (\p -> (p.x, p.y, p.w)) |> Array.fold (\acc (x, y, w) -> if (y & 1) == 0 then acc + x * w else acc) 0

// 13: sum_by with a conditional
def fp_weighted_sum_by :: ref [P] -> i64 = \ps ->
    Array.sum_by (\p -> if (p.y & 1) == 0 then p.x * p.w else 0) ps

// ---- C: partition by parity of y, total of x in the first part minus the second ----
// 20 (reference): one pass, two accumulators
def imp_partition :: ref [P] -> i64 = \ps ->
    let mut even = 0
    let mut odd = 0
    for i in 0 ..< ps.length do
        if (ps[i].y & 1) == 0 then even = even + ps[i].x else odd = odd + ps[i].x
    even - odd

// 21: Array.partition, then two sums
def fp_partition :: ref [P] -> i64 = \ps ->
    let (evens, odds) = Array.partition (\p -> (p.y & 1) == 0) ps
    Array.sum_by (\p -> p.x) (ref evens) - Array.sum_by (\p -> p.x) (ref odds)

// ---- D: adjacent differences: total of |x[i+1] - x[i]| ----
// 30 (reference)
def imp_pairwise :: ref [P] -> i64 = \ps ->
    let mut total = 0
    for i in 1 ..< ps.length do total = total + Int.abs (ps[i].x - ps[i - 1].x)
    total

// 31: Array.pairwise |> fold
def fp_pairwise :: ref [P] -> i64 = \ps ->
    Array.pairwise ps |> Array.fold (\acc (a, b) -> acc + Int.abs (b.x - a.x)) 0

// 32: Array.windowed 2 |> fold
def fp_windowed :: ref [P] -> i64 = \ps ->
    Array.windowed 2 ps |> Array.fold (\acc win -> acc + Int.abs (win[1].x - win[0].x)) 0

// ---- E: flat map: each point yields x and y, total ----
// 40 (reference)
def imp_flat :: ref [P] -> i64 = \ps ->
    let mut total = 0
    for i in 0 ..< ps.length do total = total + ps[i].x + ps[i].y
    total

// 41: Array.collect |> Array.sum
def fp_collect :: ref [P] -> i64 = \ps ->
    Array.collect (\p -> [p.x, p.y]) ps |> Array.sum

// ---- F: sort by key, checksum the middle ----
// 50 (reference): in-place sort of an owned copy by key
def imp_sort :: ref [P] -> i64 = \ps ->
    let mut out = Array.copy ps
    Array.sort_by_mut (\p -> p.x) (ref mut out[0..])
    checksum (ref out)

// 51: Array.sort_by (returns a new array)
def fp_sort_by :: ref [P] -> i64 = \ps ->
    let out = Array.sort_by (\p -> p.x) ps
    checksum (ref out)

// 52: Array.sort_with and a comparison lambda
def fp_sort_with :: ref [P] -> i64 = \ps ->
    let out = Array.sort_with (\a b -> if a.x < b.x then 0 - 1 elif a.x > b.x then 1 else 0) ps
    checksum (ref out)

// ---- G: reverse and append ----
// 60 (reference): total of x in reverse order then forward order with alternating sign
def imp_rev_append :: ref [P] -> i64 = \ps ->
    let mut total = 0
    let n = ps.length
    for i in 0 ..< n do total = total + ps[n - 1 - i].x * (i & 3)
    for i in 0 ..< n do total = total + ps[i].x * ((n + i) & 3)
    total

// 61: Array.rev, Array.append, Array.mapi, Array.sum
def fp_rev_append :: ref [P] -> i64 = \ps ->
    let r = Array.rev ps
    Array.append (ref r) ps |> Array.mapi (\i p -> p.x * (i & 3)) |> Array.sum

def run :: own i64 -> ref [P] -> i64 = \mode ps ->
    match mode with
    | 0 -> 0
    | 1 -> imp_move ps
    | 2 -> fp_move_with ps
    | 3 -> fp_move_two_maps ps
    | 4 -> fp_move_owned ps
    | 10 -> imp_weighted ps
    | 11 -> fp_weighted ps
    | 12 -> fp_weighted_tuples ps
    | 13 -> fp_weighted_sum_by ps
    | 20 -> imp_partition ps
    | 21 -> fp_partition ps
    | 30 -> imp_pairwise ps
    | 31 -> fp_pairwise ps
    | 32 -> fp_windowed ps
    | 40 -> imp_flat ps
    | 41 -> fp_collect ps
    | 50 -> imp_sort ps
    | 51 -> fp_sort_by ps
    | 52 -> fp_sort_with ps
    | 60 -> imp_rev_append ps
    | 61 -> fp_rev_append ps
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let ps = new [P](count, \i -> P { x: mix i, y: mix (i + 7), w: i & 15 })
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref ps)
        IO.puts total
        0
````

### 2.8 `multi/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `stats3` | `imp-one-pass`（1） | `three-passes`（2）、`three-folds`（3） | 1,000,000 | 10 |
| `fsum` | `imp`（10） | `map-sum`（11）、`fold`（12） | 1,000,000 | 10 |
| `fdot` | `imp`（15） | `map2-sum`（16） | 1,000,000 | 10 |
| `result` | `imp`（20） | `bind`（21）、`ce`（22）、`array`（23） | 1,000,000 | 10 |
| `push` | `imp-vec-push`（30） | `push-owned`（31）、`cons-rev`（33） | 1,000,000 | 5 |
| `push-append` | `imp-vec-push`（30） | `append-fold`（32） | 20,000 | 2 |
| `qsort` | `imp-in-place`（40） | `filter-append`（41） | 200,000 | 2 |

````text
// FP gap probe: several passes, floats, Result chains, accumulate by append, functional quicksort.
// Usage: multi MODE N REPS (MODE 0 only builds the inputs).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// ---- A: min, max and sum of one array ----
// 1 (reference): one pass
def imp_stats :: ref [i64] -> i64 = \xs ->
    let mut lo = xs[0]
    let mut hi = xs[0]
    let mut sum = 0
    for v in xs do
        if v < lo then lo = v
        if v > hi then hi = v
        sum = sum + v
    lo ^ hi ^ sum

// 2: three independent std reductions (three passes)
def fp_three_passes :: ref [i64] -> i64 = \xs -> (Array.min xs) ^ (Array.max xs) ^ (Array.sum xs)

// 3: three folds
def fp_three_folds :: ref [i64] -> i64 = \xs ->
    let lo = Array.fold (\m v -> if v < m then v else m) xs[0] xs
    let hi = Array.fold (\m v -> if v > m then v else m) xs[0] xs
    let sum = Array.fold (\s v -> s + v) 0 xs
    lo ^ hi ^ sum

// ---- B: floats: sum of x * 2.5 + 1.0, and a dot product ----
// 10 (reference)
def imp_fsum :: ref [f64] -> i64 = \fs ->
    let mut total = 0.0
    for x in fs do total = total + (x * 2.5 + 1.0)
    int total

// 11: map |> sum
def fp_fmap_sum :: ref [f64] -> i64 = \fs -> int (fs |> Array.map (\x -> x * 2.5 + 1.0) |> Array.sum)

// 12: fold
def fp_ffold :: ref [f64] -> i64 = \fs -> int (Array.fold (\acc x -> acc + (x * 2.5 + 1.0)) 0.0 fs)

// 15 (reference): dot product of fs with itself shifted by the checksum
def imp_fdot :: ref [f64] -> i64 = \fs ->
    let mut total = 0.0
    for i in 0 ..< fs.length do total = total + fs[i] * fs[i]
    int total

// 16: map2 |> sum
def fp_fdot_map2 :: ref [f64] -> i64 = \fs -> int (Array.map2 (\a b -> a * b) fs fs |> Array.sum)

// ---- C: Result chains: parse-like validation with three steps ----
def check1 :: own i64 -> Result<i64, i64> = \v -> if (v & 1) == 0 then Result.Ok (v + 2) else Result.Error 1
def check2 :: own i64 -> Result<i64, i64> = \w -> if (w & 6) != 0 then Result.Ok (w * 3 + 1) else Result.Error 2
def check3 :: own i64 -> Result<i64, i64> = \q -> if (q & 8) == 0 then Result.Ok (q ^ 5) else Result.Error 3

// 20 (reference)
def imp_result :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in xs do
        if (v & 1) != 0 then total = total - 1
        else
            let w = v + 2
            if (w & 6) == 0 then total = total - 2
            else
                let q = w * 3 + 1
                if (q & 8) != 0 then total = total - 3 else total = total + (q ^ 5)
    total

// 21: Result.bind chain, errors folded in with match
def fp_result_bind :: ref [i64] -> i64 = \xs ->
    Array.fold (\acc v ->
        match check1 v |> Result.bind check2 |> Result.bind check3 with
        | Result.Ok r -> acc + r
        | Result.Error e -> acc - e) 0 xs

// 22: Result computation expression
def validate :: own i64 -> Result<i64, i64> = \v ->
    let! w = check1 v
    let! q = check2 w
    let! r = check3 q
    return r
def fp_result_ce :: ref [i64] -> i64 = \xs ->
    Array.fold (\acc v ->
        match validate v with
        | Result.Ok r -> acc + r
        | Result.Error e -> acc - e) 0 xs

// 23: map to an array of Result, then fold (materialized)
def fp_result_array :: ref [i64] -> i64 = \xs ->
    Array.map validate xs |> Array.fold (\acc r ->
        match r with
        | Result.Ok v -> acc + v
        | Result.Error e -> acc - e) 0

// ---- D: build an output by pushing: ys = [v * 3 + 1 | v even] ----
def checksum :: ref [i64] -> i64 = \ys -> if ys.length == 0 then 0 else ys[ys.length / 2] + ys.length

// 30 (reference): Vec.push in a loop
def imp_push :: ref [i64] -> i64 = \xs ->
    let mut out: Vec<i64> = Vec.empty()
    for v in xs do
        if (v & 1) == 0 then Vec.push (v * 3 + 1) out
    let arr = Vec.to_array out
    checksum (ref arr)

// 31: fold with Vec.push_owned (the vector is threaded by value)
def fp_push_owned :: ref [i64] -> i64 = \xs ->
    let out = Array.fold (\acc v -> if (v & 1) == 0 then Vec.push_owned (v * 3 + 1) acc else acc) (Vec.empty()) xs
    let arr = Vec.to_array out
    checksum (ref arr)

// 32: fold with Array.append of a singleton (quadratic unless the buffer is reused)
def fp_append_fold :: ref [i64] -> i64 = \xs ->
    let seed: [i64] = []
    let arr = Array.fold (\acc v -> if (v & 1) == 0 then Array.append (ref acc) (ref [v * 3 + 1]) else acc) seed xs
    checksum (ref arr)

// 33: fold with List.cons, then List.rev, then to_array
def fp_cons_rev :: ref [i64] -> i64 = \xs ->
    let seed: [|i64|] = [||]
    let ls = Array.fold (\acc v -> if (v & 1) == 0 then List.cons (v * 3 + 1) acc else acc) seed xs
    let arr = List.to_array (List.rev ls)
    checksum (ref arr)

// ---- E: quicksort ----
// 40 (reference): in-place Lomuto quicksort of an owned copy
def rec qs_mut :: own i64 -> own i64 -> ref mut [i64..] -> unit = \lo hi a ->
    if lo < hi then
        let p = a[hi]
        let mut i = lo
        for j in lo ..< hi do
            if a[j] < p then
                Array.swap_in i j a
                i = i + 1
        Array.swap_in i hi a
        qs_mut lo (i - 1) a
        qs_mut (i + 1) hi a
def imp_qsort :: ref [i64] -> i64 = \xs ->
    let mut a = Array.copy xs
    qs_mut 0 (a.length - 1) (ref mut a[0..])
    checksum (ref a)

// 41: functional quicksort with filter and append
def rec qs_fp :: own [i64] -> [i64] = \xs ->
    if xs.length <= 1 then xs
    else
        let p = xs[xs.length - 1]
        let lows = Array.filter (\v -> v < p) (ref xs)
        let same = Array.filter (\v -> v == p) (ref xs)
        let highs = Array.filter (\v -> v > p) (ref xs)
        let left = qs_fp lows
        let right = qs_fp highs
        Array.append (ref (Array.append (ref left) (ref same))) (ref right)
def fp_qsort :: ref [i64] -> i64 = \xs ->
    let a = qs_fp (Array.copy xs)
    checksum (ref a)

def run :: own i64 -> ref [i64] -> ref [f64] -> i64 = \mode xs fs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_stats xs
    | 2 -> fp_three_passes xs
    | 3 -> fp_three_folds xs
    | 10 -> imp_fsum fs
    | 11 -> fp_fmap_sum fs
    | 12 -> fp_ffold fs
    | 15 -> imp_fdot fs
    | 16 -> fp_fdot_map2 fs
    | 20 -> imp_result xs
    | 21 -> fp_result_bind xs
    | 22 -> fp_result_ce xs
    | 23 -> fp_result_array xs
    | 30 -> imp_push xs
    | 31 -> fp_push_owned xs
    | 32 -> fp_append_fold xs
    | 33 -> fp_cons_rev xs
    | 40 -> imp_qsort xs
    | 41 -> fp_qsort xs
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let fs = new [f64](count, \i -> flt ((mix i) & 1023) * 0.5)
        let mut total = 0
        for _ in 0 ..< reps do total = total + run mode (ref xs) (ref fs)
        IO.puts total
        0
````

### 2.9 `fn2/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `callback` | `imp`（1） | `own-callback`（2）、`read-callback`（3）、`read-nocapture`（4）、`param-direct`（5）、`param-wrapped`（6）、`chosen`（7）、`strategy`（8） | 1,000,000 | 10 |
| `table` | `imp`（10） | `fold-capture`（11）、`own-capture`（12）、`read-capture`（13）、`let-capture`（14） | 100,000 | 10 |
| `state` | `imp-ref-mut`（20） | `fold`（21）、`loop`（22）、`rec`（23） | 1,000,000 | 5 |
| `state-inline` | `imp-inline`（25） | `fold-with`（24） | 1,000,000 | 5 |
| `state-result` | `imp-ref-mut`（30） | `result-rec`（31）、`result-fold`（32）、`maybe-rec`（33） | 1,000,000 | 5 |
| `reuse` | `direct`（40） | `guard`（41）、`helper`（42） | 200,000 | 2 |
| `pipe` | `imp`（50） | `direct-tail`（51）、`pipe-tail`（52） | 1,000,000 | 10 |

````text
// FP gap probe: callbacks the compiler does not resolve, states above 64 bytes, cell reuse. Usage: fn2 MODE N REPS.
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

// ---- group callback: total of ((v * k + 1) ^ 5) + 7, with k known only at run time
def imp :: own i64 -> ref [i64] -> i64 = \k xs ->
    let mut total = 0
    for v in xs do total = total + (((v * k + 1) ^ 5) + 7)
    total

def rec fold_own :: own (i64 -> i64 -> i64) -> own i64 -> own i64 -> ref [i64] -> i64 = \f acc i xs ->
    if i >= xs.length then acc else fold_own f (f acc xs[i]) (i + 1) xs

// the callback parameter has no `own`: the default read parameter
def rec fold_read :: (i64 -> i64 -> i64) -> own i64 -> own i64 -> ref [i64] -> i64 = \f acc i xs ->
    if i >= xs.length then acc else fold_read f (f acc xs[i]) (i + 1) xs

// 2: recursive user fold, `own` callback
def fp_own_callback :: own i64 -> ref [i64] -> i64 = \k xs ->
    fold_own (\acc v -> acc + (((v * k + 1) ^ 5) + 7)) 0 0 xs

// 3: recursive user fold, default read callback, capturing lambda
def fp_read_callback :: own i64 -> ref [i64] -> i64 = \k xs ->
    fold_read (\acc v -> acc + (((v * k + 1) ^ 5) + 7)) 0 0 xs

// 4: recursive user fold, default read callback, lambda without captures
def fp_read_nocapture :: ref [i64] -> i64 = \xs ->
    fold_read (\acc v -> acc + (((v * 3 + 1) ^ 5) + 7)) 0 0 xs

@inline(never)
def param_direct :: own (i64 -> i64 -> i64) -> ref [i64] -> i64 = \f xs -> Array.fold f 0 xs

@inline(never)
def param_wrapped :: own (i64 -> i64 -> i64) -> ref [i64] -> i64 = \f xs -> Array.fold (\acc v -> f acc v) 0 xs

// 5: a function value reaches Array.fold through a parameter of a function that is not inlined
def fp_param_direct :: own i64 -> ref [i64] -> i64 = \k xs ->
    param_direct (\acc v -> acc + (((v * k + 1) ^ 5) + 7)) xs

// 6: the same, called inside a lambda literal
def fp_param_wrapped :: own i64 -> ref [i64] -> i64 = \k xs ->
    param_wrapped (\acc v -> acc + (((v * k + 1) ^ 5) + 7)) xs

// 7: a closure chosen by a run-time condition
def fp_chosen :: own bool -> own i64 -> ref [i64] -> i64 = \c k xs ->
    let f: i64 -> i64 = if c then (\v -> ((v * k + 1) ^ 5) + 7) else (\v -> v * k)
    Array.fold (\acc v -> acc + f v) 0 xs

record Strategy { scale: i64 -> i64, shift: i64 -> i64 }

@inline(never)
def strategy :: ref Strategy -> ref [i64] -> i64 = \s xs ->
    Array.fold (\acc v -> acc + s.shift (s.scale v)) 0 xs

// 8: a record of closures passed to a function that is not inlined
def fp_strategy :: own i64 -> ref [i64] -> i64 = \k xs ->
    let s = Strategy { scale: \v -> v * k + 1, shift: \v -> (v ^ 5) + 7 }
    strategy (ref s) xs

def run :: own i64 -> own i64 -> ref [i64] -> i64 = \mode k xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp k xs
    | 2 -> fp_own_callback k xs
    | 3 -> fp_read_callback k xs
    | 4 -> fp_read_nocapture xs
    | 5 -> fp_param_direct k xs
    | 6 -> fp_param_wrapped k xs
    | 7 -> fp_chosen (k == 3) k xs
    | 8 -> fp_strategy k xs
    | _ -> -1

// ---- group table: total of table[v & 4095]; the lambdas capture an owned local that is used again.
// MODE 9 builds the table and runs no kernel: it is the setup of this group.
def imp_table :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    let mut total = 0
    for v in xs do total = total + table[v & 4095]
    total

def run_table :: own i64 -> own i64 -> ref [i64] -> i64 = \mode reps xs ->
    let table = new [i64](4096, \i -> mix (i + 17))
    let mut total = 0
    for _ in 0 ..< reps do
        let r = match mode with
            | 10 -> imp_table (ref table) xs
            | 11 -> Array.fold (\acc v -> acc + table[v & 4095]) 0 xs
            | 12 -> fold_own (\acc v -> acc + table[v & 4095]) 0 0 xs
            | 13 -> fold_read (\acc v -> acc + table[v & 4095]) 0 0 xs
            | 14 ->
                let f = \v -> table[v & 4095]
                Array.fold (\acc v -> acc + f v) 0 xs
            | _ -> 0
        total = total + r
    total + table.length

// ---- group state: a state of 104 bytes handed to a function that is not inlined
record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64>, n: i64 }

def new_big :: unit -> Big = \() -> Big { a: Vec.empty(), b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), n: 0 }

@inline(never)
def bump :: own i64 -> own Big -> Big = \v s -> { s with n = s.n + v }

@inline(never)
def bump_mut :: own i64 -> ref mut Big -> bool = \v s ->
    s.n = s.n + v
    true

// 20 (reference): ref mut
def imp_big :: ref [i64] -> i64 = \xs ->
    let mut s = new_big ()
    let mut ok = true
    for v in xs do ok = bump_mut v (ref mut s)
    if ok then s.n else -1

// 21: fold with an owned state
def fp_big_fold :: ref [i64] -> i64 = \xs ->
    let s = Array.fold (\s v -> bump v s) (new_big ()) xs
    s.n

// 22: for loop that reassigns the owned state
def fp_big_loop :: ref [i64] -> i64 = \xs ->
    let mut s = new_big ()
    for v in xs do s = bump v s
    s.n

def rec big_rec :: ref [i64] -> own i64 -> own Big -> Big = \xs i s ->
    if i >= xs.length then s else big_rec xs (i + 1) (bump xs[i] s)

// 23: self tail recursion with an owned state
def fp_big_rec :: ref [i64] -> i64 = \xs ->
    let s = big_rec xs 0 (new_big ())
    s.n

// 24: fold whose lambda updates the record itself
def fp_big_fold_with :: ref [i64] -> i64 = \xs ->
    let s = Array.fold (\s v -> { s with n = s.n + v }) (new_big ()) xs
    s.n

// 25 (fair reference for mode 24): the loop updates the field itself, without a call
def imp_big_inline :: ref [i64] -> i64 = \xs ->
    let mut s = new_big ()
    for v in xs do s.n = s.n + v
    s.n

@inline(never)
def step_mut :: own i64 -> ref mut Big -> bool = \v s ->
    if v == 1 then false
    else
        s.n = s.n + v
        true

@inline(never)
def step_res :: own i64 -> own Big -> Result<Big, string> = \v s ->
    if v == 1 then Result.Error "stop" else Result.Ok ({ s with n = s.n + v })

@inline(never)
def step_opt :: own i64 -> own Big -> Maybe<Big> = \v s ->
    if v == 1 then Maybe.None else Maybe.Some ({ s with n = s.n + v })

// 30 (reference): ref mut and a bool
def imp_res :: ref [i64] -> i64 = \xs ->
    let mut s = new_big ()
    let mut ok = true
    let mut i = 0
    while ok && i < xs.length do
        ok = step_mut xs[i] (ref mut s)
        i = i + 1
    if ok then s.n else -1

def rec res_rec :: ref [i64] -> own i64 -> own Big -> Result<Big, string> = \xs i s ->
    if i >= xs.length then Result.Ok s
    else
        match step_res xs[i] s with
        | Result.Error e -> Result.Error e
        | Result.Ok s2 -> res_rec xs (i + 1) s2

// 31: the state threaded through Result by recursion
def fp_res_rec :: ref [i64] -> i64 = \xs ->
    match res_rec xs 0 (new_big ()) with
    | Result.Error _ -> -1
    | Result.Ok s -> s.n

// 32: the state threaded through Result.bind in a fold
def fp_res_fold :: ref [i64] -> i64 = \xs ->
    match Array.fold (\acc v -> Result.bind (step_res v) acc) (Result.Ok (new_big ())) xs with
    | Result.Error _ -> -1
    | Result.Ok s -> s.n

def rec opt_rec :: ref [i64] -> own i64 -> own Big -> Maybe<Big> = \xs i s ->
    if i >= xs.length then Maybe.Some s
    else
        match step_opt xs[i] s with
        | Maybe.None -> Maybe.None
        | Maybe.Some s2 -> opt_rec xs (i + 1) s2

// 33: the state threaded through Maybe by recursion
def fp_opt_rec :: ref [i64] -> i64 = \xs ->
    match opt_rec xs 0 (new_big ()) with
    | Maybe.None -> -1
    | Maybe.Some s -> s.n

def run_state :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 20 -> imp_big xs
    | 21 -> fp_big_fold xs
    | 22 -> fp_big_loop xs
    | 23 -> fp_big_rec xs
    | 24 -> fp_big_fold_with xs
    | 25 -> imp_big_inline xs
    | 30 -> imp_res xs
    | 31 -> fp_res_rec xs
    | 32 -> fp_res_fold xs
    | 33 -> fp_opt_rec xs
    | _ -> -1

// ---- group reuse: binary search tree insert; keys are masked so that duplicates occur
union Tree = Leaf | Node of Tree * i64 * Tree

// 40 (reference among the recursive forms): every arm rebuilds the node, so the cell is reused
def rec ins_direct :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> Node (Leaf, k, Leaf)
    | Node (l, v, r) ->
        if k < v then Node (ins_direct k l, v, r)
        elif k > v then Node (l, v, ins_direct k r)
        else Node (l, v, r)

// 41: a guard arm returns the scrutinee whole
def rec ins_guard :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> Node (Leaf, k, Leaf)
    | Node (_, v, _) when v == k -> t
    | Node (l, v, r) -> if k < v then Node (ins_guard k l, v, r) else Node (l, v, ins_guard k r)

def mk :: own Tree -> own i64 -> own Tree -> Tree = \l v r -> Node (l, v, r)

// 42: the node is built by a helper
def rec ins_helper :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> mk Leaf k Leaf
    | Node (l, v, r) ->
        if k < v then mk (ins_helper k l) v r
        elif k > v then mk l v (ins_helper k r)
        else mk l v r

def rec tree_sum :: ref Tree -> i64 = \t ->
    match t with
    | Leaf -> 0
    | Node (l, v, r) -> tree_sum (ref l) + v + tree_sum (ref r)

def run_tree :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 40 ->
        let t = Array.fold (\t v -> ins_direct (v & 1048575) t) Leaf xs
        tree_sum (ref t)
    | 41 ->
        let t = Array.fold (\t v -> ins_guard (v & 1048575) t) Leaf xs
        tree_sum (ref t)
    | 42 ->
        let t = Array.fold (\t v -> ins_helper (v & 1048575) t) Leaf xs
        tree_sum (ref t)
    | _ -> -1

// ---- group pipe: a self tail call written with the pipeline operator
def imp_sum :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in xs do total = total + v
    total

def rec sum_direct :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc else sum_direct xs (i + 1) (acc + xs[i])

def rec sum_pipe :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc else (acc + xs[i]) |> sum_pipe xs (i + 1)

def run_pipe :: own i64 -> ref [i64] -> i64 = \mode xs ->
    match mode with
    | 50 -> imp_sum xs
    | 51 -> sum_direct xs 0 0
    | 52 -> sum_pipe xs 0 0
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let k = args.length
        let xs = new [i64](count, \i -> mix i)
        let mut total = 0
        if mode >= 9 && mode < 20 then total = run_table mode reps (ref xs)
        elif mode >= 20 && mode < 40 then
            for _ in 0 ..< reps do total = total + run_state mode (ref xs)
        elif mode >= 40 && mode < 50 then
            for _ in 0 ..< reps do total = total + run_tree mode (ref xs)
        elif mode >= 50 then
            for _ in 0 ..< reps do total = total + run_pipe mode (ref xs)
        else
            for _ in 0 ..< reps do total = total + run mode k (ref xs)
        IO.puts total
        0
````

### 2.10 `fuse/Main.tz`

| グループ | 基準（MODE） | 関数型バリアント（MODE） | N | REPS |
| --- | --- | --- | ---: | ---: |
| `fuse-table` | `imp`（1） | `map-fold-table`（2） | 1,000,000 | 10 |
| `fuse-for` | `imp`（10） | `for-call`（11）、`acc-first`（12）、`let-first`（13） | 1,000,000 | 10 |
| `fuse-len` | `imp`（20） | `filter-len`（21）、`count`（22）、`iter-count`（23） | 1,000,000 | 10 |
| `fuse-array` | `imp-vec-push`（30） | `map-filter`（31）、`filter-map`（32） | 1,000,000 | 5 |
| `fuse-three` | `imp`（35） | `three-maps`（36） | 1,000,000 | 5 |
| `fuse-init` | `imp`（40） | `init-sum`（41）、`new-sum`（42） | 1,000,000 | 10 |
| `fuse-prefix` | `imp`（50） | `map-take`（51）、`take-map`（52）、`iter-take`（53） | 10,000 | 100,000 |
| `fuse-pick` | `imp`（55） | `map-index`（56） | 10,000 | 100,000 |
| `fuse-build` | `imp`（60） | `iter-to-array`（61）、`map`（62） | 1,000,000 | 5 |

````text
// FP gap probe: pipelines that the fusion law does not fuse. Usage: fuse MODE N REPS (MODE 0 only builds the input).
def mix :: own i64 -> i64 = \i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407

def sum_of :: own [i64] -> i64 = \ys -> Array.sum (ref ys)

// ---- group fuse-table: total of table[(v * 3 + 1) & 4095]
def imp_table :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    let mut total = 0
    for v in xs do total = total + table[(v * 3 + 1) & 4095]
    total

// 2: the consumer callback indexes a table
def fp_table :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.fold (\acc v -> acc + table[v & 4095]) 0

// ---- group fuse-for: total of v * 3 + 1
def imp_total :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in xs do total = total + (v * 3 + 1)
    total

// 11: the for loop iterates over a call
def fp_for_call :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for y in Array.map (\v -> v * 3 + 1) xs do total = total + y
    total

// 12: the accumulator is declared before the mapped array
def fp_acc_first :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    let ys = Array.map (\v -> v * 3 + 1) xs
    for y in ys do total = total + y
    total

// 13: the mapped array is declared before the accumulator
def fp_let_first :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\v -> v * 3 + 1) xs
    let mut total = 0
    for y in ys do total = total + y
    total

// ---- group fuse-len: number of even elements
def imp_count :: ref [i64] -> i64 = \xs ->
    let mut count = 0
    for v in xs do
        if (v & 1) == 0 then count = count + 1
    count

// 21: filter, then the length
def fp_filter_len :: ref [i64] -> i64 = \xs -> xs |> Array.filter (\v -> (v & 1) == 0) |> Array.len

// 22: Array.count
def fp_count :: ref [i64] -> i64 = \xs -> Array.count (\v -> (v & 1) == 0) xs

// 23: Iter.count
def fp_iter_count :: ref [i64] -> i64 = \xs ->
    Iter.slice xs |> Iter.map (\(v: ref i64) -> deref v) |> Iter.filter (\v -> ((deref v) & 1) == 0) |> Iter.count

// ---- group fuse-array: the array of the y = v * 3 + 1 with (y & 2) == 0; the caller adds it up
@inline(never)
def imp_map_filter :: ref [i64] -> [i64] = \xs ->
    let mut out: Vec<i64> = Vec.empty()
    for v in xs do
        let y = v * 3 + 1
        if (y & 2) == 0 then Vec.push y out
    Vec.to_array out

// 31: map, then filter
@inline(never)
def fp_map_filter :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.filter (\y -> (y & 2) == 0)

// 32: filter, then map
@inline(never)
def fp_filter_map :: ref [i64] -> [i64] = \xs ->
    xs |> Array.filter (\v -> ((v * 3 + 1) & 2) == 0) |> Array.map (\v -> v * 3 + 1)

// ---- group fuse-three: the array of ((v * 3 + 1) ^ 5) + 7
@inline(never)
def imp_three :: ref [i64] -> [i64] = \xs ->
    let mut out: [i64] = Array.zero_create xs.length
    for i in 0 ..< xs.length do out[i] = ((xs[i] * 3 + 1) ^ 5) + 7
    out

// 36: three maps
@inline(never)
def fp_three :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 3) |> Array.map (\v -> (v + 1) ^ 5) |> Array.map (\v -> v + 7)

// ---- group fuse-init: total of (i * 3 + 1) ^ (i >> 3) for i < n
def imp_init :: own i64 -> i64 = \n ->
    let mut total = 0
    for i in 0 ..< n do total = total + ((i * 3 + 1) ^ (Bits.ushr i 3))
    total

// 41: Array.init, then sum
def fp_init :: own i64 -> i64 = \n -> Array.init n (\i -> (i * 3 + 1) ^ (Bits.ushr i 3)) |> Array.sum

// 42: array comprehension, then sum
def fp_new :: own i64 -> i64 = \n -> Array.sum (new [i64](n, \i -> (i * 3 + 1) ^ (Bits.ushr i 3)))

// ---- group fuse-prefix: total of v * 3 + 1 over the first `count` elements
def imp_prefix :: own i64 -> ref [i64] -> i64 = \count xs ->
    let mut total = 0
    for i in 0 ..< count do total = total + (xs[i] * 3 + 1)
    total

// 51: map, take, sum
def fp_map_take :: own i64 -> ref [i64] -> i64 = \count xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.take count |> Array.sum

// 52: take, map, sum
def fp_take_map :: own i64 -> ref [i64] -> i64 = \count xs ->
    xs |> Array.take count |> Array.map (\v -> v * 3 + 1) |> Array.sum

// 53: Iter.take
def fp_iter_take :: own i64 -> ref [i64] -> i64 = \count xs ->
    Iter.slice xs |> Iter.take count |> Iter.fold (\acc (v: ref i64) -> acc + ((deref v) * 3 + 1)) 0

// ---- group fuse-pick: v * 3 + 1 of one element near the end
def imp_pick :: own i64 -> ref [i64] -> i64 = \k xs -> xs[xs.length - 1 - k] * 3 + 1

// 56: map, then index
def fp_pick :: own i64 -> ref [i64] -> i64 = \k xs -> (Array.map (\v -> v * 3 + 1) xs)[xs.length - 1 - k]

// ---- group fuse-build: the array of v * 3 + 1
@inline(never)
def imp_build :: ref [i64] -> [i64] = \xs ->
    let mut out: [i64] = Array.zero_create xs.length
    for i in 0 ..< xs.length do out[i] = xs[i] * 3 + 1
    out

// 61: Iter.to_array
@inline(never)
def fp_iter_to_array :: ref [i64] -> [i64] = \xs ->
    Iter.slice xs |> Iter.map (\(v: ref i64) -> (deref v) * 3 + 1) |> Iter.to_array

// 62: Array.map
@inline(never)
def fp_map_build :: ref [i64] -> [i64] = \xs -> Array.map (\v -> v * 3 + 1) xs

def run :: own i64 -> own i64 -> ref [i64] -> ref [i64] -> i64 = \mode k table xs ->
    match mode with
    | 0 -> 0
    | 1 -> imp_table table xs
    | 2 -> fp_table table xs
    | 10 -> imp_total xs
    | 11 -> fp_for_call xs
    | 12 -> fp_acc_first xs
    | 13 -> fp_let_first xs
    | 20 -> imp_count xs
    | 21 -> fp_filter_len xs
    | 22 -> fp_count xs
    | 23 -> fp_iter_count xs
    | 30 -> sum_of (imp_map_filter xs)
    | 31 -> sum_of (fp_map_filter xs)
    | 32 -> sum_of (fp_filter_map xs)
    | 35 -> sum_of (imp_three xs)
    | 36 -> sum_of (fp_three xs)
    | 40 -> imp_init xs.length
    | 41 -> fp_init xs.length
    | 42 -> fp_new xs.length
    | 50 -> imp_prefix (5 + k) xs
    | 51 -> fp_map_take (5 + k) xs
    | 52 -> fp_take_map (5 + k) xs
    | 53 -> fp_iter_take (5 + k) xs
    | 55 -> imp_pick k xs
    | 56 -> fp_pick k xs
    | 60 -> sum_of (imp_build xs)
    | 61 -> sum_of (fp_iter_to_array xs)
    | 62 -> sum_of (fp_map_build xs)
    | _ -> -1

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let m: Maybe<i64> = Parse.parse (ref args[0])
        let n: Maybe<i64> = Parse.parse (ref args[1])
        let r: Maybe<i64> = Parse.parse (ref args[2])
        let mode = Maybe.get m
        let count = Maybe.get n
        let reps = Maybe.get r
        let xs = new [i64](count, \i -> mix i)
        let table = new [i64](4096, \i -> mix (i + 17))
        let mut total = 0
        for rep in 0 ..< reps do total = total + run mode (rep & 3) (ref table) (ref xs)
        IO.puts total
        0
````

## 3. 計測スクリプト

### 3.1 `gap-groups.mjs`

計測グループの定義テーブルである。`time-gap.mjs` と `profile-gap.mjs` が読み込む。`n` は要素数、`reps` は反復回数、`visitsPerN` は入力 1 要素あたりの参照要素数、`setup` は入力データの構築のみを行うモード番号である。

````js
// Group table of the FP gap probes, shared by profile-gap.mjs. n: elements, reps: repetitions of the kernel,
// visitsPerN: elements visited per element of input, setup: the mode that only builds the input (default 0).
export const GAP_GROUPS = [
  { program: "hof", group: "hof", ref: ["imp", 1], n: 1_000_000, reps: 10,
    variants: [["partial2", 2], ["compose5", 3], ["flip", 4], ["twice", 5], ["levels", 6], ["record-passed", 8], ["user-combinators", 9]] },
  { program: "hof", group: "hof-cps", ref: ["imp", 1], n: 100_000, reps: 10, variants: [["cps", 10]] },
  { program: "lists", group: "lists-owned", ref: ["imp-copy", 13], n: 1_000_000, reps: 5,
    variants: [["map-rec", 2], ["map-acc-rev", 3], ["sum-rec", 4]] },
  { program: "lists", group: "lists", ref: ["imp", 1], n: 1_000_000, reps: 5,
    variants: [["fold-back", 5], ["map-filter-sum", 6], ["choose-sum", 7], ["zip", 8], ["rev-fold", 9], ["indexed", 10], ["to-array", 11], ["item", 12]] },
  { program: "maps", group: "count", ref: ["imp-hash", 1], n: 1_000_000, reps: 2,
    variants: [["map-change", 2], ["map-get-insert", 3], ["hash-fold", 4], ["count-by", 5]] },
  { program: "maps", group: "histogram", ref: ["imp-write", 10], n: 100_000, reps: 2, variants: [["update-at", 11]] },
  { program: "maps", group: "distinct", ref: ["imp-hashset", 20], n: 1_000_000, reps: 2,
    variants: [["set-fold", 21], ["distinct", 22], ["sort-runs", 23]] },
  { program: "strings", group: "split", ref: ["imp-scan", 1], n: 200_000, reps: 5, variants: [["split", 2], ["split-ranges", 3]] },
  { program: "strings", group: "upper", ref: ["imp-scan", 10], n: 200_000, reps: 5,
    variants: [["chars-count", 11], ["chars-filter", 12], ["iter-chars", 13]] },
  { program: "strings", group: "concat", ref: ["imp-append", 20], n: 100_000, reps: 5, variants: [["fold-concat", 21], ["concat", 22]] },
  { program: "strings", group: "format", ref: ["imp-append", 30], n: 100_000, reps: 5, variants: [["format-join", 31]] },
  { program: "strings", group: "format-fold", ref: ["imp-append", 30], n: 20_000, reps: 2, variants: [["format-fold", 32]] },
  { program: "tree", group: "bst-sum", ref: ["imp-arena", 1], n: 200_000, reps: 2, variants: [["insert-sum", 2]] },
  { program: "tree", group: "bst-map", ref: ["imp-arena", 11], n: 200_000, reps: 2, variants: [["insert-map-sum", 3]] },
  { program: "tree", group: "bst-height", ref: ["imp-arena", 12], n: 200_000, reps: 2, variants: [["insert-height", 4]] },
  { program: "lazy", group: "range", ref: ["imp", 1], n: 1_000_000, reps: 10,
    variants: [["iter-range", 2], ["iter-unfold", 3], ["seq-unfold", 4], ["iter-step", 5]] },
  { program: "lazy", group: "take", ref: ["imp", 10], n: 1_000_000, reps: 10, visitsPerN: 0.5,
    variants: [["iter-enum-take", 11], ["iter-zip", 12], ["array-take", 13]] },
  { program: "lazy", group: "find", ref: ["imp", 20], n: 1_000_000, reps: 10, visitsPerN: 0.5,
    variants: [["map-find", 21], ["iter-any", 22], ["map-exists", 23]] },
  { program: "records", group: "move", ref: ["imp", 1], n: 1_000_000, reps: 5, variants: [["with", 2], ["two-maps", 3], ["owned", 4]] },
  { program: "records", group: "weighted", ref: ["imp", 10], n: 1_000_000, reps: 5,
    variants: [["filter-map-sum", 11], ["tuples", 12], ["sum-by", 13]] },
  { program: "records", group: "partition", ref: ["imp", 20], n: 1_000_000, reps: 5, variants: [["partition", 21]] },
  { program: "records", group: "pairwise", ref: ["imp", 30], n: 1_000_000, reps: 5, variants: [["pairwise", 31], ["windowed", 32]] },
  { program: "records", group: "flat", ref: ["imp", 40], n: 1_000_000, reps: 5, variants: [["collect", 41]] },
  { program: "records", group: "sort", ref: ["imp-sort-mut", 50], n: 200_000, reps: 2, variants: [["sort-by", 51], ["sort-with", 52]] },
  { program: "records", group: "rev-append", ref: ["imp", 60], n: 1_000_000, reps: 5, visitsPerN: 2, variants: [["rev-append", 61]] },
  { program: "multi", group: "stats3", ref: ["imp-one-pass", 1], n: 1_000_000, reps: 10, variants: [["three-passes", 2], ["three-folds", 3]] },
  { program: "multi", group: "fsum", ref: ["imp", 10], n: 1_000_000, reps: 10, variants: [["map-sum", 11], ["fold", 12]] },
  { program: "multi", group: "fdot", ref: ["imp", 15], n: 1_000_000, reps: 10, variants: [["map2-sum", 16]] },
  { program: "multi", group: "result", ref: ["imp", 20], n: 1_000_000, reps: 10, variants: [["bind", 21], ["ce", 22], ["array", 23]] },
  { program: "multi", group: "push", ref: ["imp-vec-push", 30], n: 1_000_000, reps: 5, variants: [["push-owned", 31], ["cons-rev", 33]] },
  { program: "multi", group: "push-append", ref: ["imp-vec-push", 30], n: 20_000, reps: 2, variants: [["append-fold", 32]] },
  { program: "multi", group: "qsort", ref: ["imp-in-place", 40], n: 200_000, reps: 2, variants: [["filter-append", 41]] },
  { program: "fn2", group: "callback", ref: ["imp", 1], n: 1_000_000, reps: 10,
    variants: [["own-callback", 2], ["read-callback", 3], ["read-nocapture", 4], ["param-direct", 5], ["param-wrapped", 6], ["chosen", 7], ["strategy", 8]] },
  { program: "fn2", group: "table", setup: 9, ref: ["imp", 10], n: 100_000, reps: 10,
    variants: [["fold-capture", 11], ["own-capture", 12], ["read-capture", 13], ["let-capture", 14]] },
  { program: "fn2", group: "state", ref: ["imp-ref-mut", 20], n: 1_000_000, reps: 5, variants: [["fold", 21], ["loop", 22], ["rec", 23]] },
  { program: "fn2", group: "state-inline", ref: ["imp-inline", 25], n: 1_000_000, reps: 5, variants: [["fold-with", 24]] },
  { program: "fn2", group: "state-result", ref: ["imp-ref-mut", 30], n: 1_000_000, reps: 5,
    variants: [["result-rec", 31], ["result-fold", 32], ["maybe-rec", 33]] },
  { program: "fn2", group: "reuse", ref: ["direct", 40], n: 200_000, reps: 2, variants: [["guard", 41], ["helper", 42]] },
  { program: "fn2", group: "pipe", ref: ["imp", 50], n: 1_000_000, reps: 10, variants: [["direct-tail", 51], ["pipe-tail", 52]] },
  { program: "fuse", group: "fuse-table", ref: ["imp", 1], n: 1_000_000, reps: 10, variants: [["map-fold-table", 2]] },
  { program: "fuse", group: "fuse-for", ref: ["imp", 10], n: 1_000_000, reps: 10, variants: [["for-call", 11], ["acc-first", 12], ["let-first", 13]] },
  { program: "fuse", group: "fuse-len", ref: ["imp", 20], n: 1_000_000, reps: 10, variants: [["filter-len", 21], ["count", 22], ["iter-count", 23]] },
  { program: "fuse", group: "fuse-array", ref: ["imp-vec-push", 30], n: 1_000_000, reps: 5, variants: [["map-filter", 31], ["filter-map", 32]] },
  { program: "fuse", group: "fuse-three", ref: ["imp", 35], n: 1_000_000, reps: 5, variants: [["three-maps", 36]] },
  { program: "fuse", group: "fuse-init", ref: ["imp", 40], n: 1_000_000, reps: 10, variants: [["init-sum", 41], ["new-sum", 42]] },
  { program: "fuse", group: "fuse-prefix", ref: ["imp", 50], n: 10_000, reps: 100_000, visitsPerN: 0.00065,
    variants: [["map-take", 51], ["take-map", 52], ["iter-take", 53]] },
  { program: "fuse", group: "fuse-pick", ref: ["imp", 55], n: 10_000, reps: 100_000, visitsPerN: 0.0001, variants: [["map-index", 56]] },
  { program: "fuse", group: "fuse-build", ref: ["imp", 60], n: 1_000_000, reps: 5, variants: [["iter-to-array", 61], ["map", 62]] },
];
````

### 3.2 `run-gap.mjs`

既定のビルド条件で実行命令数、解放回数（`--frees`）、最大 RSS を計測する。スクリプト内に独自のグループ定義を持ち、後から追加・分離したグループは含まない。`concat` と `format` の要素数は初回の 200,000 のままである（レポート本体の付録 A.5 参照）。

````js
// Scratch runner for the FP gap probes: paired imperative and functional formulations, like benchmarks/run-styles.mjs.
// For each group it measures MODE 0 (setup), the reference and every functional formulation, and records retired
// instructions minus MODE 0, user time minus MODE 0, peak RSS and (with --frees) non-null free calls per repetition.
// Usage: node run-gap.mjs COMPILER OUTDIR [--samples N] [--only GROUP,...] [--scale F] [--frees]
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildFreeProbe, countFrees, median, parseInstructions, parseTimeOutput } from "../../../benchmarks/metrics.mjs";

const here = dirname(fileURLToPath(import.meta.url));

// n: elements, reps: repetitions of the kernel, visits: elements visited per run for the per-element figure.
const GROUPS = [
  { program: "hof", group: "hof", ref: ["imp", 1], n: 1_000_000, reps: 10,
    variants: [["partial2", 2], ["compose5", 3], ["flip", 4], ["twice", 5], ["levels", 6], ["chosen", 7], ["record-passed", 8], ["user-combinators", 9]] },
  { program: "hof", group: "hof-cps", ref: ["imp", 1], n: 100_000, reps: 10, variants: [["cps", 10]] },
  { program: "lists", group: "lists", ref: ["imp", 1], n: 1_000_000, reps: 5,
    variants: [["map-rec", 2], ["map-acc-rev", 3], ["sum-rec", 4], ["fold-back", 5], ["map-filter-sum", 6], ["choose-sum", 7], ["zip", 8], ["rev-fold", 9], ["indexed", 10], ["to-array", 11], ["item", 12]] },
  { program: "maps", group: "count", ref: ["imp-hash", 1], n: 1_000_000, reps: 2,
    variants: [["map-change", 2], ["map-get-insert", 3], ["hash-fold", 4], ["count-by", 5]] },
  { program: "maps", group: "histogram", ref: ["imp-write", 10], n: 100_000, reps: 2, variants: [["update-at", 11]] },
  { program: "maps", group: "distinct", ref: ["imp-hashset", 20], n: 1_000_000, reps: 2,
    variants: [["set-fold", 21], ["distinct", 22], ["sort-runs", 23]] },
  { program: "strings", group: "split", ref: ["imp-scan", 1], n: 200_000, reps: 5, variants: [["split", 2], ["split-ranges", 3]] },
  { program: "strings", group: "upper", ref: ["imp-scan", 10], n: 200_000, reps: 5,
    variants: [["chars-count", 11], ["chars-filter", 12], ["iter-chars", 13]] },
  { program: "strings", group: "concat", ref: ["imp-append", 20], n: 200_000, reps: 5, variants: [["fold-concat", 21], ["concat", 22]] },
  { program: "strings", group: "format", ref: ["imp-append", 30], n: 200_000, reps: 5, variants: [["format-join", 31]] },
  { program: "strings", group: "format-fold", ref: ["imp-append", 30], n: 20_000, reps: 2, variants: [["format-fold", 32]] },
  { program: "tree", group: "bst-sum", ref: ["imp-arena", 1], n: 200_000, reps: 2, variants: [["insert-sum", 2]] },
  { program: "tree", group: "bst-map", ref: ["imp-arena", 11], n: 200_000, reps: 2, variants: [["insert-map-sum", 3]] },
  { program: "tree", group: "bst-height", ref: ["imp-arena", 12], n: 200_000, reps: 2, variants: [["insert-height", 4]] },
  { program: "lazy", group: "range", ref: ["imp", 1], n: 1_000_000, reps: 10,
    variants: [["iter-range", 2], ["iter-unfold", 3], ["seq-unfold", 4], ["iter-step", 5]] },
  { program: "lazy", group: "take", ref: ["imp", 10], n: 1_000_000, reps: 10, visitsPerN: 0.5,
    variants: [["iter-enum-take", 11], ["iter-zip", 12], ["array-take", 13]] },
  { program: "lazy", group: "find", ref: ["imp", 20], n: 1_000_000, reps: 10, visitsPerN: 0.5,
    variants: [["map-find", 21], ["iter-any", 22], ["map-exists", 23]] },
  { program: "records", group: "move", ref: ["imp", 1], n: 1_000_000, reps: 5, variants: [["with", 2], ["two-maps", 3], ["owned", 4]] },
  { program: "records", group: "weighted", ref: ["imp", 10], n: 1_000_000, reps: 5,
    variants: [["filter-map-sum", 11], ["tuples", 12], ["sum-by", 13]] },
  { program: "records", group: "partition", ref: ["imp", 20], n: 1_000_000, reps: 5, variants: [["partition", 21]] },
  { program: "records", group: "pairwise", ref: ["imp", 30], n: 1_000_000, reps: 5, variants: [["pairwise", 31], ["windowed", 32]] },
  { program: "records", group: "flat", ref: ["imp", 40], n: 1_000_000, reps: 5, variants: [["collect", 41]] },
  { program: "records", group: "sort", ref: ["imp-sort-mut", 50], n: 200_000, reps: 2, variants: [["sort-by", 51], ["sort-with", 52]] },
  { program: "records", group: "rev-append", ref: ["imp", 60], n: 1_000_000, reps: 5, visitsPerN: 2, variants: [["rev-append", 61]] },
  { program: "multi", group: "stats3", ref: ["imp-one-pass", 1], n: 1_000_000, reps: 10, variants: [["three-passes", 2], ["three-folds", 3]] },
  { program: "multi", group: "fsum", ref: ["imp", 10], n: 1_000_000, reps: 10, variants: [["map-sum", 11], ["fold", 12]] },
  { program: "multi", group: "fdot", ref: ["imp", 15], n: 1_000_000, reps: 10, variants: [["map2-sum", 16]] },
  { program: "multi", group: "result", ref: ["imp", 20], n: 1_000_000, reps: 10, variants: [["bind", 21], ["ce", 22], ["array", 23]] },
  { program: "multi", group: "push", ref: ["imp-vec-push", 30], n: 1_000_000, reps: 5, variants: [["push-owned", 31], ["cons-rev", 33]] },
  { program: "multi", group: "push-append", ref: ["imp-vec-push", 30], n: 20_000, reps: 2, variants: [["append-fold", 32]] },
  { program: "multi", group: "qsort", ref: ["imp-in-place", 40], n: 200_000, reps: 2, variants: [["filter-append", 41]] },
];

function parseArgs(argv) {
  const options = { compiler: resolve(argv[0]), out: resolve(argv[1]), samples: 3, only: [], scale: 1, frees: false };
  for (let i = 2; i < argv.length; ++i) {
    if (argv[i] === "--samples") options.samples = Number(argv[++i]);
    else if (argv[i] === "--only") options.only = argv[++i].split(",");
    else if (argv[i] === "--scale") options.scale = Number(argv[++i]);
    else if (argv[i] === "--frees") options.frees = true;
    else throw new Error(`unknown flag ${argv[i]}`);
  }
  return options;
}

function run(command, args, env = process.env) {
  const child = spawnSync(command, args, { encoding: "utf8", env, timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
  if (child.error) throw child.error;
  if (child.status !== 0) throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  return child;
}

function measure(executable, args, scratch) {
  const report = join(scratch, "time.txt");
  const child = spawnSync("/usr/bin/time", ["-l", "-o", report, executable, ...args], {
    encoding: "utf8", env: { ...process.env, LC_ALL: "C" }, timeout: 300_000, killSignal: "SIGKILL", maxBuffer: 64 * 1024 * 1024,
  });
  const timedOut = child.error?.code === "ETIMEDOUT";
  if (timedOut || child.status !== 0) {
    const firstLine = (child.stderr ?? "").split(/\r?\n/).map((line) => line.trim()).find(Boolean);
    return { completed: false, reason: timedOut ? "timeout" : firstLine ?? child.signal ?? `exit ${child.status}` };
  }
  const text = readFileSync(report, "utf8");
  const times = parseTimeOutput(text, "darwin");
  return { completed: true, stdout: child.stdout.trim(), instructions: parseInstructions(text, "darwin"), user_ms: times.user_ms, wall_ms: times.wall_ms, rss: times.peak_rss_bytes };
}

function sample(executable, args, samples, scratch) {
  const runs = [];
  for (let i = 0; i < samples; ++i) {
    const one = measure(executable, args, scratch);
    if (!one.completed) return one;
    runs.push(one);
  }
  return {
    completed: true,
    stdout: runs[0].stdout,
    instructions: median(runs.map((r) => r.instructions)),
    user_ms: median(runs.map((r) => r.user_ms)),
    rss: median(runs.map((r) => r.rss)),
    spread: Math.max(...runs.map((r) => r.instructions)) - Math.min(...runs.map((r) => r.instructions)),
  };
}

const options = parseArgs(process.argv.slice(2));
mkdirSync(options.out, { recursive: true });
const scratch = mkdtempSync(join(tmpdir(), "fp-gap-"));
const startLoad = loadavg();
try {
  const selected = options.only.length ? GROUPS.filter((g) => options.only.includes(g.group) || options.only.includes(g.program)) : GROUPS;
  const programs = [...new Set(selected.map((g) => g.program))];
  const binaries = new Map();
  const probe = options.frees ? buildFreeProbe(scratch) : null;
  for (const program of programs) {
    const output = join(scratch, program);
    run(options.compiler, ["build", join(here, program), "-O3", "--cpu", "generic", "--no-kg", "-o", output],
      { ...process.env, TSUZURI_CACHE_DIR: join(scratch, "cache") });
    binaries.set(program, output);
    if (probe) {
      const sysOutput = join(scratch, `${program}-system`);
      run(options.compiler, ["build", join(here, program), "-O3", "--cpu", "generic", "--no-kg", "--allocator", "system", "-o", sysOutput],
        { ...process.env, TSUZURI_CACHE_DIR: join(scratch, "cache-system") });
      binaries.set(`${program}:system`, sysOutput);
    }
  }
  const groups = [];
  for (const spec of selected) {
    const n = Math.max(1, Math.round(spec.n * options.scale));
    const visits = n * spec.reps * (spec.visitsPerN ?? 1);
    const executable = binaries.get(spec.program);
    const argsFor = (mode) => [String(mode), String(n), String(spec.reps)];
    const setup = sample(executable, argsFor(0), options.samples, scratch);
    if (!setup.completed) throw new Error(`${spec.group}: MODE 0 failed: ${setup.reason}`);
    const reference = sample(executable, argsFor(spec.ref[1]), options.samples, scratch);
    if (!reference.completed) throw new Error(`${spec.group}: reference failed: ${reference.reason}`);
    const refInstructions = reference.instructions - setup.instructions;
    const sysExecutable = probe ? binaries.get(`${spec.program}:system`) : null;
    const baseFrees = sysExecutable ? countFrees(probe, sysExecutable, argsFor(0)).nonnull : null;
    const entries = [];
    for (const [variant, mode] of [spec.ref, ...spec.variants]) {
      const measured = mode === spec.ref[1] ? reference : sample(executable, argsFor(mode), options.samples, scratch);
      if (!measured.completed) {
        entries.push({ variant, mode, status: measured.reason });
        continue;
      }
      const instructions = measured.instructions - setup.instructions;
      const entry = {
        variant, mode, status: measured.stdout === reference.stdout ? "ok" : `checksum mismatch (${measured.stdout} != ${reference.stdout})`,
        instructions, instructions_per_visit: instructions / visits, ratio: instructions / refInstructions,
        user_ms: measured.user_ms - setup.user_ms, peak_rss_mib: measured.rss / 1048576, spread: measured.spread,
      };
      if (sysExecutable) entry.frees_per_rep = (countFrees(probe, sysExecutable, argsFor(mode)).nonnull - baseFrees) / spec.reps;
      entries.push(entry);
    }
    groups.push({ program: spec.program, group: spec.group, n, reps: spec.reps, visits, setup_spread: setup.spread, reference: spec.ref[0], formulations: entries });
    console.error(`[gap] ${spec.group} done`);
  }
  const summary = {
    schema: 1, samples: options.samples, scale: options.scale,
    compiler_sha256: createHash("sha256").update(readFileSync(options.compiler)).digest("hex"),
    compiler_version: run(options.compiler, ["--version"]).stdout.split("\n")[0],
    load_start: startLoad, load_end: loadavg(), groups,
  };
  writeFileSync(join(options.out, "gap-summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
  const rows = [["グループ", "変種", "N", "命令/要素", "比", "user ms", "最大 RSS (MiB)", "解放/反復", "状態"], ["---", "---", "---:", "---:", "---:", "---:", "---:", "---:", "---"]];
  for (const group of groups) {
    for (const entry of group.formulations) {
      rows.push([group.group, `\`${entry.variant}\``, String(group.n),
        entry.instructions_per_visit === undefined ? "-" : entry.instructions_per_visit.toFixed(2),
        entry.ratio === undefined ? "-" : entry.ratio.toFixed(2),
        entry.user_ms === undefined ? "-" : String(entry.user_ms),
        entry.peak_rss_mib === undefined ? "-" : entry.peak_rss_mib.toFixed(1),
        entry.frees_per_rep === undefined ? "-" : String(Number(entry.frees_per_rep.toFixed(2))),
        entry.status]);
    }
  }
  console.log(rows.map((cells) => `| ${cells.join(" | ")} |`).join("\n"));
  console.log(`サンプル数: ${options.samples}、ロードアベレージ: ${startLoad.map((v) => v.toFixed(2)).join(" ")} → ${loadavg().map((v) => v.toFixed(2)).join(" ")}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
````

### 3.3 `time-gap.mjs`

実行時間を計測する。1 反復実行での出力チェックサムを基準実装と照合した上で、各試行 3 サンプルの中央値からセットアップ（5 サンプルの中央値）を差し引く（`docs/benchmarks.md` 記録の規約 4）。`--opt O0` を指定すると `-O0` でビルドし、要素数を 1/4 に縮小する。既存のスタイル比較ベンチマーク（`benchmarks/styles`）のグループも併せて計測する。

````js
// Scratch runner: wall time per visit for the paired style programs (benchmarks/styles) and the FP gap probes.
// For each variant it picks a repetition count that makes the kernel run for about TARGET_MS, runs it SAMPLES times,
// verifies checksum equality with the reference on a 1-repetition run, and keeps the median run minus the median setup
// run (docs/benchmarks.md rule 4). Usage: node time-gap.mjs COMPILER OUTDIR [--only NAME,...] [--opt O3|O0]
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { median } from "../../../benchmarks/metrics.mjs";
import { GROUPS as STYLE_GROUPS } from "../../../benchmarks/styles/cases.mjs";
import { GAP_GROUPS } from "./gap-groups.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../../..");
const TARGET_MS = 300;
const SAMPLES = 3;
const MAX_RUN_MS = 60_000;


function allGroups() {
  const groups = [];
  for (const spec of STYLE_GROUPS) {
    if (spec.program === "budget" || spec.program === "list-scaling") continue;
    groups.push({
      suite: "styles", dir: join(root, "benchmarks/styles", spec.program), program: spec.program, group: spec.group,
      ref: [spec.reference.variant, spec.reference.mode], n: 1_000_000,
      visitsPerN: spec.group === "bsearch" ? 0.2 : 1,
      variants: spec.formulations.map((f) => [f.variant, f.mode]),
    });
  }
  for (const spec of GAP_GROUPS) groups.push({ suite: "gap", dir: join(here, spec.program), ...spec });
  return groups;
}

function build(compiler, dir, output, opt, cache) {
  const child = spawnSync(compiler, ["build", dir, `-${opt}`, "--cpu", "generic", "--no-kg", "-o", output],
    { encoding: "utf8", env: { ...process.env, TSUZURI_CACHE_DIR: cache }, timeout: 600_000 });
  if (child.status !== 0) throw new Error(`build ${dir} failed:\n${child.stdout}${child.stderr}`);
}

// Wall time of one run in milliseconds, or a failure reason.
function wall(executable, args) {
  const start = process.hrtime.bigint();
  const child = spawnSync(executable, args, { encoding: "utf8", timeout: MAX_RUN_MS, killSignal: "SIGKILL", maxBuffer: 16 * 1024 * 1024 });
  const elapsed = Number(process.hrtime.bigint() - start) / 1e6;
  if (child.error?.code === "ETIMEDOUT") return { ok: false, reason: "timeout" };
  if (child.status !== 0) {
    const firstLine = (child.stderr ?? "").split(/\r?\n/).map((line) => line.trim()).find(Boolean);
    return { ok: false, reason: firstLine ?? child.signal ?? `exit ${child.status}` };
  }
  return { ok: true, ms: elapsed, stdout: child.stdout.trim() };
}

function medianSample(executable, args, samples) {
  const times = [];
  let stdout = "";
  for (let i = 0; i < samples; ++i) {
    const one = wall(executable, args);
    if (!one.ok) return one;
    times.push(one.ms);
    if (i === 0) stdout = one.stdout;
  }
  return { ok: true, ms: median(times), stdout };
}

// Kernel time per repetition in milliseconds for one mode.
function timePerRep(executable, mode, n, setupMs) {
  let reps = 1;
  let kernel = 0;
  let rep1Stdout = null;
  for (;;) {
    const one = wall(executable, [String(mode), String(n), String(reps)]);
    if (!one.ok) return one;
    if (reps === 1) rep1Stdout = one.stdout;
    kernel = one.ms - setupMs;
    if (kernel >= 40 || reps >= 1 << 22) break;
    reps *= 4;
  }
  const perRep = Math.max(kernel, 0.01) / reps;
  const chosen = Math.max(1, Math.min(1 << 24, Math.round(TARGET_MS / perRep)));
  const med = medianSample(executable, [String(mode), String(n), String(chosen)], SAMPLES);
  if (!med.ok) return med;
  return { ok: true, reps: chosen, msPerRep: Math.max(med.ms - setupMs, 0) / chosen, rep1Stdout };
}

const compiler = resolve(process.argv[2]);
const out = resolve(process.argv[3]);
const onlyAt = process.argv.indexOf("--only");
const only = onlyAt > 0 ? process.argv[onlyAt + 1].split(",") : [];
const optAt = process.argv.indexOf("--opt");
const opt = optAt > 0 ? process.argv[optAt + 1] : "O3";
mkdirSync(out, { recursive: true });
const scratch = mkdtempSync(join(tmpdir(), "fp-time-"));
const startLoad = loadavg();
try {
  const groups = allGroups().filter((g) => only.length === 0 || only.includes(g.group) || only.includes(g.program) || only.includes(g.suite));
  const binaries = new Map();
  for (const g of groups) {
    const key = `${g.suite}:${g.program}`;
    if (binaries.has(key)) continue;
    const output = join(scratch, `${g.suite}-${g.program}`);
    build(compiler, g.dir, output, opt, join(scratch, "cache"));
    binaries.set(key, output);
  }
  const results = [];
  for (const g of groups) {
    const executable = binaries.get(`${g.suite}:${g.program}`);
    const n = opt === "O0" ? Math.max(1, Math.round(g.n / 4)) : g.n;
    const setup = medianSample(executable, [String(g.setup ?? 0), String(n), "1"], 5);
    if (!setup.ok) throw new Error(`${g.group}: MODE 0 failed: ${setup.reason}`);
    const visits = n * (g.visitsPerN ?? 1);
    const entries = [];
    let refNs = null;
    let refStdout = null;
    for (const [variant, mode] of [g.ref, ...g.variants]) {
      const measured = timePerRep(executable, mode, n, setup.ms);
      if (!measured.ok) {
        entries.push({ variant, mode, status: measured.reason });
        continue;
      }
      if (refStdout === null) refStdout = measured.rep1Stdout;
      const status = measured.rep1Stdout === refStdout ? "ok" : `checksum mismatch (${measured.rep1Stdout} != ${refStdout})`;
      const ns = measured.msPerRep * 1e6 / visits;
      if (refNs === null) refNs = ns;
      entries.push({ variant, mode, status, reps: measured.reps, ns_per_visit: ns, ratio: ns / refNs });
    }
    results.push({ suite: g.suite, program: g.program, group: g.group, n, visits, setup_ms: setup.ms, reference: g.ref[0], formulations: entries });
    console.error(`[time] ${g.suite}/${g.group} done`);
  }
  const summary = {
    schema: 1, opt, target_ms: TARGET_MS, samples: SAMPLES,
    compiler_sha256: createHash("sha256").update(readFileSync(compiler)).digest("hex"),
    load_start: startLoad, load_end: loadavg(), groups: results,
  };
  writeFileSync(join(out, `time-summary-${opt}.json`), `${JSON.stringify(summary, null, 2)}\n`);
  for (const g of results) {
    for (const e of g.formulations) {
      console.log([g.suite, g.group, e.variant, e.status === "ok" ? e.ns_per_visit.toFixed(3) : "-", e.status === "ok" ? e.ratio.toFixed(2) : "-", e.status].join(" | "));
    }
  }
  console.log(`ロードアベレージ: ${startLoad.map((v) => v.toFixed(2)).join(" ")} → ${loadavg().map((v) => v.toFixed(2)).join(" ")}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
````

### 3.4 `profile-gap.mjs`

ビルド条件ごとの実行命令数を計測する。`--flags` にコンパイラフラグを、`--opt O0` に最適化レベルを渡す。同一の基準実装を追加フラグなしでビルドした命令数も併せて記録する。

````js
// Scratch runner: retired instructions per visit under one build profile (optimization level plus extra compiler flags),
// for the paired style programs (benchmarks/styles) and the FP gap probes. It measures the setup mode, the reference and
// every functional formulation, like run-gap.mjs, and adds the instructions of the reference built without the extra
// flags so that a profile can be compared with the plain build.
// Usage: node profile-gap.mjs COMPILER OUTDIR --label NAME [--flags "A B"] [--opt O3|O0] [--only NAME,...] [--samples N] [--frees]
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildFreeProbe, countFrees, median, parseInstructions, parseTimeOutput } from "../../../benchmarks/metrics.mjs";
import { GROUPS as STYLE_GROUPS, groupSizes } from "../../../benchmarks/styles/cases.mjs";
import { GAP_GROUPS } from "./gap-groups.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../../..");

function parseArgs(argv) {
  const options = { compiler: resolve(argv[0]), out: resolve(argv[1]), label: "plain", flags: [], opt: "O3", samples: 3, only: [], frees: false };
  for (let i = 2; i < argv.length; ++i) {
    if (argv[i] === "--label") options.label = argv[++i];
    else if (argv[i] === "--flags") options.flags = argv[++i].split(" ").filter(Boolean);
    else if (argv[i] === "--opt") options.opt = argv[++i];
    else if (argv[i] === "--samples") options.samples = Number(argv[++i]);
    else if (argv[i] === "--only") options.only = argv[++i].split(",");
    else if (argv[i] === "--frees") options.frees = true;
    else throw new Error(`unknown flag ${argv[i]}`);
  }
  return options;
}

function allGroups(opt) {
  const groups = [];
  for (const spec of STYLE_GROUPS) {
    if (spec.program === "budget" || spec.program === "list-scaling") continue;
    const [size] = groupSizes(spec.group, opt, false);
    groups.push({
      suite: "styles", dir: join(root, "benchmarks/styles", spec.program), program: spec.program, group: spec.group, setup: 0,
      ref: [spec.reference.variant, spec.reference.mode], n: size.n, reps: size.reps, visits: size.visits,
      variants: spec.formulations.map((f) => [f.variant, f.mode]),
    });
  }
  for (const spec of GAP_GROUPS) {
    // -O0 runs a quarter of the elements: the unoptimized kernels are several times slower.
    const n = opt === "O0" ? Math.max(1, Math.round(spec.n / 4)) : spec.n;
    groups.push({ suite: "gap", dir: join(here, spec.program), setup: 0, ...spec, n, visits: n * spec.reps * (spec.visitsPerN ?? 1) });
  }
  return groups;
}

function run(command, args, env = process.env) {
  const child = spawnSync(command, args, { encoding: "utf8", env, timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
  if (child.error) throw child.error;
  if (child.status !== 0) throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  return child;
}

function measure(executable, args, scratch) {
  const report = join(scratch, "time.txt");
  const child = spawnSync("/usr/bin/time", ["-l", "-o", report, executable, ...args], {
    encoding: "utf8", env: { ...process.env, LC_ALL: "C" }, timeout: 300_000, killSignal: "SIGKILL", maxBuffer: 64 * 1024 * 1024,
  });
  const timedOut = child.error?.code === "ETIMEDOUT";
  if (timedOut || child.status !== 0) {
    const firstLine = (child.stderr ?? "").split(/\r?\n/).map((line) => line.trim()).find(Boolean);
    return { completed: false, reason: timedOut ? "timeout" : firstLine ?? child.signal ?? `exit ${child.status}` };
  }
  const text = readFileSync(report, "utf8");
  const times = parseTimeOutput(text, "darwin");
  return { completed: true, stdout: child.stdout.trim(), instructions: parseInstructions(text, "darwin"), user_ms: times.user_ms, rss: times.peak_rss_bytes };
}

function sample(executable, args, samples, scratch) {
  const runs = [];
  for (let i = 0; i < samples; ++i) {
    const one = measure(executable, args, scratch);
    if (!one.completed) return one;
    runs.push(one);
  }
  return {
    completed: true, stdout: runs[0].stdout,
    instructions: median(runs.map((r) => r.instructions)),
    user_ms: median(runs.map((r) => r.user_ms)),
    rss: median(runs.map((r) => r.rss)),
  };
}

const options = parseArgs(process.argv.slice(2));
mkdirSync(options.out, { recursive: true });
const scratch = mkdtempSync(join(tmpdir(), "fp-profile-"));
const startLoad = loadavg();
try {
  const groups = allGroups(options.opt).filter((g) => options.only.length === 0
    || options.only.includes(g.group) || options.only.includes(g.program) || options.only.includes(g.suite));
  const probe = options.frees ? buildFreeProbe(scratch) : null;
  const binaries = new Map();
  const buildOne = (g, flags, tag) => {
    const key = `${g.suite}:${g.program}:${tag}`;
    if (!binaries.has(key)) {
      const output = join(scratch, `${g.suite}-${g.program}-${tag}`);
      run(options.compiler, ["build", g.dir, `-${options.opt}`, "--cpu", "generic", "--no-kg", ...flags, "-o", output],
        { ...process.env, TSUZURI_CACHE_DIR: join(scratch, `cache-${tag}`) });
      binaries.set(key, output);
    }
    return binaries.get(key);
  };
  const results = [];
  for (const g of groups) {
    const executable = buildOne(g, options.flags, "profile");
    const argsFor = (mode) => [String(mode), String(g.n), String(g.reps)];
    const setup = sample(executable, argsFor(g.setup), options.samples, scratch);
    const reference = setup.completed ? sample(executable, argsFor(g.ref[1]), options.samples, scratch) : setup;
    if (!reference.completed) {
      results.push({ suite: g.suite, program: g.program, group: g.group, n: g.n, reps: g.reps, visits: g.visits, reference: g.ref[0],
        failed: `${setup.completed ? "reference" : "setup"}: ${reference.reason}`, formulations: [] });
      console.error(`[profile ${options.label}] ${g.suite}/${g.group} failed: ${reference.reason}`);
      continue;
    }
    const refInstructions = reference.instructions - setup.instructions;
    // The same reference built without the extra flags: the cost of the profile for imperative code.
    let plainRef = null;
    if (options.flags.length > 0) {
      const plain = buildOne(g, [], "plain");
      const plainSetup = sample(plain, argsFor(g.setup), options.samples, scratch);
      const plainRun = sample(plain, argsFor(g.ref[1]), options.samples, scratch);
      if (plainSetup.completed && plainRun.completed) plainRef = plainRun.instructions - plainSetup.instructions;
    }
    let sysExecutable = null;
    let baseFrees = null;
    if (probe) {
      sysExecutable = buildOne(g, [...options.flags, "--allocator", "system"], "system");
      baseFrees = countFrees(probe, sysExecutable, argsFor(g.setup)).nonnull;
    }
    const entries = [];
    for (const [variant, mode] of [g.ref, ...g.variants]) {
      const measured = mode === g.ref[1] ? reference : sample(executable, argsFor(mode), options.samples, scratch);
      if (!measured.completed) {
        entries.push({ variant, mode, status: measured.reason });
        continue;
      }
      const instructions = measured.instructions - setup.instructions;
      const entry = {
        variant, mode, status: measured.stdout === reference.stdout ? "ok" : `checksum mismatch (${measured.stdout} != ${reference.stdout})`,
        instructions, instructions_per_visit: instructions / g.visits, ratio: instructions / refInstructions,
        ratio_to_plain_reference: plainRef === null ? null : instructions / plainRef,
        user_ms: measured.user_ms - setup.user_ms, peak_rss_mib: measured.rss / 1048576,
      };
      if (sysExecutable) entry.frees_per_rep = (countFrees(probe, sysExecutable, argsFor(mode)).nonnull - baseFrees) / g.reps;
      entries.push(entry);
    }
    results.push({ suite: g.suite, program: g.program, group: g.group, n: g.n, reps: g.reps, visits: g.visits, reference: g.ref[0], formulations: entries });
    console.error(`[profile ${options.label}] ${g.suite}/${g.group} done`);
  }
  const summary = {
    schema: 1, label: options.label, opt: options.opt, flags: options.flags, samples: options.samples,
    compiler_sha256: createHash("sha256").update(readFileSync(options.compiler)).digest("hex"),
    compiler_version: run(options.compiler, ["--version"]).stdout.split("\n")[0],
    load_start: startLoad, load_end: loadavg(), groups: results,
  };
  writeFileSync(join(options.out, `profile-${options.label}.json`), `${JSON.stringify(summary, null, 2)}\n`);
  for (const g of results) {
    for (const e of g.formulations) {
      console.log([g.suite, g.group, e.variant,
        e.status === "ok" ? e.instructions_per_visit.toFixed(2) : "-",
        e.status === "ok" ? e.ratio.toFixed(2) : "-",
        e.status === "ok" && e.ratio_to_plain_reference !== null ? e.ratio_to_plain_reference.toFixed(2) : "-",
        e.frees_per_rep === undefined ? "-" : String(Number(e.frees_per_rep.toFixed(2))),
        e.status].join(" | "));
    }
  }
  console.log(`サンプル数: ${options.samples}、ロードアベレージ: ${startLoad.map((v) => v.toFixed(2)).join(" ")} → ${loadavg().map((v) => v.toFixed(2)).join(" ")}`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
````

### 3.5 `merge.mjs`

独立した 3 試行の JSON を 1 つに統合して計測値と比の範囲を算出し、`docs/benchmarks.md` 記録の規約 4 に基づく判定を付与する。

````js
// Scratch: merges the three trials of every FP100 measurement into ranges and applies the rule of docs/benchmarks.md
// (a ratio is stated only when the ranges of the three trials do not overlap; otherwise the pair is 同等).
// Usage: node merge.mjs PERF_DIR OUT.json
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const perf = resolve(process.argv[2]);
const outPath = resolve(process.argv[3]);
const TRIALS = [1, 2, 3];

function load(path) {
  return existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : null;
}

// rows: Map key -> { suite, group, variant, reference, n, series: { name: [value per trial] }, status: { name: [status per trial] } }
const rows = new Map();
const order = [];

function row(suite, group, variant, reference, n) {
  const key = `${suite}|${group}|${variant}`;
  if (!rows.has(key)) {
    rows.set(key, { suite, group, variant, reference, n, isReference: variant === reference, series: {}, status: {}, extra: {} });
    order.push(key);
  }
  return rows.get(key);
}

function put(r, name, trial, value, status) {
  (r.series[name] ??= [])[trial - 1] = value ?? null;
  (r.status[name] ??= [])[trial - 1] = status ?? "ok";
}

for (const t of TRIALS) {
  const styles = load(join(perf, `FP100-styles-t${t}`, "styles-summary.json"));
  for (const g of styles?.groups ?? []) {
    const group = g.group === "list-scaling" ? `list-scaling@${g.n}` : g.group;
    for (const f of g.formulations) {
      const r = row("styles", group, f.variant, g.reference, g.n);
      const name = g.opt === "O3" ? "inst" : "inst_O0";
      put(r, name, t, f.instructions_per_visit, f.status);
      put(r, `${name}_ratio`, t, f.ratio, f.status);
      if (g.opt === "O3" && f.frees_per_rep !== undefined && f.frees_per_rep !== null) r.extra.frees = f.frees_per_rep;
      if (g.opt === "O3" && f.peak_rss_bytes) r.extra.rss_mib = f.peak_rss_bytes / 1048576;
    }
  }
  {
    const retired = new Set([
      "gap|hof|chosen",
      "gap|lists|map-rec",
      "gap|lists|map-acc-rev",
      "gap|lists|sum-rec",
      "gap|state|fold-with",
    ]);
    const gap = load(join(perf, `FP100-gap-t${t}`, "gap-summary.json"));
    for (const g of gap?.groups ?? []) {
      for (const f of g.formulations) {
        if (retired.has(`gap|${g.group}|${f.variant}`)) continue;
        const r = row("gap", g.group, f.variant, g.reference, g.n);
        put(r, "inst", t, f.instructions_per_visit, f.status);
        put(r, "inst_ratio", t, f.ratio, f.status);
        if (f.frees_per_rep !== undefined) r.extra.frees = f.frees_per_rep;
        if (f.peak_rss_mib !== undefined) r.extra.rss_mib = f.peak_rss_mib;
      }
    }
    for (const label of ["plain", "trapinfo", "debug", "O0", "ltofull", "ltothin"]) {
      const profile = load(join(perf, `FP100-profile-t${t}`, `profile-${label}.json`));
      for (const g of profile?.groups ?? []) {
        if (g.failed) {
          const r = row(g.suite, g.group, g.reference, g.reference, g.n);
          put(r, `inst_${label}`, t, null, g.failed);
          continue;
        }
        for (const f of g.formulations) {
          if (retired.has(`${g.suite}|${g.group}|${f.variant}`)) continue;
          const r = row(g.suite, g.group, f.variant, g.reference, g.n);
          // The plain profile of the new probes is their -O3 measurement; the O0 profile of the gap suite matches styles' inst_O0.
          const name = label === "plain" ? "inst" : label === "O0" ? "inst_O0" : `inst_${label}`;
          put(r, name, t, f.instructions_per_visit, f.status);
          put(r, `${name}_ratio`, t, f.ratio, f.status);
          if (f.ratio_to_plain_reference !== null && f.ratio_to_plain_reference !== undefined) put(r, `${name}_vs_plain`, t, f.ratio_to_plain_reference, f.status);
          if (label === "plain" && f.frees_per_rep !== undefined) r.extra.frees = f.frees_per_rep;
          if (label === "plain" && f.peak_rss_mib !== undefined) r.extra.rss_mib = f.peak_rss_mib;
        }
      }
    }
  }
  for (const dir of [`FP100-timemed-t${t}`]) {
    for (const opt of ["O3", "O0"]) {
      const time = load(join(perf, dir, `time-summary-${opt}.json`));
      for (const g of time?.groups ?? []) {
        for (const f of g.formulations) {
          const r = row(g.suite, g.group, f.variant, g.reference, g.n);
          const name = opt === "O3" ? "ns" : "ns_O0";
          put(r, name, t, f.ns_per_visit, f.status);
          put(r, `${name}_ratio`, t, f.ratio, f.status);
        }
      }
    }
  }
}

// Overlay the re-measured string groups (FP100-strfix) and review-corrected groups (FP100-revfix: hof, lists, lists-owned, state, state-inline).
for (const prefix of ["FP100-strfix", "FP100-revfix"]) {
  for (const t of TRIALS) {
    for (const label of ["plain", "trapinfo", "debug", "O0", "ltofull", "ltothin"]) {
      const profile = load(join(perf, `${prefix}-t${t}`, `profile-${label}.json`));
      for (const g of profile?.groups ?? []) {
        if (g.failed) throw new Error(`${prefix} ${label} t${t} ${g.group}: ${g.failed}`);
        for (const f of g.formulations) {
          const r = row(g.suite, g.group, f.variant, g.reference, g.n);
          const name = label === "plain" ? "inst" : label === "O0" ? "inst_O0" : `inst_${label}`;
          if (label === "plain") r.n = g.n;
          put(r, name, t, f.instructions_per_visit, f.status);
          put(r, `${name}_ratio`, t, f.ratio, f.status);
          if (f.ratio_to_plain_reference !== null && f.ratio_to_plain_reference !== undefined) put(r, `${name}_vs_plain`, t, f.ratio_to_plain_reference, f.status);
          if (label === "plain" && f.frees_per_rep !== undefined) r.extra.frees = f.frees_per_rep;
          if (label === "plain" && f.peak_rss_mib !== undefined) r.extra.rss_mib = f.peak_rss_mib;
        }
      }
    }
  }
}

function range(values) {
  const present = (values ?? []).filter((v) => v !== null && v !== undefined && Number.isFinite(v));
  if (present.length === 0) return null;
  return { min: Math.min(...present), max: Math.max(...present), trials: present.length };
}

function statusOf(list) {
  const bad = (list ?? []).filter((s) => s && s !== "ok");
  return bad.length ? [...new Set(bad)].join(" / ") : "ok";
}

const merged = [];
for (const key of order) {
  const r = rows.get(key);
  const ref = rows.get(`${r.suite}|${r.group}|${r.reference}`);
  const entry = { suite: r.suite, group: r.group, variant: r.variant, reference: r.reference, is_reference: r.isReference, n: r.n, ...r.extra, metrics: {} };
  for (const base of ["inst", "inst_O0", "inst_trapinfo", "inst_debug", "inst_ltofull", "inst_ltothin", "ns", "ns_O0"]) {
    const mine = range(r.series[base]);
    const status = statusOf(r.status[base]);
    if (!mine && status === "ok") continue;
    const refRange = ref ? range(ref.series[base]) : null;
    const ratio = range(r.series[`${base}_ratio`]);
    // Rule 4: a ratio only when the ranges of the three trials do not overlap.
    const overlap = mine && refRange ? !(mine.min > refRange.max || mine.max < refRange.min) : null;
    entry.metrics[base] = {
      status, value: mine, ratio,
      verdict: r.isReference ? "基準" : status !== "ok" && !mine ? status : overlap === null ? "-" : overlap ? "同等" : "差あり",
      vs_plain: range(r.series[`${base}_vs_plain`]),
    };
  }
  merged.push(entry);
}
writeFileSync(outPath, `${JSON.stringify(merged, null, 1)}\n`);
console.log(`${merged.length} rows -> ${outPath}`);
````

## 4. IR 調査用のプローブ

レポート本体の【IR 確認】は、第 2 章の計測プログラム、既存のスタイル比較ベンチマーク（`benchmarks/styles`）のプログラム、および本章の 39 個のプローブから出力した LLVM IR を精査した結果である。これら 39 個のプローブは実行時間の計測には使用していない（調査時は `target/scratch/fp-survey-closures/`、`target/scratch/fp-survey-recursion/`、`target/scratch/fp-survey-fusion/` に配置していた）。

LLVM IR は次のコマンドで出力する（`<dir>` は対象プローブを `Main.tz` として配置したディレクトリ）。

```sh
# フロントエンドが出力する最適化前 IR
target/release/tsuzuri build <dir> -O3 --emit llvm --no-cache -o out.ll
# Clang / LLVM の -O3 パス適用後の最適化済み IR
/usr/bin/clang -O3 -S -emit-llvm -Wno-override-module out.ll -o out.opt.ll
```

IR の精査には当初開発用ビルド（`target/debug/tsuzuri`）を使用し、計測用のリリースビルドが出力する IR との一致確認をレポート本体の 1.2 節に記載した（差異があった 1 件は GE16 による変更が反映された `fusion/p7` である）。

### 4.1 関数値とクロージャのプローブ

| プローブ | 対象パターン |
| --- | --- |
| `closures/P1` | 部分適用（`add k`）を `fold` のコールバック内で呼び出すパターン、利用者定義の高階関数へ渡すパターン、同一計算のラムダ式 |
| `closures/P2` | 関数を返す関数、条件式で選択した関数値、関数型引数をラムダ式でラップして `Array.fold` へ渡すパターンと直接渡すパターン |
| `closures/P3` | ファクトリ関数が返すクロージャ、関数値を保持するレコード、関数値の配列、関数型引数どうしの合成（`>>`） |
| `closures/P4` | 修飾子なしのコールバック引数と `own` 修飾付きのコールバック引数を持つ二分木の畳み込み、2 次元配列を走査する再帰からのコールバック呼び出し |
| `closures/P5` | 修飾子なしのコールバック引数を持つ自己末尾再帰、早期リターンを含む線形探索、配列をキャプチャするラムダ式、レコードと関数値をキャプチャするラムダ式 |
| `closures/P6` | 利用者定義の `fold` と `sum_by` を複数箇所から呼び出すパターン、外部変数をキャプチャするローカル再帰関数 |
| `closures/P7` | 本体サイズの大きい利用者定義 `fold` を 6 か所から呼び出すパターン |
| `closures/P8` | 多段の部分適用、関数を返す関数の戻り値へ連続して引数を適用するパターン、`flip`、`Array.map` へ渡す部分適用 |
| `closures/P9` | 関数合成（`triple >> inc`）を返す関数、ローカルで合成したポイントフリーのパイプライン |
| `closures/P10` | `own` 修飾付きのコールバック引数を持つ自己末尾再帰、行ごとにクロージャを生成する再帰とループ |
| `closures/P11` | 配列をキャプチャしたコールバックを渡す二分木の畳み込み、継続渡しスタイル（CPS）の再帰 |
| `closures/P12` | 同一の二分木畳み込み関数へ、ラムダ式とトップレベル関数を 2 種類ずつ渡すパターン |

#### `closures/P1`

````text
def add :: own i64 -> own i64 -> i64 = \a b -> a + b

def apply :: own (i64 -> i64) -> own i64 -> i64 = \f x -> f x

def sum_with :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs ->
    Array.fold (\acc v -> acc + f v) 0 xs

def p_partial :: own i64 -> ref [i64] -> i64 = \k xs ->
    let add3 = add k
    Array.fold (\acc v -> acc + add3 v) 0 xs

def p_passed :: own i64 -> ref [i64] -> i64 = \k xs -> sum_with (add k) xs

def p_capture :: own i64 -> ref [i64] -> i64 = \k xs ->
    let scale: i64 -> i64 = \v -> v * k
    Array.fold (\acc v -> acc + scale v) 0 xs

io def main :: unit -> i32 = \() ->
    let xs = new [i64](1000, \i -> i)
    let n = xs.length
    IO.puts (p_partial n (ref xs) + p_passed n (ref xs) + p_capture n (ref xs) + apply (add 1) 2)
    0
````

#### `closures/P2`

````text
def make_affine :: own i64 -> own i64 -> (i64 -> i64) = \a b -> \v -> v * a + b

@inline(never)
def returned :: own i64 -> own i64 -> ref [i64] -> i64 = \a b xs ->
    let f = make_affine a b
    Array.fold (\acc v -> acc + f v) 0 xs

@inline(never)
def chosen :: own bool -> own i64 -> ref [i64] -> i64 = \c a xs ->
    let f: i64 -> i64 = if c then (\v -> v + a) else (\v -> v * a)
    Array.fold (\acc v -> acc + f v) 0 xs

@inline(never)
def param_fn :: own (i64 -> i64 -> i64) -> ref [i64] -> i64 = \f xs ->
    Array.fold (\acc v -> f acc v) 0 xs

@inline(never)
def param_direct :: own (i64 -> i64 -> i64) -> ref [i64] -> i64 = \f xs ->
    Array.fold f 0 xs

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let xs = new [i64](n * 1000, \i -> i)
        let k = n + 1
        IO.puts (returned n k (ref xs) + chosen (n > 5) k (ref xs) + param_fn (\a b -> a + b * k) (ref xs) + param_direct (\a b -> a + b * k) (ref xs))
        0
````

#### `closures/P3`

````text
record Strategy { scale: i64 -> i64, shift: i64 -> i64 }

def make :: own i64 -> own i64 -> (i64 -> i64) = \a b ->
    let c = a * b + 1
    \v -> v * a + c

@inline(never)
def factory :: own i64 -> own i64 -> ref [i64] -> i64 = \a b xs ->
    let f = make a b
    Array.fold (\acc v -> acc + f v) 0 xs

@inline(never)
def strategy :: ref Strategy -> ref [i64] -> i64 = \s xs ->
    Array.fold (\acc v -> acc + s.shift (s.scale v)) 0 xs

@inline(never)
def fn_array :: ref [i64 -> i64] -> own i64 -> i64 = \fs x ->
    Array.fold (\acc f -> f acc) x fs

@inline(never)
def composed :: own (i64 -> i64) -> own (i64 -> i64) -> ref [i64] -> i64 = \f g xs ->
    let h = f >> g
    Array.fold (\acc v -> acc + h v) 0 xs

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let xs = new [i64](n * 1000, \i -> i)
        let k = n + 1
        let s1 = Strategy { scale: \v -> v * k, shift: \v -> v + n }
        let s2 = Strategy { scale: \v -> v + k, shift: \v -> v * n }
        let fs: [i64 -> i64] = [\v -> v + k, \v -> v * n, \v -> v - k * n]
        let r1 = factory n k (ref xs) + strategy (ref s1) (ref xs) + strategy (ref s2) (ref xs)
        let r2 = fn_array (ref fs) n + composed (\v -> v + k) (\v -> v * n) (ref xs) + composed (\v -> v - n) (\v -> v * k * n) (ref xs)
        IO.puts (r1 + r2)
        0
````

#### `closures/P4`

````text
union Tree = Leaf | Node of Tree * i64 * Tree

def rec build :: own i64 -> own i64 -> Tree = \lo hi ->
    if lo >= hi then Leaf
    else
        let mid = (lo + hi) / 2
        let l = build lo mid
        let r = build (mid + 1) hi
        Node (l, mid, r)

def rec tree_fold :: (i64 -> i64 -> i64) -> own i64 -> ref Tree -> i64 = \f acc t ->
    match t with
    | Leaf -> acc
    | Node (l, v, r) -> tree_fold f (f (tree_fold f acc (ref l)) v) (ref r)

def rec tree_fold_own :: own (i64 -> i64 -> i64) -> own i64 -> ref Tree -> i64 = \f acc t ->
    match t with
    | Leaf -> acc
    | Node (l, v, r) -> tree_fold_own f (f (tree_fold_own f acc (ref l)) v) (ref r)

def rec walk :: own (i64 -> i64) -> ref [[i64]] -> own i64 -> own i64 -> i64 = \f rows i acc ->
    if i >= rows.length then acc
    else walk f rows (i + 1) (acc + Array.fold (\a v -> a + f v) 0 rows[i])

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let k = n + 1
        let t = build 0 (n * 1000)
        let rows = new [[i64]](n * 10, \i -> new [i64](100, \j -> i + j))
        let a = tree_fold (\acc v -> acc + v * k) 0 (ref t) + tree_fold (\acc v -> acc ^ (v + n)) 0 (ref t)
        let b = tree_fold_own (\acc v -> acc + v * k) 0 (ref t) + tree_fold_own (\acc v -> acc ^ (v + n)) 0 (ref t)
        let c = walk (\v -> v * k) (ref rows) 0 0 + walk (\v -> v + n) (ref rows) 0 0
        IO.puts (a + b + c)
        0
````

#### `closures/P5`

````text
record Cfg { offset: i64, scale: i64, a: i64, b: i64, c: i64, d: i64 }

def rec fold_b :: (i64 -> i64 -> i64) -> own i64 -> own i64 -> ref [i64] -> i64 = \f acc i xs ->
    if i >= xs.length then acc else fold_b f (f acc xs[i]) (i + 1) xs

def find_first :: own (i64 -> bool) -> ref [i64] -> i64 = \p xs ->
    for v in xs do
        if p v then return v
    -1

@inline(never)
def cap_array :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    let t = Array.map (\v -> v * 2) table
    let f = \i -> t[i & 7]
    let s = Array.fold (\acc v -> acc + f v) 0 xs
    s + t.length

@inline(never)
def cap_record :: own Cfg -> own (i64 -> i64) -> ref [i64] -> i64 = \cfg g xs ->
    let f = \v -> g v + cfg.offset
    Array.fold (\acc v -> acc + f v) 0 xs

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let k = n + 1
        let xs = new [i64](n * 1000, \i -> i)
        let cfg = Cfg { offset: n, scale: k, a: 1, b: 2, c: 3, d: 4 }
        let a = fold_b (\acc v -> acc + v * k) 0 0 (ref xs) + fold_b (\acc v -> acc ^ (v + n)) 0 0 (ref xs)
        let b = find_first (\v -> v > k) (ref xs) + find_first (\v -> v * n > 77) (ref xs)
        let c = cap_array (ref xs) (ref xs) + cap_record cfg (\v -> v * k) (ref xs) + cap_record cfg (\v -> v + k) (ref xs)
        IO.puts (a + b + c)
        0
````

#### `closures/P6`

````text
def my_fold :: own (i64 -> i64 -> i64) -> own i64 -> ref [i64] -> i64 = \f init xs ->
    let rec go = \i acc -> if i >= xs.length then acc else go (i + 1) (f acc xs[i])
    go 0 init

def my_sum_by :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs ->
    let rec go = \i acc -> if i >= xs.length then acc else go (i + 1) (acc + f xs[i])
    go 0 0

@inline(never)
def local_rec_capture :: own i64 -> ref [i64] -> i64 = \k xs ->
    let scale: i64 -> i64 = \v -> v * k
    let rec go = \i acc -> if i >= xs.length then acc else go (i + 1) (acc + scale xs[i])
    go 0 0

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let k = n + 1
        let xs = new [i64](n * 1000, \i -> i)
        let a = my_fold (\acc v -> acc + v * k) 0 (ref xs) + my_fold (\acc v -> acc ^ (v + n)) 0 (ref xs)
        let b = my_sum_by (\v -> v * k) (ref xs) + my_sum_by (\v -> v + n) (ref xs)
        IO.puts (a + b + local_rec_capture k (ref xs))
        0
````

#### `closures/P7`

````text
def my_fold2 :: own (i64 -> i64 -> i64) -> own i64 -> ref [i64] -> i64 = \f init xs ->
    let rec go = \i acc ->
        if i >= xs.length then acc
        else
            let v = xs[i]
            let a = (v ^ (Bits.ushr v 7)) * 31 + (v & 255)
            let b = (a ^ (Bits.ushr a 11)) * 17 + (a & 1023)
            let c = (b ^ (Bits.ushr b 13)) * 13 + (b & 4095)
            let d = (c ^ (Bits.ushr c 17)) * 11 + (c & 65535)
            let e = if (d & 1) == 0 then d * 3 + 1 else d / 2
            let g = if (e & 2) == 0 then e + a else e - b
            let h = if (g & 4) == 0 then g ^ c else g + d
            let p = if (h & 8) == 0 then h * 5 + a else h / 3 + b
            let q = if (p & 16) == 0 then p ^ (Bits.ushr p 3) else p + c * 7
            go (i + 1) (f acc q)
    go 0 init

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let k = n + 1
        let xs = new [i64](n * 1000, \i -> i)
        let a = my_fold2 (\acc v -> acc + v * k) 0 (ref xs) + my_fold2 (\acc v -> acc ^ (v + n)) 0 (ref xs)
        let b = my_fold2 (\acc v -> acc - v) 1 (ref xs) + my_fold2 (\acc v -> acc * 3 + v) 2 (ref xs)
        let c = my_fold2 (\acc v -> acc + (v & k)) 3 (ref xs) + my_fold2 (\acc v -> (acc ^ v) + n) 4 (ref xs)
        IO.puts (a + b + c)
        0
````

#### `closures/P8`

````text
def add3 :: own i64 -> own i64 -> own i64 -> i64 = \a b c -> a * b + c
def inc :: own i64 -> i64 = \v -> v + 1
def triple :: own i64 -> i64 = \v -> v * 3
def pick :: own bool -> (i64 -> i64) = \c -> if c then inc else triple
def flip :: own (i64 -> i64 -> i64) -> own i64 -> own i64 -> i64 = \f a b -> f b a
def sub :: own i64 -> own i64 -> i64 = \a b -> a - b

@inline(never)
def chain_partial :: own i64 -> ref [i64] -> i64 = \k xs ->
    let g = add3 k
    let h = g 2
    Array.fold (\acc v -> acc + h v) 0 xs

@inline(never)
def over_app :: own bool -> ref [i64] -> i64 = \c xs ->
    Array.fold (\acc v -> acc + pick c v) 0 xs

@inline(never)
def flipped :: ref [i64] -> i64 = \xs -> Array.fold (flip sub) 0 xs

@inline(never)
def mapped_partial :: own i64 -> ref [i64] -> i64 = \k xs ->
    xs |> Array.map (add3 k 2) |> Array.fold (\acc v -> acc + v) 0

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let xs = new [i64](n * 1000, \i -> i)
        IO.puts (chain_partial n (ref xs) + over_app (n > 3) (ref xs) + flipped (ref xs) + mapped_partial n (ref xs))
        0
````

#### `closures/P9`

````text
def is_even :: own i64 -> bool = \v -> (v & 1) == 0
def triple :: own i64 -> i64 = \v -> v * 3
def inc :: own i64 -> i64 = \v -> v + 1
def step :: unit -> (i64 -> i64) = \() -> triple >> inc
def sum_steps :: ref [i64] -> i64 = \xs -> Array.fold (\a v -> a + (step ()) v) 0 xs

@inline(never)
def use_pointfree :: ref [i64] -> i64 = \xs -> sum_steps xs

@inline(never)
def local_pointfree :: own i64 -> ref [i64] -> i64 = \k xs ->
    let total = Array.filter is_even >> Array.map (triple >> inc) >> Array.fold (\a v -> a + v * k) 0
    total xs

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let xs = new [i64](n * 1000, \i -> i)
        IO.puts (use_pointfree (ref xs) + local_pointfree n (ref xs))
        0
````

#### `closures/P10`

````text
def rec fold_own :: own (i64 -> i64 -> i64) -> own i64 -> own i64 -> ref [i64] -> i64 = \f acc i xs ->
    if i >= xs.length then acc else fold_own f (f acc xs[i]) (i + 1) xs

def rec sum_rows :: ref [[i64]] -> own i64 -> own i64 -> i64 = \rows i acc ->
    if i >= rows.length then acc
    else
        let w = i * 2 + 1
        let f: i64 -> i64 -> i64 = \a v -> a + v * w + i
        sum_rows rows (i + 1) (acc + fold_own f 0 0 rows[i])

@inline(never)
def sum_rows_loop :: ref [[i64]] -> i64 = \rows ->
    let mut acc = 0
    for i in 0 ..< rows.length do
        let w = i * 2 + 1
        let f: i64 -> i64 -> i64 = \a v -> a + v * w + i
        acc = acc + fold_own f 0 0 rows[i]
    acc

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let rows = new [[i64]](n * 10, \i -> new [i64](100, \j -> i + j))
        IO.puts (sum_rows (ref rows) 0 0 + sum_rows_loop (ref rows))
        0
````

#### `closures/P11`

````text
union Tree = Leaf | Node of Tree * i64 * Tree

def rec build :: own i64 -> own i64 -> Tree = \lo hi ->
    if lo >= hi then Leaf
    else
        let mid = (lo + hi) / 2
        let l = build lo mid
        let r = build (mid + 1) hi
        Node (l, mid, r)

def rec tree_fold :: (i64 -> i64 -> i64) -> own i64 -> ref Tree -> i64 = \f acc t ->
    match t with
    | Leaf -> acc
    | Node (l, v, r) -> tree_fold f (f (tree_fold f acc (ref l)) v) (ref r)

def rec sum_cps :: ref [i64] -> own i64 -> own (i64 -> i64) -> i64 = \xs i k ->
    if i >= xs.length then k 0
    else
        let v = xs[i]
        sum_cps xs (i + 1) (\r -> k (r + v))

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let t = build 0 (n * 1000)
        let table = new [i64](n * 64, \i -> i * 3)
        let xs = new [i64](n * 1000, \i -> i)
        let a = tree_fold (\acc v -> acc + table[v & 7]) 0 (ref t)
        let b = tree_fold (\acc v -> acc ^ (v + n)) 0 (ref t)
        let c = sum_cps (ref xs) 0 (\r -> r + n)
        IO.puts (a + b + c + table.length)
        0
````

#### `closures/P12`

````text
union Tree = Leaf | Node of Tree * i64 * Tree

def rec build :: own i64 -> own i64 -> Tree = \lo hi ->
    if lo >= hi then Leaf
    else
        let mid = (lo + hi) / 2
        let l = build lo mid
        let r = build (mid + 1) hi
        Node (l, mid, r)

def rec tree_fold :: (i64 -> i64 -> i64) -> own i64 -> ref Tree -> i64 = \f acc t ->
    match t with
    | Leaf -> acc
    | Node (l, v, r) -> tree_fold f (f (tree_fold f acc (ref l)) v) (ref r)

def add :: own i64 -> own i64 -> i64 = \a b -> a + b * 3

def xor :: own i64 -> own i64 -> i64 = \a b -> a ^ (b + 5)

io def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let t = build 0 (n * 1000)
        let f = \acc v -> acc + v * n
        let g = \acc v -> acc ^ (v + n)
        let a = tree_fold f 0 (ref t)
        let b = tree_fold g 0 (ref t)
        let c = tree_fold add 0 (ref t)
        let d = tree_fold xor 0 (ref t)
        IO.puts (a + b + c + d)
        0
````

### 4.2 再帰とデータ構造のプローブ

| プローブ | 対象パターン |
| --- | --- |
| `recursion/p1` | 末尾呼び出しの各パターン（アキュムレータ付きの自己末尾再帰、非末尾再帰、リストを構築する再帰、相互末尾再帰、継続渡し、ローカル再帰関数） |
| `recursion/p2` | 再帰的共用体による二分探索木（検索、合計、挿入、値変換）、`ref` で受け取ったリストのパターン分解 |
| `recursion/p3` | `benchmarks/styles/state/Main.tz` の各関数に `@inline(never)` を付与したもの（レコードとタプルのアキュムレータ、再帰パターン、相互末尾再帰の状態機械、16 分岐の `match`） |
| `recursion/p4` | `match` のコード生成、`Maybe` と `Result` の連鎖、多値（タプル）を返す関数 |
| `recursion/p5` | `benchmarks/handoff/Main.tz` と同一内容（所有状態を引数と戻り値タプルで受け渡す実装と、`ref mut` でインプレース更新する実装） |
| `recursion/p6` | ヒープ所有フィールドを含むイミュータブルな状態の受け渡し |
| `recursion/p7` | 64 バイト超の所有アキュムレータを持つ `fold`・ループ・自己末尾再帰 |
| `recursion/p8` | 非末尾再帰のスタックフレーム、再帰呼び出し後に残るデストラクタ解放、別関数への末尾呼び出し |
| `recursion/p9` | セル再利用が適用されない記述パターン |
| `recursion/p10` | 解放不要なレコード状態をインライン展開されない関数へ渡すパターン、多値（タプル）を返す関数 |
| `recursion/p11` | 末尾呼び出し保証（`musttail`）の適用対象外となる相互末尾再帰 |
| `recursion/p12` | 再帰版とループ版の二分探索（`benchmarks/styles/collections/Main.tz` から抽出したもの） |
| `recursion/p13` | 再帰的共用体に対するネストしたパターンマッチ |
| `recursion/p14` | 解放処理を要するペイロードを持つ `Result` の連鎖、条件付きムーブ（ドロップフラグ） |
| `recursion/p15` | 64 バイト超の所有状態を `Result` および `Maybe` に格納して受け渡すパターン |

#### `recursion/p1`

````text
// p1: tail-call shapes
@inline(never)
def rec sum_to :: own i64 -> own i64 -> i64 = \n acc ->
    if n == 0 then acc else sum_to (n - 1) (acc + n)

@inline(never)
def rec len_nontail :: own [|i64|] -> i64 = \xs ->
    match xs with
    | [||] -> 0
    | _ :: rest -> 1 + len_nontail rest

@inline(never)
def rec map_inc :: own [|i64|] -> [|i64|] = \xs ->
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (v + 1) (map_inc rest)

@inline(never)
def rec even :: own i64 -> bool = \n -> if n == 0 then true else odd (n - 1)
and odd :: own i64 -> bool = \n -> if n == 0 then false else even (n - 1)

@inline(never)
def rec cps_sum :: own i64 -> own (i64 -> i64) -> i64 = \n k ->
    if n == 0 then k 0 else cps_sum (n - 1) (\r -> k (r + n))

@inline(never)
def local_rec :: ref [i64] -> i64 = \xs ->
    let rec go = \i acc -> if i >= xs.length then acc else go (i + 1) (acc + xs[i])
    go 0 0

def main :: unit -> i32 = \() ->
    let xs = new [i64](1000, \i -> i)
    let ls = Array.to_list (ref xs)
    let ls2 = Array.to_list (ref xs)
    let m = map_inc ls2
    IO.puts (sum_to 1000 0 + len_nontail ls + m.length + (if even 10 then 1 else 0) + cps_sum 100 (\r -> r) + local_rec (ref xs))
    0
````

#### `recursion/p2`

````text
// p2: recursive union shapes
union Tree = Leaf | Node of Tree * i64 * Tree

@inline(never)
def rec member :: ref Tree -> own i64 -> bool = \t k ->
    match t with
    | Leaf -> false
    | Node (l, v, r) -> if k < v then member (ref l) k else if k > v then member (ref r) k else true

@inline(never)
def rec total :: ref Tree -> i64 = \t ->
    match t with
    | Leaf -> 0
    | Node (l, v, r) -> total (ref l) + v + total (ref r)

@inline(never)
def rec insert :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> Node (Leaf, k, Leaf)
    | Node (l, v, r) ->
        if k < v then Node (insert k l, v, r)
        else
            if k > v then Node (l, v, insert k r) else Node (l, v, r)

@inline(never)
def rec tmap :: own Tree -> Tree = \t ->
    match t with
    | Leaf -> Leaf
    | Node (l, v, r) -> Node (tmap l, v + 1, tmap r)

@inline(never)
def rec by_ref_pattern :: ref [|i64|] -> own i64 -> i64 = \xs acc ->
    match xs with
    | [||] -> acc
    | v :: rest -> by_ref_pattern (ref rest) (acc + v)

def main :: unit -> i32 = \() ->
    let mut t = Leaf
    for i in 0 ..< 100 do t = insert ((i * 37) % 101) t
    let t2 = tmap t
    let ls = [|1, 2, 3|]
    IO.puts (total (ref t2) + (if member (ref t2) 5 then 1 else 0) + by_ref_pattern (ref ls) 0)
    0
````

#### `recursion/p3`

`benchmarks/styles/state/Main.tz` の 14 個の関数（`imp_stats`、`fp_stats_record`、`fp_stats_with`、`fp_stats_tuple`、`imp_wide`、`fp_wide`、`fp_wide_rec`、`imp_sum`、`nontail`、`dc`、`imp_machine`、`st_a`、`imp_dispatch`、`dispatch_go`）の定義の直前に `@inline(never)` 属性を追加したものである。その他の行はすべて同一であるため、ここには再掲しない。

#### `recursion/p4`

````text
// p4: match lowering, Maybe/Result chains, multi-value returns
union Shape = Circle of f64 | Rect of f64 * f64 | Tri of f64 * f64 * f64 | Empty

@inline(never)
def area :: ref Shape -> f64 = \s ->
    match s with
    | Circle r -> 3.0 * r * r
    | Rect (w, h) -> w * h
    | Tri (a, b, c) -> a + b + c
    | Empty -> 0.0

@inline(never)
def step1 :: own i64 -> Maybe<i64> = \v -> if (v & 1) == 0 then Maybe.Some (v + 2) else Maybe.None
@inline(never)
def step2 :: own i64 -> Maybe<i64> = \w -> if (w & 6) != 0 then Maybe.Some (w * 3 + 1) else Maybe.None

@inline(never)
def chain :: own i64 -> i64 = \v -> step1 v |> Maybe.bind step2 |> Maybe.map (\x -> x + 1) |> Maybe.or 0

@inline(never)
def divmod :: own i64 -> own i64 -> (i64 * i64) = \a b -> (a + b, a - b)
@inline(never)
def three :: own i64 -> (i64 * i64 * i64) = \a -> (a, a + 1, a + 2)
@inline(never)
def five :: own i64 -> (i64 * i64 * i64 * i64 * i64) = \a -> (a, a + 1, a + 2, a + 3, a + 4)

@inline(never)
def safe_div :: own i64 -> own i64 -> Result<i64, string> = \a b ->
    if b == 0 then Result.Error "div by zero" else Result.Ok (a + b)

@inline(never)
def use_div :: own i64 -> own i64 -> i64 = \a b ->
    match safe_div a b with
    | Result.Ok v -> v
    | Result.Error _ -> -1

@inline(never)
def both :: own Maybe<i64> -> own Maybe<i64> -> i64 = \a b ->
    match (a, b) with
    | (Maybe.Some x, Maybe.Some y) -> x + y
    | (Maybe.Some x, Maybe.None) -> x
    | (Maybe.None, Maybe.Some y) -> y
    | (Maybe.None, Maybe.None) -> 0

def main :: unit -> i32 = \() ->
    let s = Rect (2.0, 3.0)
    let (q, r) = divmod 7 2
    let (a, b, c) = three 1
    let (d, e, f, g, h) = five 1
    IO.puts ((area (ref s)) as i64 + chain 4 + q + r + a + b + c + d + e + f + g + h + use_div 4 2 + both (step1 2) (step2 3))
    0
````

#### `recursion/p5`

`benchmarks/handoff/Main.tz` と同一の内容であるため、ここには再掲しない。

#### `recursion/p6`

````text
// p6: immutable state threading with owned fields
record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64>, n: i64 }
record Mid { a: Vec<i64>, b: Vec<i64>, n: i64 }

@inline(never)
def bump :: own Big -> Big = \s -> { s with n = s.n + 1 }

@inline(never)
def rebuild :: own Big -> Big = \s -> Big { a: s.a, b: s.b, c: s.c, d: s.d, n: s.n + 1 }

@inline(never)
def push_a :: own i64 -> own Big -> Big = \v s -> { s with a = Vec.push_owned v s.a }

@inline(never)
def swap_ab :: own Big -> Big = \s -> Big { a: s.b, b: s.a, c: s.c, d: s.d, n: s.n }

@inline(never)
def mid_bump :: own Mid -> Mid = \s -> { s with n = s.n + 1 }

@inline(never)
def mid_push :: own i64 -> own Mid -> Mid = \v s -> { s with a = Vec.push_owned v s.a; n = s.n + v }

@inline(never)
def fold_big :: ref [i64] -> own Big -> Big = \xs s0 -> Array.fold (\s v -> push_a v (bump s)) s0 xs

@inline(never)
def rec loop_mid :: own i64 -> own Mid -> Mid = \i s ->
    if i == 0 then s else loop_mid (i - 1) (mid_push i s)

def main :: unit -> i32 = \() ->
    let xs = new [i64](100, \i -> i)
    let s = Big { a: Vec.empty(), b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), n: 0 }
    let s2 = fold_big (ref xs) (swap_ab (rebuild s))
    let m = loop_mid 10 (mid_bump (Mid { a: Vec.empty(), b: Vec.empty(), n: 0 }))
    IO.puts (s2.n + Vec.len (ref s2.a) + m.n)
    0
````

#### `recursion/p7`

````text
// p7: which fold/loop shapes keep a >64 B owned accumulator in place
record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64>, n: i64 }

@inline(never)
def bump :: own Big -> Big = \s -> { s with n = s.n + 1 }
@inline(never)
def push_a :: own i64 -> own Big -> Big = \v s -> { s with a = Vec.push_owned v s.a }

@inline(never)
def fold_one :: ref [i64] -> own Big -> Big = \xs s0 -> Array.fold (\s v -> push_a v s) s0 xs

@inline(never)
def fold_two :: ref [i64] -> own Big -> Big = \xs s0 -> Array.fold (\s v -> push_a v (bump s)) s0 xs

@inline(never)
def loop_one :: ref [i64] -> own Big -> Big = \xs s0 ->
    let mut s = s0
    for v in xs do s = push_a v s
    s

@inline(never)
def rec rec_two :: ref [i64] -> own i64 -> own Big -> Big = \xs i s ->
    if i >= xs.length then s else rec_two xs (i + 1) (push_a xs[i] (bump s))

@inline(never)
def fold_with :: ref [i64] -> own Big -> Big = \xs s0 -> Array.fold (\s v -> { s with n = s.n + v }) s0 xs

def main :: unit -> i32 = \() ->
    let xs = new [i64](100, \i -> i)
    let s = Big { a: Vec.empty(), b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), n: 0 }
    let s2 = fold_with (ref xs) (rec_two (ref xs) 0 (loop_one (ref xs) (fold_two (ref xs) (fold_one (ref xs) s))))
    IO.puts (s2.n + Vec.len (ref s2.a))
    0
````

#### `recursion/p8`

````text
// p8: non-tail recursion frames, pending drops, tail calls to other functions
union Cmd = Push of string | Pop | Done

@inline(never)
def rec fib :: own i64 -> i64 = \n -> if n < 2 then n else fib (n - 1) + fib (n - 2)

@inline(never)
def consume :: own i64 -> i64 = \n -> n * 2 + 1

@inline(never)
def other_tail :: own Vec<i64> -> i64 = \v -> consume (Vec.len (ref v))

@inline(never)
def rec run :: own [|Cmd|] -> own i64 -> i64 = \cmds acc ->
    match cmds with
    | [||] -> acc
    | c :: rest ->
        match c with
        | Push s -> run rest (acc + s.length)
        | Pop -> run rest (acc - 1)
        | Done -> acc

@inline(never)
def rec depth :: own i64 -> own string -> i64 = \n label ->
    if n == 0 then label.length
    else
        let next = label + "x"
        1 + depth (n - 1) next

@inline(never)
def rec pipe_tail :: own i64 -> own i64 -> i64 = \n acc ->
    if n == 0 then acc else (acc + n) |> pipe_tail (n - 1)

def main :: unit -> i32 = \() ->
    let v = Vec.push_owned 1 (Vec.empty())
    let cmds = [|Push "ab", Pop, Push "c", Done|]
    IO.puts (fib 20 + other_tail v + run cmds 0 + depth 5 "a" + pipe_tail 10 0)
    0
````

#### `recursion/p9`

````text
// p9: cell reuse failure shapes
union L = Nil | Cons of i64 * L
union M = MNil | MCons of i64 * M
union Tree = Leaf | Node of Tree * i64 * Tree

@inline(never)
def rec lmap :: own L -> L = \xs ->
    match xs with
    | Nil -> Nil
    | Cons (h, t) -> Cons (h + 1, lmap t)

@inline(never)
def rec retype :: own L -> M = \xs ->
    match xs with
    | Nil -> MNil
    | Cons (h, t) -> MCons (h + 1, retype t)

def mk :: own Tree -> own i64 -> own Tree -> Tree = \l v r -> Node (l, v, r)

@inline(never)
def rec ins_helper :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> mk Leaf k Leaf
    | Node (l, v, r) -> if k < v then mk (ins_helper k l) v r else mk l v (ins_helper k r)

@inline(never)
def rec ins_guard :: own i64 -> own Tree -> Tree = \k t ->
    match t with
    | Leaf -> Node (Leaf, k, Leaf)
    | Node (_, v, _) when v == k -> t
    | Node (l, v, r) -> if k < v then Node (ins_guard k l, v, r) else Node (l, v, ins_guard k r)

@inline(never)
def rec lsum :: ref L -> own i64 -> i64 = \xs acc ->
    match xs with
    | Nil -> acc
    | Cons (h, t) -> lsum (ref t) (acc + h)

def main :: unit -> i32 = \() ->
    let xs = Cons (1, Cons (2, Nil))
    let ys = lmap xs
    let s = lsum (ref ys) 0
    let zs = retype ys
    let t = ins_guard 3 (ins_helper 2 (ins_helper 1 Leaf))
    let n = match zs with
        | MNil -> 0
        | MCons (h, _) -> h
    let m = match t with
        | Leaf -> 0
        | Node (_, v, _) -> v
    IO.puts (s + n + m)
    0
````

#### `recursion/p10`

````text
// p10: no-drop record state through non-inlined functions; multi-value returns
record Wide { lo: i64, hi: i64, sum: i64, evens: i64, odds: i64, last: i64, xor: i64 }
record Small { lo: i64, hi: i64, sum: i64, n: i64 }

@inline(never)
def step :: own Wide -> own i64 -> Wide = \s v -> { s with sum = s.sum + v; last = v }

@inline(never)
def small_step :: own Small -> own i64 -> Small = \s v -> { s with sum = s.sum + v }

@inline(never)
def rec go :: ref [i64] -> own i64 -> own Wide -> Wide = \xs i s ->
    if i >= xs.length then s else go xs (i + 1) (step s xs[i])

@inline(never)
def rec go_small :: ref [i64] -> own i64 -> own Small -> Small = \xs i s ->
    if i >= xs.length then s else go_small xs (i + 1) (small_step s xs[i])

@inline(never)
def five :: own i64 -> (i64 * i64 * i64 * i64 * i64) = \a -> (a, a + 1, a + 2, a + 3, a + 4)

@inline(never)
def find :: ref [i64] -> own i64 -> Maybe<(i64 * i64)> = \xs k ->
    if xs.length > 0 && xs[0] == k then Maybe.Some (k, xs.length) else Maybe.None

def main :: unit -> i32 = \() ->
    let xs = new [i64](100, \i -> i)
    let w = go (ref xs) 0 (Wide { lo: 0, hi: 0, sum: 0, evens: 0, odds: 0, last: 0, xor: 0 })
    let s = go_small (ref xs) 0 (Small { lo: 0, hi: 0, sum: 0, n: 0 })
    let (a, b, c, d, e) = five xs[3]
    let f = match find (ref xs) xs[0] with
        | Maybe.Some (p, q) -> p + q
        | Maybe.None -> 0
    IO.puts (w.sum + s.sum + a + b + c + d + e + f)
    0
````

#### `recursion/p11`

````text
// p11: mutual tail recursion outside the musttail guarantee
@inline(never)
def rec ta :: ref [i64] -> own i64 -> own i64 -> (i64 * i64) = \xs i acc ->
    if i >= xs.length then (acc, i)
    else
        if (xs[i] & 3) == 0 then tb xs (i + 1) (acc + xs[i]) else ta xs (i + 1) (acc + xs[i])
and tb :: ref [i64] -> own i64 -> own i64 -> (i64 * i64) = \xs i acc ->
    if i >= xs.length then (acc, i)
    else
        if (xs[i] & 3) == 1 then ta xs (i + 1) (acc ^ xs[i]) else tb xs (i + 1) (acc ^ xs[i])

@inline(never)
def rec da :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc
    else
        if (xs[i] & 3) == 0 then db xs (i + 1) (acc + xs[i]) 7 else da xs (i + 1) (acc + xs[i])
and db :: ref [i64] -> own i64 -> own i64 -> own i64 -> i64 = \xs i acc extra ->
    if i >= xs.length then acc + extra
    else
        if (xs[i] & 3) == 1 then da xs (i + 1) (acc ^ xs[i]) else db xs (i + 1) (acc ^ xs[i]) extra

@inline(never)
def rec va :: own i64 -> own Vec<i64> -> Vec<i64> = \n v ->
    if n == 0 then v else vb (n - 1) (Vec.push_owned n v)
and vb :: own i64 -> own Vec<i64> -> Vec<i64> = \n v ->
    if n == 0 then v else va (n - 1) (Vec.push_owned (n * 2) v)

def main :: unit -> i32 = \() ->
    let xs = new [i64](100, \i -> i * 7)
    let (a, b) = ta (ref xs) 0 0
    let v = va 10 (Vec.empty())
    IO.puts (a + b + da (ref xs) 0 0 + Vec.len (ref v))
    0
````

#### `recursion/p12`

````text
// p12: binary search by recursion vs loop (copy of benchmarks/styles/collections)
def imp_bsearch :: ref [i64] -> own i64 -> bool = \sorted key ->
    let mut lo = 0
    let mut hi = sorted.length
    while lo < hi do
        let mid = lo + (hi - lo) / 2
        if sorted[mid] < key then lo = mid + 1 else hi = mid
    lo < sorted.length && sorted[lo] == key

def rec bs_go :: ref [i64] -> own i64 -> own i64 -> own i64 -> bool = \sorted key lo hi ->
    if lo >= hi then lo < sorted.length && sorted[lo] == key
    else
        let mid = lo + (hi - lo) / 2
        if sorted[mid] < key then bs_go sorted key (mid + 1) hi else bs_go sorted key lo mid

def fp_bsearch :: ref [i64] -> own i64 -> bool = \sorted key -> bs_go sorted key 0 sorted.length

@inline(never)
def imp_probe :: ref [i64] -> i64 = \sorted ->
    let mut found = 0
    for i in 0 ..< 200000 do
        if imp_bsearch sorted (i * 7) then found = found + 1
    found

@inline(never)
def fp_probe :: ref [i64] -> i64 = \sorted ->
    Iter.range 0 200000 |> Iter.fold (\found i -> if fp_bsearch sorted (i * 7) then found + 1 else found) 0

def main :: unit -> i32 = \() ->
    let args_res = Env.args ()
    match args_res with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n: Maybe<i64> = Parse.parse (ref args[0])
        let count = Maybe.get n
        let sorted = new [i64](count, \i -> i * 3)
        IO.puts (imp_probe (ref sorted) + fp_probe (ref sorted))
        0
````

#### `recursion/p13`

````text
// p13: nested patterns over a recursive union
union Expr = Num of i64 | Add of Expr * Expr | Mul of Expr * Expr | Neg of Expr

@inline(never)
def rec simp :: own Expr -> Expr = \e ->
    match e with
    | Add (Num 0, x) -> simp x
    | Add (x, Num 0) -> simp x
    | Mul (Num 1, x) -> simp x
    | Mul (x, Num 1) -> simp x
    | Neg (Neg x) -> simp x
    | Add (a, b) -> Add (simp a, simp b)
    | Mul (a, b) -> Mul (simp a, simp b)
    | Neg a -> Neg (simp a)
    | Num n -> Num n

@inline(never)
def rec eval :: ref Expr -> i64 = \e ->
    match e with
    | Num n -> n
    | Add (a, b) -> eval (ref a) + eval (ref b)
    | Mul (a, b) -> eval (ref a) * eval (ref b)
    | Neg a -> 0 - eval (ref a)

@inline(never)
def rec count_zero_adds :: ref Expr -> i64 = \e ->
    match e with
    | Add (Num 0, x) -> 1 + count_zero_adds (ref x)
    | Add (x, Num 0) -> 1 + count_zero_adds (ref x)
    | Add (a, b) -> count_zero_adds (ref a) + count_zero_adds (ref b)
    | Mul (a, b) -> count_zero_adds (ref a) + count_zero_adds (ref b)
    | Neg a -> count_zero_adds (ref a)
    | Num _ -> 0

def main :: unit -> i32 = \() ->
    let e = Add (Num 0, Mul (Num 1, Neg (Neg (Add (Num 3, Num 0)))))
    let z = count_zero_adds (ref e)
    let s = simp e
    IO.puts (eval (ref s) + z)
    0
````

#### `recursion/p14`

````text
// p14: Result chains with a drop-needing payload, conditional moves (drop flags)
record Doc { title: string, body: Vec<i64>, n: i64 }

@inline(never)
def parse :: own i64 -> Result<Doc, string> = \n ->
    if n < 0 then Result.Error "neg" else Result.Ok (Doc { title: "t", body: Vec.empty(), n: n })

@inline(never)
def check :: own Doc -> Result<Doc, string> = \d ->
    if d.n > 100 then Result.Error "big" else Result.Ok d

@inline(never)
def grow :: own Doc -> Result<Doc, string> = \d -> Result.Ok ({ d with n = d.n + 1 })

@inline(never)
def pipeline :: own i64 -> Result<Doc, string> = \n ->
    parse n |> Result.bind check |> Result.bind grow

@inline(never)
def manual :: own i64 -> Result<Doc, string> = \n ->
    match parse n with
    | Result.Error e -> Result.Error e
    | Result.Ok d ->
        match check d with
        | Result.Error e -> Result.Error e
        | Result.Ok d2 -> grow d2

@inline(never)
def consume :: own Vec<i64> -> i64 = \v -> Vec.len (ref v)

@inline(never)
def cond_move :: own bool -> own Vec<i64> -> i64 = \c v ->
    if c then consume v else 7

@inline(never)
def find_first :: ref [i64] -> own i64 -> Maybe<Vec<i64>> = \xs k ->
    if xs.length > k then Maybe.Some (Vec.push_owned xs[k] (Vec.empty())) else Maybe.None

@inline(never)
def use_first :: ref [i64] -> i64 = \xs ->
    match find_first xs 3 with
    | Maybe.Some v -> consume v
    | Maybe.None -> 0

def main :: unit -> i32 = \() ->
    let xs = new [i64](10, \i -> i)
    let a = match pipeline 3 with
        | Result.Ok d -> d.n
        | Result.Error _ -> -1
    let b = match manual 4 with
        | Result.Ok d -> d.n
        | Result.Error _ -> -1
    IO.puts (a + b + cond_move true (Vec.empty()) + use_first (ref xs))
    0
````

#### `recursion/p15`

````text
// p15: threading a >64 B owned state through Result / Maybe
record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64>, n: i64 }

@inline(never)
def step :: own i64 -> own Big -> Result<Big, string> = \v s ->
    if v < 0 then Result.Error "neg" else Result.Ok ({ s with n = s.n + v })

@inline(never)
def step_opt :: own i64 -> own Big -> Maybe<Big> = \v s ->
    if v < 0 then Maybe.None else Maybe.Some ({ s with n = s.n + v })

@inline(never)
def step_imp :: own i64 -> ref mut Big -> bool = \v s ->
    if v < 0 then false
    else
        s.n = s.n + v
        true

@inline(never)
def rec run_rec :: ref [i64] -> own i64 -> own Big -> Result<Big, string> = \xs i s ->
    if i >= xs.length then Result.Ok s
    else
        match step xs[i] s with
        | Result.Error e -> Result.Error e
        | Result.Ok s2 -> run_rec xs (i + 1) s2

@inline(never)
def run_fold :: ref [i64] -> own Big -> Result<Big, string> = \xs s0 ->
    Array.fold (\acc v -> Result.bind (step v) acc) (Result.Ok s0) xs

@inline(never)
def rec run_opt :: ref [i64] -> own i64 -> own Big -> Maybe<Big> = \xs i s ->
    if i >= xs.length then Maybe.Some s
    else
        match step_opt xs[i] s with
        | Maybe.None -> Maybe.None
        | Maybe.Some s2 -> run_opt xs (i + 1) s2

@inline(never)
def run_imp :: ref [i64] -> ref mut Big -> bool = \xs s ->
    let mut ok = true
    let mut i = 0
    while ok && i < xs.length do
        ok = step_imp xs[i] s
        i = i + 1
    ok

def main :: unit -> i32 = \() ->
    let xs = new [i64](100, \i -> i)
    let mut s = Big { a: Vec.empty(), b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), n: 0 }
    let ok = run_imp (ref xs) (ref mut s)
    let r = match run_rec (ref xs) 0 s with
        | Result.Error _ -> -1
        | Result.Ok s2 ->
            match run_fold (ref xs) s2 with
            | Result.Error _ -> -2
            | Result.Ok s3 ->
                match run_opt (ref xs) 0 s3 with
                | Maybe.None -> -3
                | Maybe.Some s4 -> s4.n
    IO.puts (r + (if ok then 1 else 0))
    0
````

### 4.3 コレクションパイプラインのプローブ

| プローブ | 対象パターン |
| --- | --- |
| `fusion/p1` | 配列パイプライン（`filter`・`map`・`sum`）、同一計算の手続き型ループと `Iter`、リストパイプライン（`--trap-info` 指定時の IR も比較） |
| `fusion/p2` | ループ融合の適用境界（`let` 束縛した中間配列、ヘルパ関数が返す配列、中間配列の複数回参照、名前付き関数、関数型引数、`>>` 合成、`.length` 参照、条件式で選択した中間配列） |
| `fusion/p3` | `Array.map` の結果を受け取る 21 種類のコンシューマ（`max`、`reduce`、`fold_back`、`exists`、`try_find`、`take`、`rev`、`min_by`、`count`、`sum_by`、`contains`、`try_find_index`、`forall`、`.length`、`iteri`、`last`、添字参照、`average`、`fold2`、`min`、`product`） |
| `fusion/p4` | 20 種類のプロデューサ（`mapi`、`zip`、`map2`、`indexed`、`choose`、`scan`、`collect`、`append`、`init`、`pairwise`、`rev`、`skip`、`take_while`、`partition`、`replicate`、3 段パイプライン、`filter` の連続、`filter` 直後の `mapi`、`unzip`、`sort`） |
| `fusion/p5` | 融合条件に関わるコールバック（境界外添字や 0 除算でトラップし得る本体、ヒープ確保、解放を要する要素型、内部ループを含む本体、ジェネリック関数、部分適用、浮動小数点、タプル）、ループ内パイプライン、`new [T](n, f)` |
| `fusion/p6` | リストのパイプライン（`filter`・`map`・`fold` の連鎖、`mapi`、`choose`、`append`、`rev`、`zip`、`map` 直後の `sum` と `exists`、`for` 走査、`List.init`、`new [\|T\|]`、`to_array`、`map` の連続、自己末尾再帰） |
| `fusion/p7` | `Seq` と `Iter` のパイプライン（`range`、`slice`、`filter`、`map`、`take`、`zip`、`enumerate`、`to_array`、`any`、`for`、`chain`、`count`） |
| `fusion/p8` | `Vec`、文字列、`Map`、`HashMap` を起点とするパイプライン |
| `fusion/p9` | 新規配列を返すパイプライン（`map` 後の `filter`、`filter` 後の `map`、`map` 3 段、要素型が変わる `map`、`choose`、`to_list`、`zip` 後の `map`、`sort`、`filter` 2 段）、`for` で走査する中間配列 |
| `fusion/p10` | キャプチャ付きコールバック、`let` 束縛した関数、ループ内パイプライン、タプルをアキュムレータにする `fold`、単独呼び出しの `exists`・`contains`・`count`・`min_by`・`sum_by`、関数型引数を渡す `Array.fold`・`List.fold`・`List.map` |
| `fusion/p11` | リストの `filter`・`scan`・`take`・`init`・`map` を起点とするパイプライン、`let` 束縛した `Vec` とリストの中間結果、`Array.to_list` を挟むパイプライン |
| `fusion/p12` | 中間コレクションの `let` 束縛とアキュムレータ用の可変変数の宣言順を入れ替えたパターン |

#### `fusion/p1`

````text
@inline(never)
def f_pipe :: ref [i64] -> i64 = \xs ->
    xs |> Array.filter (\v -> (v & 1) == 0) |> Array.map (\v -> v * 3 + 1) |> Array.sum

@inline(never)
def f_loop :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in xs do
        if (v & 1) == 0 then total = total + (v * 3 + 1)
    total

@inline(never)
def f_iter :: ref [i64] -> i64 = \xs ->
    Iter.slice xs |> Iter.filter_map (\(v: ref i64) -> if ((deref v) & 1) == 0 then Maybe.Some ((deref v) * 3 + 1) else Maybe.None) |> Iter.fold (\acc v -> acc + v) 0

@inline(never)
def f_list :: ref [|i64|] -> i64 = \ls ->
    ls |> List.map (\v -> v * 3 + 1) |> List.fold (\acc v -> acc + v) 0

def main :: unit -> i32 = \() ->
    let xs = new [i64](1000, \i -> i)
    let ls = new [|i64|](1000, \i -> i)
    IO.puts (f_pipe (ref xs))
    IO.puts (f_loop (ref xs))
    IO.puts (f_iter (ref xs))
    IO.puts (f_list (ref ls))
    0
````

#### `fusion/p2`

````text
def triple :: own i64 -> i64 = \v -> v * 3 + 1
def evens :: ref [i64] -> [i64] = \xs -> Array.filter (\v -> (v & 1) == 0) xs
@inline(never)
def a_let :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\v -> v * 3 + 1) xs
    Array.sum (ref ys)
@inline(never)
def a_helper :: ref [i64] -> i64 = \xs -> evens xs |> Array.sum
@inline(never)
def a_multi :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\v -> v * 3 + 1) xs
    Array.sum (ref ys) + Array.max (ref ys)
@inline(never)
def a_named :: ref [i64] -> i64 = \xs -> xs |> Array.map triple |> Array.sum
@inline(never)
def a_unknown :: own (i64 -> i64) -> ref [i64] -> i64 = \f xs -> xs |> Array.map f |> Array.sum
@inline(never)
def a_compose :: ref [i64] -> i64 = \xs -> xs |> (Array.map triple >> Array.sum)
@inline(never)
def a_len :: ref [i64] -> i64 = \xs ->
    let ys = Array.filter (\v -> (v & 1) == 0) xs
    ys.length
@inline(never)
def a_cond :: own bool -> ref [i64] -> i64 = \flag xs ->
    let ys = if flag then Array.map (\v -> v + 1) xs else Array.map (\v -> v - 1) xs
    Array.sum (ref ys)
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length
        let xs = new [i64](n * 1000, \i -> i)
        IO.puts (a_let (ref xs) + a_helper (ref xs) + a_multi (ref xs) + a_named (ref xs))
        IO.puts (a_unknown (\v -> v + n) (ref xs) + a_compose (ref xs) + a_len (ref xs) + a_cond (n > 1) (ref xs))
        0
````

#### `fusion/p3`

````text
def m :: ref [i64] -> [i64] = \xs -> Array.map (\v -> v * 3 + 1) xs
@inline(never) def c_max :: ref [i64] -> i64 = \xs -> m xs |> Array.max
@inline(never) def c_reduce :: ref [i64] -> i64 = \xs -> m xs |> Array.reduce (\a b -> a + b)
@inline(never) def c_foldback :: ref [i64] -> i64 = \xs -> m xs |> Array.fold_back (\v acc -> acc + v) 0
@inline(never) def c_exists :: ref [i64] -> bool = \xs -> m xs |> Array.exists (\v -> v > 100)
@inline(never) def c_tryfind :: ref [i64] -> Maybe<i64> = \xs -> m xs |> Array.try_find (\v -> v > 100)
@inline(never) def c_take :: ref [i64] -> i64 = \xs -> m xs |> Array.take 5 |> Array.sum
@inline(never) def c_rev :: ref [i64] -> i64 = \xs -> m xs |> Array.rev |> Array.fold (\acc v -> acc * 31 + v) 0
@inline(never) def c_minby :: ref [i64] -> i64 = \xs -> m xs |> Array.min_by (\v -> v & 255)
@inline(never) def c_count :: ref [i64] -> i64 = \xs -> m xs |> Array.count (\v -> v > 100)
@inline(never) def c_sumby :: ref [i64] -> i64 = \xs -> m xs |> Array.sum_by (\v -> v & 255)
@inline(never) def c_contains :: ref [i64] -> bool = \xs -> m xs |> Array.contains 7
@inline(never) def c_findidx :: ref [i64] -> Maybe<i64> = \xs -> m xs |> Array.try_find_index (\v -> v > 100)
@inline(never) def c_forall :: ref [i64] -> bool = \xs -> m xs |> Array.forall (\v -> v > 0)
@inline(never) def c_len :: ref [i64] -> i64 = \xs -> (m xs).length
@inline(never) def c_iteri :: ref [i64] -> unit = \xs -> m xs |> Array.iteri (\i v -> assert (i + v >= 0))
@inline(never) def c_last :: ref [i64] -> i64 = \xs -> m xs |> Array.last
@inline(never) def c_item :: ref [i64] -> i64 = \xs -> (m xs)[3]
@inline(never) def c_avg :: ref [f64] -> f64 = \fs -> Array.map (\v -> v * 0.5) fs |> Array.average
@inline(never) def c_zipfold :: ref [i64] -> i64 = \xs -> Array.fold2 (\acc a b -> acc + a * b) 0 xs (ref (m xs))
@inline(never) def c_min :: ref [i64] -> i64 = \xs -> m xs |> Array.min
@inline(never) def c_product :: ref [i64] -> i64 = \xs -> m xs |> Array.product
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let xs = new [i64](args.length * 1000, \i -> i)
        let fs = new [f64](args.length * 1000, \i -> 1.5)
        let b = c_exists (ref xs) || c_contains (ref xs) || c_forall (ref xs)
        c_iteri (ref xs)
        IO.puts (c_max (ref xs) + c_reduce (ref xs) + c_foldback (ref xs) + c_take (ref xs) + c_rev (ref xs) + c_minby (ref xs))
        IO.puts (c_count (ref xs) + c_sumby (ref xs) + c_len (ref xs) + c_last (ref xs) + c_item (ref xs) + c_zipfold (ref xs) + c_min (ref xs) + c_product (ref xs))
        IO.puts (Maybe.or 0 (c_tryfind (ref xs)) + Maybe.or 0 (c_findidx (ref xs)))
        IO.puts (c_avg (ref fs))
        if b then 0 else 1
````

#### `fusion/p4`

````text
@inline(never) def p_mapi :: ref [i64] -> i64 = \xs -> Array.mapi (\i v -> i + v) xs |> Array.sum
@inline(never) def p_zip :: ref [i64] -> ref [i64] -> i64 = \xs ys -> Array.zip xs ys |> Array.fold (\acc p -> match p with | (a, b) -> acc + a * b) 0
@inline(never) def p_map2 :: ref [i64] -> ref [i64] -> i64 = \xs ys -> Array.map2 (\a b -> a * b) xs ys |> Array.sum
@inline(never) def p_indexed :: ref [i64] -> i64 = \xs -> Array.indexed xs |> Array.fold (\acc p -> match p with | (i, v) -> acc + i * v) 0
@inline(never) def p_choose :: ref [i64] -> i64 = \xs -> Array.choose (\v -> if v > 3 then Maybe.Some (v * 2) else Maybe.None) xs |> Array.sum
@inline(never) def p_scan :: ref [i64] -> i64 = \xs -> Array.scan (\acc v -> acc + v) 0 xs |> Array.sum
@inline(never) def p_collect :: ref [i64] -> i64 = \xs -> Array.collect (\v -> [v, v + 1]) xs |> Array.sum
@inline(never) def p_append :: ref [i64] -> ref [i64] -> i64 = \xs ys -> Array.append xs ys |> Array.sum
@inline(never) def p_init :: own i64 -> i64 = \n -> Array.init n (\i -> i * i) |> Array.sum
@inline(never) def p_pairwise :: ref [i64] -> i64 = \xs -> Array.pairwise xs |> Array.fold (\acc p -> match p with | (a, b) -> acc + (b - a)) 0
@inline(never) def p_rev :: ref [i64] -> i64 = \xs -> Array.rev xs |> Array.fold (\acc v -> acc * 31 + v) 0
@inline(never) def p_skip :: ref [i64] -> i64 = \xs -> Array.skip 3 xs |> Array.sum
@inline(never) def p_takewhile :: ref [i64] -> i64 = \xs -> Array.take_while (\v -> v < 500) xs |> Array.sum
@inline(never) def p_partition :: ref [i64] -> i64 = \xs ->
    match Array.partition (\v -> (v & 1) == 0) xs with
    | (a, b) -> Array.sum (ref a) - Array.sum (ref b)
@inline(never) def p_replicate :: own i64 -> i64 = \n -> Array.replicate n 7 |> Array.sum
@inline(never) def p_three :: ref [i64] -> i64 = \xs -> xs |> Array.map (\v -> v + 1) |> Array.filter (\v -> (v & 1) == 0) |> Array.map (\v -> v * 3) |> Array.fold (\acc v -> acc + v) 0
@inline(never) def p_ff :: ref [i64] -> i64 = \xs -> xs |> Array.filter (\v -> v > 3) |> Array.filter (\v -> (v & 1) == 0) |> Array.sum
@inline(never) def p_fmapi :: ref [i64] -> i64 = \xs -> xs |> Array.filter (\v -> v > 3) |> Array.mapi (\i v -> i * v) |> Array.sum
@inline(never) def p_unzip :: ref [i64] -> i64 = \xs ->
    match Array.unzip (ref (Array.map (\v -> (v, v * 2)) xs)) with
    | (a, b) -> Array.sum (ref a) + Array.sum (ref b)
@inline(never) def p_sortsum :: ref [i64] -> i64 = \xs -> Array.sort xs |> Array.map (\v -> v * 2) |> Array.sum
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i)
        let ys = new [i64](n, \i -> i * 2)
        IO.puts (p_mapi (ref xs) + p_zip (ref xs) (ref ys) + p_map2 (ref xs) (ref ys) + p_indexed (ref xs) + p_choose (ref xs) + p_scan (ref xs) + p_collect (ref xs))
        IO.puts (p_append (ref xs) (ref ys) + p_init n + p_pairwise (ref xs) + p_rev (ref xs) + p_skip (ref xs) + p_takewhile (ref xs) + p_partition (ref xs))
        IO.puts (p_replicate n + p_three (ref xs) + p_ff (ref xs) + p_fmapi (ref xs) + p_unzip (ref xs) + p_sortsum (ref xs))
        0
````

#### `fusion/p5`

````text
def m :: ref [i64] -> [i64] = \xs -> Array.map (\v -> v * 3 + 1) xs
@inline(never) io def r_io :: ref [i64] -> unit = \xs ->
    for v in m xs do IO.puts v
@inline(never) def r_ktrap :: ref [i64] -> ref [i64] -> i64 = \t xs -> m xs |> Array.fold (\acc v -> acc + t[v & 7]) 0
@inline(never) def r_kdiv :: own i64 -> ref [i64] -> i64 = \d xs -> m xs |> Array.fold (\acc v -> acc + v / d) 0
@inline(never) def r_kdivc :: ref [i64] -> i64 = \xs -> m xs |> Array.fold (\acc v -> acc + v / 7) 0
@inline(never) def r_kalloc :: ref [i64] -> i64 = \xs -> m xs |> Array.map (\v -> $"{v}") |> Array.len
@inline(never) def r_ptrap_exit :: ref [i64] -> bool = \xs -> Array.map (\v -> 100 / v) xs |> Array.exists (\v -> v > 3)
@inline(never) def r_ptrap_sum :: ref [i64] -> i64 = \xs -> Array.map (\v -> 100 / v) xs |> Array.sum
@inline(never) def r_drop :: ref [i64] -> i64 = \xs -> Array.map (\v -> $"{v}") xs |> Array.map (\s -> s.length) |> Array.sum
@inline(never) def r_new :: own i64 -> i64 = \n -> new [i64](n, \i -> i * i) |> Array.sum
@inline(never) def r_kloop :: ref [i64] -> i64 = \xs -> m xs |> Array.sum_by (\v ->
    let mut c = 0
    let mut w = v
    while w != 0 do
        c = c + 1
        w = w & (w - 1)
    c)
@inline(never) def r_generic :: Numeric<'a> => ref ['a] -> 'a = \xs -> xs |> Array.map (\v -> v + v) |> Array.sum
@inline(never) def r_partial :: own i64 -> ref [i64] -> i64 = \k xs -> xs |> Array.map (Int.max k) |> Array.sum
@inline(never) def r_float :: ref [f64] -> f64 = \fs -> fs |> Array.map (\v -> v * 0.5) |> Array.sum
@inline(never) def r_tuple :: ref [(i64 * i64)] -> i64 = \ps -> ps |> Array.map (\p -> match p with | (a, b) -> a * b) |> Array.sum
@inline(never) def r_inloop :: own i64 -> ref [i64] -> i64 = \reps xs ->
    let mut total = 0
    for _ in 0 ..< reps do total = total + (xs |> Array.filter (\v -> v > total) |> Array.len)
    total
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i + 1)
        let fs = new [f64](n, \_i -> 1.5)
        let ps = new [(i64 * i64)](n, \i -> (i, i + 1))
        r_io (ref xs)
        let b = r_ptrap_exit (ref xs)
        IO.puts (r_ktrap (ref xs) (ref xs) + r_kdiv n (ref xs) + r_kdivc (ref xs) + r_kalloc (ref xs) + r_ptrap_sum (ref xs) + r_drop (ref xs) + r_new n)
        IO.puts (r_kloop (ref xs) + r_generic (ref xs) + r_partial n (ref xs) + r_tuple (ref ps) + r_inloop 3 (ref xs))
        IO.puts (r_float (ref fs))
        if b then 0 else 1
````

#### `fusion/p6`

````text
@inline(never) def l_fmf :: ref [|i64|] -> i64 = \ls -> ls |> List.filter (\v -> v > 3) |> List.map (\v -> v * 2) |> List.fold (\acc v -> acc + v) 0
@inline(never) def l_mapi :: ref [|i64|] -> i64 = \ls -> ls |> List.mapi (\i v -> i + v) |> List.fold (\acc v -> acc + v) 0
@inline(never) def l_choose :: ref [|i64|] -> i64 = \ls -> ls |> List.choose (\v -> if v > 3 then Maybe.Some (v * 2) else Maybe.None) |> List.sum
@inline(never) def l_append :: ref [|i64|] -> ref [|i64|] -> i64 = \a b -> List.append a b |> List.sum
@inline(never) def l_rev :: ref [|i64|] -> i64 = \ls -> List.rev ls |> List.fold (\acc v -> acc * 31 + v) 0
@inline(never) def l_zip :: ref [|i64|] -> ref [|i64|] -> i64 = \a b -> List.zip a b |> List.fold (\acc p -> match p with | (x, y) -> acc + x * y) 0
@inline(never) def l_mapsum :: ref [|i64|] -> i64 = \ls -> ls |> List.map (\v -> v * 2) |> List.sum
@inline(never) def l_exists :: ref [|i64|] -> bool = \ls -> ls |> List.map (\v -> v * 2) |> List.exists (\v -> v > 100)
@inline(never) def l_for :: ref [|i64|] -> i64 = \ls ->
    let mut total = 0
    for v in List.map (\v -> v * 2) ls do total = total + v
    total
@inline(never) def l_init :: own i64 -> i64 = \n -> List.init n (\i -> i * i) |> List.sum
@inline(never) def l_new :: own i64 -> i64 = \n -> new [|i64|](n, \i -> i * i) |> List.sum
@inline(never) def l_toarr :: ref [|i64|] -> i64 = \ls -> ls |> List.map (\v -> v * 2) |> List.to_array |> Array.sum
@inline(never) def l_mm :: ref [|i64|] -> [|i64|] = \ls -> ls |> List.map (\v -> v * 2) |> List.map (\v -> v + 1)
@inline(never) def l_filter :: ref [|i64|] -> [|i64|] = \ls -> ls |> List.filter (\v -> v > 3)
@inline(never) def rec l_rec :: own i64 -> own [|i64|] -> i64 = \acc ls ->
    match ls with
    | [||] -> acc
    | x :: rest -> l_rec (acc + x) rest
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let ls = new [|i64|](n, \i -> i)
        let ms = new [|i64|](n, \i -> i * 2)
        IO.puts (l_fmf (ref ls) + l_mapi (ref ls) + l_choose (ref ls) + l_append (ref ls) (ref ms) + l_rev (ref ls) + l_zip (ref ls) (ref ms) + l_mapsum (ref ls))
        IO.puts (l_for (ref ls) + l_init n + l_new n + l_toarr (ref ls) + (l_mm (ref ls)).length + (l_filter (ref ls)).length + l_rec 0 ms)
        if l_exists (ref ls) then 0 else 1
````

#### `fusion/p7`

````text
@inline(never) def s_seq :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in Seq.map (\v -> v * 3 + 1) (Seq.filter (\v -> ((deref v) & 1) == 0) (Array.to_seq xs)) do total = total + v
    total
@inline(never) def s_toarr :: ref [i64] -> [i64] = \xs -> Array.to_seq xs |> Seq.map (\v -> v * 2) |> Seq.to_array
@inline(never) def i_rmf :: own i64 -> i64 = \n -> Iter.range 0 n |> Iter.map (\v -> v * 3 + 1) |> Iter.filter (\v -> ((deref v) & 1) == 0) |> Iter.fold (\acc v -> acc + v) 0
@inline(never) def i_sfm :: ref [i64] -> i64 = \xs -> Iter.slice xs |> Iter.filter (\v -> ((deref v) & 1) == 0) |> Iter.map (\v -> v * 3 + 1) |> Iter.fold (\acc v -> acc + v) 0
@inline(never) def i_take :: ref [i64] -> i64 = \xs -> Iter.slice xs |> Iter.map (\v -> v * 3 + 1) |> Iter.take 10 |> Iter.fold (\acc v -> acc + v) 0
@inline(never) def i_zip :: ref [i64] -> ref [i64] -> i64 = \xs ys -> Iter.zip (Iter.slice xs) (Iter.slice ys) |> Iter.fold (\acc p -> match p with | (a, b) -> acc + a * b) 0
@inline(never) def i_enum :: ref [i64] -> i64 = \xs -> Iter.slice xs |> Iter.enumerate |> Iter.fold (\acc p -> match p with | (i, v) -> acc + i * v) 0
@inline(never) def i_toarr :: ref [i64] -> [i64] = \xs -> Iter.slice xs |> Iter.map (\v -> v * 2) |> Iter.to_array
@inline(never) def i_any :: ref [i64] -> bool = \xs -> Iter.slice xs |> Iter.map (\v -> v * 2) |> Iter.any (\v -> (deref v) > 100)
@inline(never) def i_for :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for v in Iter.slice xs |> Iter.map (\v -> v * 2) do total = total + v
    total
@inline(never) def i_chain :: ref [i64] -> ref [i64] -> i64 = \xs ys -> Iter.chain (Iter.slice xs) (Iter.slice ys) |> Iter.fold (\acc v -> acc + v) 0
@inline(never) def i_count :: ref [i64] -> i64 = \xs -> Iter.slice xs |> Iter.filter (\v -> (deref v) > 3) |> Iter.count
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i)
        let ys = new [i64](n, \i -> i * 2)
        IO.puts (s_seq (ref xs) + (s_toarr (ref xs)).length + i_rmf n + i_sfm (ref xs) + i_take (ref xs) + i_zip (ref xs) (ref ys) + i_enum (ref xs))
        IO.puts ((i_toarr (ref xs)).length + i_for (ref xs) + i_chain (ref xs) (ref ys) + i_count (ref xs))
        if i_any (ref xs) then 0 else 1
````

#### `fusion/p8`

````text
@inline(never) def v_conv :: ref Vec<i64> -> bool = \v -> Vec.convert_all (\x -> x * 2) v |> Vec.exists (\x -> x > 100)
@inline(never) def v_findall :: ref Vec<i64> -> i64 = \v -> Vec.find_all (\x -> x > 3) v |> Vec.len
@inline(never) def v_slice :: ref Vec<i64> -> i64 = \v -> Vec.as_slice v |> Array.map (\x -> x * 2) |> Array.sum
@inline(never) def v_for :: ref Vec<i64> -> i64 = \v ->
    let mut total = 0
    for x in Vec.convert_all (\x -> x * 2) v do total = total + x
    total
@inline(never) def st_count :: ref string -> i64 = \s -> String.chars s |> Array.count (\c -> c == 'a')
@inline(never) def st_exists :: ref string -> bool = \s -> String.chars s |> Array.exists (\c -> c == 'a')
@inline(never) def st_split :: ref string -> i64 = \s -> String.split "," s |> Array.map (\p -> p.length) |> Array.sum
@inline(never) def st_join :: ref [i64] -> string = \xs -> xs |> Array.map (\v -> $"{v}") |> String.join ","
@inline(never) def m_toarr :: ref Map<i64, i64> -> i64 = \m -> Map.to_array m |> Array.map (\p -> match p with | (_, v) -> v * 2) |> Array.sum
@inline(never) def m_values :: ref Map<i64, i64> -> i64 = \m -> Map.values m |> Array.sum
@inline(never) def m_fold :: ref Map<i64, i64> -> i64 = \m -> Map.fold (\acc _ v -> acc + (deref v) * 2) 0 m
@inline(never) def h_values :: ref HashMap<i64, i64> -> i64 = \h -> HashMap.values h |> Array.map (\v -> v * 2) |> Array.sum
@inline(never) def h_toarr :: ref HashMap<i64, i64> -> i64 = \h -> HashMap.to_array h |> Array.filter (\p -> match p with | (k, _) -> k > 3) |> Array.len
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i)
        let v = Vec.of_array (new [i64](n, \i -> i))
        let s = String.repeat n "ab,"
        let mut m = Map.empty()
        let mut h = HashMap.empty()
        for i in 0 ..< n do
            m = Map.insert i (i * 3) m
            h = HashMap.insert i (i * 3) h
        IO.puts (v_findall (ref v) + v_slice (ref v) + v_for (ref v) + st_count (ref s) + st_split (ref s) + (st_join (ref xs)).length)
        IO.puts (m_toarr (ref m) + m_values (ref m) + m_fold (ref m) + h_values (ref h) + h_toarr (ref h))
        if v_conv (ref v) && st_exists (ref s) then 0 else 1
````

#### `fusion/p9`

````text
@inline(never) def q_mf :: ref [i64] -> [i64] = \xs -> xs |> Array.map (\v -> v * 3) |> Array.filter (\v -> v > 9)
@inline(never) def q_mf_trap :: ref [i64] -> [i64] = \xs -> xs |> Array.map (\v -> 100 / v) |> Array.filter (\v -> v > 9)
@inline(never) def q_fm :: ref [i64] -> [i64] = \xs -> xs |> Array.filter (\v -> v > 9) |> Array.map (\v -> v * 3)
@inline(never) def q_mmm :: ref [i64] -> [i64] = \xs -> xs |> Array.map (\v -> v * 3) |> Array.map (\v -> v + 1) |> Array.map (\v -> v ^ 5)
@inline(never) def q_mm_f64 :: ref [i64] -> [f64] = \xs -> xs |> Array.map (\v -> v * 3) |> Array.map (\v -> v as f64)
@inline(never) def q_for_call :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for y in Array.map (\v -> v * 3) xs do total = total + y
    total
@inline(never) def q_for_let :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\v -> v * 3) xs
    let mut total = 0
    for y in ys do total = total + y
    total
@inline(never) def q_choose :: ref [i64] -> [i64] = \xs -> xs |> Array.choose (\v -> if v > 9 then Maybe.Some (v * 3) else Maybe.None)
@inline(never) def q_tolist :: ref [i64] -> [|i64|] = \xs -> xs |> Array.map (\v -> v * 3) |> Array.to_list
@inline(never) def q_fme :: ref [i64] -> bool = \xs -> xs |> Array.filter (\v -> v > 9) |> Array.map (\v -> v * 3) |> Array.exists (\v -> v == 300)
@inline(never) def q_zipmap :: ref [i64] -> ref [i64] -> [i64] = \xs ys -> Array.zip xs ys |> Array.map (\p -> match p with | (a, b) -> a * b)
@inline(never) def q_sort :: ref [i64] -> [i64] = \xs -> xs |> Array.map (\v -> v * 3) |> Array.sort
@inline(never) def q_ff :: ref [i64] -> [i64] = \xs -> xs |> Array.filter (\v -> v > 9) |> Array.filter (\v -> (v & 1) == 0)
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i + 1)
        let ys = new [i64](n, \i -> i * 2)
        IO.puts ((q_mf (ref xs)).length + (q_mf_trap (ref xs)).length + (q_fm (ref xs)).length + (q_mmm (ref xs)).length + (q_mm_f64 (ref xs)).length + q_for_call (ref xs) + q_for_let (ref xs))
        IO.puts ((q_choose (ref xs)).length + (q_tolist (ref xs)).length + (q_zipmap (ref xs) (ref ys)).length + (q_sort (ref xs)).length + (q_ff (ref xs)).length)
        if q_fme (ref xs) then 0 else 1
````

#### `fusion/p10`

````text
@inline(never) def t_capture :: own i64 -> ref [i64] -> i64 = \k xs -> xs |> Array.map (\v -> v * k) |> Array.sum
@inline(never) def t_letfn :: own i64 -> ref [i64] -> i64 = \k xs ->
    let f = \v -> v * k
    xs |> Array.map f |> Array.filter (\v -> v > k) |> Array.sum
@inline(never) def t_inloop :: own i64 -> ref [i64] -> i64 = \reps xs ->
    let mut total = 0
    for r in 0 ..< reps do total = total + (xs |> Array.map (\v -> v + r) |> Array.sum)
    total
@inline(never) def t_tuplefold :: ref [i64] -> i64 = \xs ->
    match xs |> Array.fold (\acc v -> match acc with | (s, c) -> (s + v, c + 1)) (0, 0) with
    | (s, c) -> s * 31 + c
@inline(never) def t_exists :: ref [i64] -> bool = \xs -> Array.exists (\v -> v == 77) xs
@inline(never) def t_contains :: ref [i64] -> bool = \xs -> Array.contains 77 xs
@inline(never) def t_count :: ref [i64] -> i64 = \xs -> Array.count (\v -> v > 77) xs
@inline(never) def t_afold_unknown :: own (i64 -> i64 -> i64) -> ref [i64] -> i64 = \f xs -> Array.fold f 0 xs
@inline(never) def t_lfold_unknown :: own (i64 -> i64 -> i64) -> ref [|i64|] -> i64 = \f ls -> List.fold f 0 ls
@inline(never) def t_lmap_unknown :: own (i64 -> i64) -> ref [|i64|] -> [|i64|] = \f ls -> List.map f ls
@inline(never) def t_minby :: ref [i64] -> i64 = \xs -> Array.min_by (\v -> v ^ 5) xs
@inline(never) def t_sumby :: ref [i64] -> i64 = \xs -> Array.sum_by (\v -> v * 3) xs
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i + 1)
        let ls = new [|i64|](n, \i -> i + 1)
        let g = if n > 5 then (\a b -> a + b) else (\a b -> a * b)
        let h = if n > 5 then (\a -> a + 1) else (\a -> a * 2)
        IO.puts (t_capture n (ref xs) + t_letfn n (ref xs) + t_inloop 3 (ref xs) + t_tuplefold (ref xs) + t_count (ref xs) + t_minby (ref xs) + t_sumby (ref xs))
        IO.puts (t_afold_unknown g (ref xs) + t_lfold_unknown g (ref ls) + (t_lmap_unknown h (ref ls)).length)
        if t_exists (ref xs) && t_contains (ref xs) then 0 else 1
````

#### `fusion/p11`

````text
@inline(never) def u_fsum :: ref [|i64|] -> i64 = \ls -> ls |> List.filter (\v -> v > 3) |> List.sum
@inline(never) def u_fexists :: ref [|i64|] -> bool = \ls -> ls |> List.filter (\v -> v > 3) |> List.exists (\v -> v == 77)
@inline(never) def u_scan :: ref [|i64|] -> i64 = \ls -> ls |> List.scan (\acc v -> acc + v) 0 |> List.sum
@inline(never) def u_take :: ref [|i64|] -> i64 = \ls -> ls |> List.take 5 |> List.sum
@inline(never) def u_initf :: own i64 -> i64 = \n -> List.init n (\i -> i * 3) |> List.filter (\v -> v > 9) |> List.sum
@inline(never) def u_mapf :: ref [|i64|] -> i64 = \ls -> ls |> List.map (\v -> v * 3) |> List.filter (\v -> v > 9) |> List.sum
@inline(never) def u_vlet :: ref Vec<i64> -> i64 = \v ->
    let w = Vec.convert_all (\x -> x * 2) v
    let mut total = 0
    for x in w do total = total + x
    total
@inline(never) def u_vfind :: ref Vec<i64> -> i64 = \v ->
    let w = Vec.find_all (\x -> x > 3) v
    let mut total = 0
    for x in w do total = total + x
    total
@inline(never) def u_tolist :: ref [i64] -> i64 = \xs -> xs |> Array.to_list |> List.filter (\v -> v > 3) |> List.sum
@inline(never) def u_fcount :: ref [|i64|] -> i64 = \ls -> ls |> List.filter (\v -> v > 3) |> List.sum_by (\v -> v & 1)
@inline(never) def u_iter :: ref [|i64|] -> i64 = \ls ->
    let mut total = 0
    let ys = List.filter (\v -> v > 3) ls
    for y in ys do total = total + y
    total
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i + 1)
        let ls = new [|i64|](n, \i -> i + 1)
        let v = Vec.of_array (new [i64](n, \i -> i))
        IO.puts (u_fsum (ref ls) + u_scan (ref ls) + u_take (ref ls) + u_initf n + u_mapf (ref ls) + u_vlet (ref v) + u_vfind (ref v) + u_tolist (ref xs) + u_fcount (ref ls) + u_iter (ref ls))
        if u_fexists (ref ls) then 0 else 1
````

#### `fusion/p12`

````text
@inline(never) def w_list_after :: ref [|i64|] -> i64 = \ls ->
    let ys = List.filter (\v -> v > 3) ls
    let mut total = 0
    for y in ys do total = total + y
    total
@inline(never) def w_list_before :: ref [|i64|] -> i64 = \ls ->
    let mut total = 0
    let ys = List.filter (\v -> v > 3) ls
    for y in ys do total = total + y
    total
@inline(never) def w_arr_before :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    let ys = Array.filter (\v -> v > 3) xs
    for y in ys do total = total + y
    total
@inline(never) def w_map_before :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    let ys = Array.map (\v -> v * 3) xs
    for y in ys do total = total + y
    total
@inline(never) def w_vec_before :: ref Vec<i64> -> i64 = \v ->
    let mut total = 0
    let w = Vec.find_all (\x -> x > 3) v
    for x in w do total = total + x
    total
@inline(never) def w_list_scan :: ref [|i64|] -> i64 = \ls ->
    let ys = List.scan (\acc v -> acc + v) 0 ls
    let mut total = 0
    for y in ys do total = total + y
    total
def main :: unit -> i32 = \() ->
    match Env.args () with
    | Result.Error _ -> 2
    | Result.Ok args ->
        let n = args.length * 1000
        let xs = new [i64](n, \i -> i + 1)
        let ls = new [|i64|](n, \i -> i + 1)
        let v = Vec.of_array (new [i64](n, \i -> i))
        IO.puts (w_list_after (ref ls) + w_list_before (ref ls) + w_arr_before (ref xs) + w_map_before (ref xs) + w_vec_before (ref v) + w_list_scan (ref ls))
        0
````
