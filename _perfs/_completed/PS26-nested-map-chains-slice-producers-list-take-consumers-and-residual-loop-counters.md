# PS26: 3 段以上の入れ子の `Array.map`、スライスのプロデューサ、`List.take` のコンシューマのストリーム融合と、残余ループの誘導変数の共有

| 項目 | 内容 |
| --- | --- |
| ID | PS26 |
| 分類 | 実行速度（`src/fusion_law.rs` のストリーム融合で、中間コレクションまたは余分な命令が残る 4 つの形） |
| 優先度 | P2（関数呼び出しを入れ子で書いた 3 段以上の `Array.map` は、`let` で 1 段ずつ束縛した同じ処理と違って中間配列が残る。`Array.take k xs \|> Array.map f` と `List.map f xs \|> List.take k` は PS04 で実装しなかった形である） |
| 規模 | M |
| 依存 | [PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), [GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md), ([GE29](../../_features/GE29-vec-into-array-trap-fact-and-no-trap-callers.md)), ([GE30](../../_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md)), ([PS29](PS29-borrowed-capture-bindings-for-fused-comprehensions-that-own-captures.md)) |
| 後続 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A06、FP-D05、FP-D09、FP-H21）・[PS08](PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md)・[PS07](PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md)・[PS12](PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md)・[PB59](../PB59-long-let-chain-fusion-codegen-time.md)・[PS29](PS29-borrowed-capture-bindings-for-fused-comprehensions-that-own-captures.md)・[GE30](../../_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS04・GE19 の実装報告の起票候補 1〜4。候補 1 は `origin/main` の `bc6d547fc` でも同じ IR になる既存の制限で、候補 2〜4 は PS04 の決定事項 9 と実測の残り） |
| 承認 | 不要（トラップの種別・位置・順序と WebAssembly のヒープ上限の検査を保つ内部最適化） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/effects.rs`, `std/List.tz`, `tests/fusion_law.rs`, `tests/arrays.rs`, `tests/features.mjs`, `tests/fixtures/fusion_traps/Main.tz`, `benchmarks/styles/cases.mjs`, `_docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- PS04 の実装後に、ストリーム融合で中間コレクションまたは余分な命令が残る形が 4 つあります。
  1. **入れ子の `Array.map` 連鎖（3 段以上）**: 関数呼び出しを入れ子で書いた 3 段以上の `Array.map` は、中間配列が残ります。`let` で 1 段ずつ束縛した形はすべて融合されます。
  2. **スライスのプロデューサ**: `Array.take k xs |> Array.map f` は、スライスがプロデューサとして認識されません（PS04 の決定事項 9）。
  3. **`List.take` のコンシューマ**: `List.map f xs |> List.take k` は、`List.take` がコンシューマとして認識されません（PS04 の決定事項 9）。
  4. **残余ループの誘導変数**: `Trap` のみを持つプロデューサと早期終了するコンシューマを融合したループは、残余ループが要素のカウンタを参照するため、LLVM が誘導変数を 2 本保持します。
- 確認には `tsuzuri check --report fusion`（GE19）を使います。融合されなかったプロデューサの位置と、最初に成立しなかった条件（`E1`〜`E6`・`consumer`）が出力されます。

## 目的

1. 入れ子の関数呼び出しで書いたパイプラインと、`let` で 1 段ずつ束縛したパイプラインが、同じ機械語になるようにする。
2. PS04 が対象にした位置による読み取り（`take`・`skip`・`sub` など）を、スライスを先に取る形と `List.take` で打ち切る形にも適用する。
3. 残余ループを持つ融合ループの 1 反復あたりの命令数を、命令型の参照実装と同じにする。

## 現状と計測

### 3 段以上の入れ子の `Array.map` 連鎖

- 再現: 次の関数を `tsuzuri check --report fusion` で検査すると、2 件が報告される（3 段目が `E1`、最も内側が `E6`）。

  ```text
  def chain :: ref [i64] -> i64 = \xs -> Array.map f5 (Array.map f4 (Array.map f3 (Array.map f2 (Array.map f1 xs)))) |> Array.sum
  ```

- `-O3` の IR に `tz.alloc` 1 回と `Vec.with_cap` 1 回が残る。N 段の入れ子で、残る中間配列はおよそ (N−2)/2 個である。
- `let` で 1 段ずつ束縛した形は、すべて融合される（250 個・400 個・600 個の連鎖で確認。[GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md) の「CLI のテストで到達しない上限」）。
- `origin/main` の `bc6d547fc` でも同じ IR になる。PS04 によるデグレではない。
- `E1` は「結果が 2 回以上読まれる」、`E6` は「コンシューマがプロデューサの読む値を書き換えるか消費する可能性がある」である（`_docs/language/07-diagnostics.md` の `--report fusion` の表）。ソースの上では各段の結果は 1 回しか読まれないので、入れ子の形を融合の試行が受け取る時点の中間形を調べる必要がある。原因は未調査である。
- 関連する観測（GE19 のチケット）: `Array.map` を 120 段の入れ子にした式は `fusion passes`（1 関数あたり 8 回）の上限に達する。`Array.map` を 1 段ずつ追加する関数を 120 個連結した入力では、融合されないプロデューサが `E1`・`E6` で残る。

### スライスのプロデューサ（`Array.take k xs |> Array.map f`）

- PS04 の決定事項 9 は、スライスをプロデューサにする形を対象外にした。
- 対応する書き方の対のベンチマークは `fuse-prefix/take-map`（`xs |> Array.take k |> Array.map f |> Array.sum`、`benchmarks/styles/fuse/Main.tz`）である。報告書の計測（FP-A06 の表、N = 10,000）では時間比 2.99〜3.06、命令数比 2.26〜2.31、中間配列 1 個だった。同じ処理を `Iter.slice xs |> Iter.take k |> Iter.fold` で書いた `fuse-prefix/iter-take` は時間比 0.82、命令数比 0.86 である。
- `PW33-after`（`origin/main` のコンパイラ）の `-O3` の 1 反復あたりの命令数は、`take-map` が 16.99〜17.57、`iter-take` が 6.17〜6.48 である（[_docs/benchmarks.md](../../_docs/benchmarks.md) の「要素数を 2 倍にしたときの増え方（`PW33-after`、`-O3`）」）。PS04 の統合後の値は計測していない。

### `List.take` のコンシューマ（`List.map f xs |> List.take k`）

- PS04 は `std/List.tz` の `prefix` を上限付きビルダにし、`match_forwarded_producer` で `List.take k xs |> List.sum` を確保 0 回にした（命令数比 3.45 → 1.01、時間比 2.07 → 1.04）。`List.take` をコンシューマにする形（`List.map f xs |> List.take k`）は、決定事項 9 で対象外にした。
- 報告書の FP-H21 は、`List.take` がコンシューマ・プロデューサのどちらとしても融合されないことを挙げていた。コンシューマの側が未対応で残っている。
- この形の計測値は、実装報告にない。

### 残余ループの誘導変数

- `Array.map (\x -> 1000000 / x) xs |> Array.exists p`（該当する要素がなく、全要素を走査する入力）の命令数比は 1.43（PS04 の変更前は 1.72）、時間比は 1.07〜1.24 である。1 反復あたり 10 命令で、命令型の参照実装は 7 命令である。中間配列の確保は 0 回である。
- 原因: 残余ループ（`insert_residual_loops` が脱出エッジの直前に挿入する、残りの要素のトラップ条件だけを検査するループ）が要素のカウンタを参照するため、LLVM が誘導変数を 2 本保持する（[PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md) の「実測」）。
- 計測条件: Apple M3、macOS（Darwin 27.2）、`tsuzuri build -O3`、N = 100,000、各モード 5 回の中央値、命令数は `/usr/bin/time -l` の `instructions retired`、モード 0（処理なし）の値を減算。ほかの 4 レーンが同じマシンでビルドとテストを実行していた。参照実装は該当要素の発見後に残りの除算を実行しないため、該当なしの入力だけを比較している。
- PS04 の計測は、作業用に書いたプログラムで実施した。PS04 のチケットが挙げたベンチマーク名（`fuse-pick/map-get` など 5 つ）は `benchmarks/styles/` にもプローブの文書にもない。`Trap` のみを持つプロデューサと `Array.exists` の対、`List.map` と `List.take` の対は、`benchmarks/styles` に登録されていない（`find/map-exists` は、silent なプロデューサと、途中で該当する入力の対である）。

## 変えてはいけない意味

- プロデューサとコンシューマのトラップの種別・位置・発生順を、融合前と一致させる。`Trap` を持つプロデューサの要素は、読み取らない要素も含めて全要素のトラップ条件が検査される（PS04 の決定事項 1〜5）。
- `wasm32` の静的上界検査（`WasmHeapFits`、GD14）を、融合後もループの開始前に残す。
- `@no_trap`・`@no_alloc`・`@no_copy` の判定は、コード生成より前に標準ライブラリのソースに対して実行される。`std/List.tz` を変更する場合は、`@no_trap` の関数から `List.truncate`・`List.take` を呼ぶ既存のコードの判定を変えない（PS04 の「統合時の修正」1 で、`prefix` の終端を `Vec.__into_array` にすると `E1031` になった）。
- 要素を 2 回以上計算する融合は、PS04 の決定事項 4（要素式が 64 ノード以下で、呼び出しとループを含まない）の条件を保ち、計算量の桁を増やさない。
- コンパイル時間を悪化させない。PS04 では `forward_slice_alias` がすべての束縛で後続の文の使用回数を数えたため、`let` で `Array.map` を 600 個連結した関数のコード生成が 8.7 秒から 126 秒になった（修正後は 2.1 秒）。

## 進め方

### Phase 1: 入れ子の `Array.map` 連鎖
- 再現プログラムの融合前の中間形（簡約パスが `Array.map` を展開した後の束縛の列）を出力し、3 段目に `E1`、最も内側に `E6` が付く理由を特定する。
- 入れ子の呼び出しを、`let` で 1 段ずつ束縛した形と同じ束縛の列へ正規化してから融合する。`fusion passes`（8 回）の上限に達する深い入れ子の扱いは、[PB59](../PB59-long-let-chain-fusion-codegen-time.md) の計測と合わせて決める。

### Phase 2: スライスのプロデューサと `List.take` のコンシューマ
- スライス（`Array.take`・`Array.skip`・`Array.sub`・`ref xs[a ..< b]`）を、添字の範囲を持つプロデューサとして `fusion_law.rs` に登録する。`fuse-prefix/take-map` で確認する。
- `List.take k` を、先頭 `k` 要素で打ち切るコンシューマとして登録する。プロデューサが silent のときは先頭 `k` 要素だけを計算し、`Trap` を持つときは残りの要素のトラップ条件を検査する（PS04 のビューと同じ規則）。

### Phase 3: 残余ループの誘導変数
- 残余ループが主ループのカウンタを直接引き継ぐ形（または要素のポインタを共有する形）で出力し、逆アセンブルで誘導変数が 1 本になることを確認する。

### Phase 4: 書き方の対の登録
- `benchmarks/styles/cases.mjs` に、`Trap` のみを持つプロデューサと `Array.exists`（該当なし）の対と、`List.map f xs |> List.take k` の対を追加し、受け入れ条件の値を `benchmarks/run-styles.mjs` で計測できるようにする。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen --test suite_types`
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] 再現プログラム `chain`（5 段の入れ子）で、`tsuzuri check --report fusion` の報告が 0 件になり、`-O3` の IR に中間配列の確保（`tz.alloc`・`Vec.with_cap`）が残らない。3 段から 8 段までの入れ子で同じ結果になる。
- [x] `xs |> Array.take k |> Array.map f |> Array.sum` の中間配列の確保が 0 回になり、`fuse-prefix/take-map` の `-O3` の 1 反復あたりの命令数が `fuse-prefix/iter-take` の 1.15 倍以下になる。
- [x] `List.map f xs |> List.take k |> List.sum` の中間リストの確保が 0 回になる。`f` が silent のときは `f` の評価が先頭 `k` 要素だけになり、`f` がトラップし得るときは融合前と同じ位置でトラップが報告される。
- [x] `Array.map (\x -> 1000000 / x) xs |> Array.exists p`（該当なし）の `-O3` の命令数比が 1.10 以下になり、逆アセンブルでループの誘導変数が 1 本である。
- [x] `tests/features.mjs` の `fusion_traps`・`fusion_order`、`tests/fusion_law.rs` の `ps04_views_and_residual_loops_keep_values_and_traps`、`node tests/wasm_heap.mjs` が通過する。
- [x] 追加した 2 つの書き方の対が `node tests/benchmark_styles.mjs` の検査（チェックサムの一致）を通過する。
- [x] `let` で `Array.map` を 600 個連結した関数の `tsuzuri check --report budgets` の所要時間を変更の前後で計測し、増えていないことをこのチケットに記録する（共有 CI のしきい値にはしない）。

## 実装と検証（2027-01-02）

### 実装した Phase と手順

- **Phase 1（入れ子の `Array.map` 連鎖の正規化）**:
  - 原因: `simplify::run` は最内側の `Array.map`（引数がローカル変数）だけをブロックへ展開し、外側の一時値引数を持つ `Array.map` は `owns_statement_temporary` により未展開の `Call` として残す。融合パスが外側から 2 段ずつ融合すると中間に `Producer::Builder` が生成されて `E1` が発生し、さらに E6 の所有権閉包検査が内側のローカルを未知の持ち主として扱い、コンシューマ内の新規ローカル `$fuse_out` の可変借用を `E6` で誤拒否していた。
  - `src/fusion_law.rs` に `try_flatten_nested_chain` と `is_fusable_chain_callee` を追加し、3 段以上の入れ子のコレクション呼び出し・パイプ連鎖（最内側が `Block`・`NewArray`・`NewList`・`Dereference` に展開済みの場合を含む。参照型・一時借用引数は GB85 に従い除外）を逐次 `let` 束縛へ正規化してから `try_fuse_in_block` へ渡した。
  - E6 の所有権閉包検査で `alias_refs` の初期値内の宣言ローカルを `p_inner` へ加え、`unknown_owners` 時の検査からコンシューマ内宣言 `c_inner_decls` を除外し、`consumes_p_owner` は式に現れるローカル集合と `owners` の交差だけを検査する形にして長い `let` 連鎖での二次・三次走査を防いだ。
- **Phase 2（スライスのプロデューサと `List.take` のコンシューマ）**:
  - `match_producer` で `Dereference(Slice)` を維持し、`match_p2` に所有スライス複製（`Array.take`・`Array.skip`・`Array.sub`・`Array.tail`・`deref (ref xs[a ..< b])`）を範囲付きプロデューサとして登録した。スライス元が未融合の上流プロデューサ（`leading_bindings` と `aliases` の別名連鎖を含む）のときは従来どおり PS04 の `view_copy` 経路を優先する。
  - `Producer::Builder` に `exact_len` を追加し、`expand_fn_for_fusion` でブロック転送ラッパ（`List.take` → `prefix`）を展開し、`instantiate_consumer_step` で先頭 `if i == k then break` の巻き上げと、`match_take_prefix_consumer` によるトラップ可能プロデューサ向けの事前検査ループ生成を実装した。
- **Phase 3（残余ループの誘導変数共有）**:
  - `Residual` に `source_array` を追加し、`residual_slice_source` が安定した元の配列ローカルを解決できたときは `residual_loop` が `ref src[counter + 1 ..< finish]` の `ForEach` を出力する形にした。ARM64 の `-O3` 逆アセンブルで `trap_exists` の主ループが誘導変数 1 本（カウンタ 1 本 + ポストインクリメントポインタ 1 本、8 命令/反復、参照実装 8 命令/反復）になったことを確認した。
- **Phase 4（書き方の対の追加）**:
  - `benchmarks/styles/fuse_ps26/Main.tz` を追加し、`benchmarks/styles/cases.mjs` の末尾へ `fuse-trap-exists` と `fuse-list-take` の 2 グループを登録した。`tests/benchmark_styles.mjs` のグループ数（74 → 76）・変種数（181 → 183）・行列対象（70 → 72、174 → 176）を更新した。
  - `tests/specialization_report.rs` の `pass_and_lambda_limit_source` は、入れ子 `Array.map` が 1 パスで融合するようになったため、コールバック引数に非定数ブロック `{ let c = xs.length + i; \x -> x + c }` を挟んで `fusion passes reached 8` の上限検査を維持した。

### 計測結果

- **書き方の対（Apple M3、macOS、`target/debug/tsuzuri`、`-O3`、標本数 5、`benchmarks/run-styles.mjs`）**:
  - `fuse-prefix`（N = 10,000）: `take-map` = 3.89 命令/要素（解放 0）vs `iter-take` = 6.10 命令/要素（比 **0.64 倍** ≤ 1.15 倍）、`imp` = 7.29 命令/要素。N × 2（20,000）では `take-map` = 3.97 vs `iter-take` = 6.18（比 **0.64 倍**）。
  - `fuse-trap-exists`（N = 100,000、該当なし）: `imp` = 3.99 命令/要素（1.00）vs `map-exists` = 4.01 命令/要素（比 **1.01 倍** ≤ 1.10 倍、解放 0）。
  - `fuse-list-take`（N = 10,000）: `imp` = 12.68 命令/要素（1.00）vs `map-take` = 13.48 命令/要素（比 **1.06 倍**、解放 0）。
- **600 段 `let` 連結（`tsuzuri check --report budgets`、3 回試行、`target/debug/tsuzuri`）**:
  - 変更前（`6672e31f2`）: 1.859 s, 1.824 s, 1.842 s（中央値 **1.842 s**）
  - 変更後: 2.69 s, 1.61 s, 1.61 s（中央値 **1.61 s**、増加なし）

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `cargo clippy --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `cargo nextest run --locked --test suite_stdlib -E 'test(/fusion_law::|arrays::/)'`: 全件通過（`fusion_law` 37 件に `ps26_nested_map_chains_slice_producers_list_take_and_residual_iv` を含む）
- `cargo nextest run --locked --test suite_codegen -E 'test(/specialization_report::/)'`: 11 件通過
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`: 全件通過（`fusion_traps` 36 ケース + 非 `--trap-info` / `--trap-info` の `-O3` IR 検査 15 関数、`fusion_order` 5 ケース、`list_chunks` 4,868 ケース）
- `node tests/wasm_heap.mjs`: `wasm32` / `wasm64` の `-O0`・`-O3` 通過
- `node tests/compact_strings.mjs target/debug/tsuzuri`: 通過
- `node tests/allocator.mjs target/debug/tsuzuri`: 通過
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`: 全 76 グループ（183 変種）のチェックサム・テーブル・マージ検査通過

### 更新した文書と変更したファイル

- 更新した文書: `_docs/architecture/04-ownership-and-lowering.md`（`_docs/architecture.md` の再生成は Phase 2 の統合で実施）
- 変更したファイル: `src/fusion_law.rs`, `tests/fusion_law.rs`, `tests/specialization_report.rs`, `tests/fixtures/fusion_traps/Main.tz`, `tests/features.mjs`, `benchmarks/styles/fuse_ps26/Main.tz`, `benchmarks/styles/cases.mjs`, `tests/benchmark_styles.mjs`, `_docs/architecture/04-ownership-and-lowering.md`, `_perfs/_completed/PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md`
