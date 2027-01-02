# PB59: `let` で連結した長いパイプラインのコード生成時間の計測と、線形を超える増加の解消

| 項目 | 内容 |
| --- | --- |
| ID | PB59 |
| 分類 | ビルド速度（1 つの関数に数百個の束縛があるときの、簡約とストリーム融合の所要時間） |
| 優先度 | P3（`let` で `Array.map` を 250 個から 400 個連結した関数で確認した増加である。対象は、1 つの関数に数百個の束縛を持つ入力に限られる） |
| 規模 | S |
| 依存 | [PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), [GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md), ([PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md)) |
| 後続 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PS07](PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md)（FP-M08: 大きい関数での `last_use` と簡約の線形化）・[PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md)・[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS04・GE19 の実装報告の起票候補 8。`origin/main` の `bc6d547fc` にもある既存の傾向） |
| 承認 | 不要（生成コードを変えない、コンパイラ内部の計算量の改善） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/llvm_simplify.rs`, `src/llvm.rs`, `src/llvm/tests.rs` |

## 実装者向け早見

- `let` で `Array.map` を 1 段ずつ束縛して連結した関数は、束縛の個数に対してコード生成の時間が線形より速く増えます（250 個で 1.5 秒、400 個で 3.4 秒）。
- どのパスが時間を使っているかは、まだ調べていません。最初の作業は、コンパイラのプロファイルを取って原因のパスを特定することです。
- PS04 の実装中に、同じ入力で 126 秒かかるデグレが 1 回発生しました（`forward_slice_alias` がすべての束縛で後続の文の使用回数を数えていた）。PS04 のコミットで修正済みですが、同じ種類のデグレを検出するテストはありません。

## 目的

1. 1 つの関数の束縛の個数に対して、簡約とストリーム融合の所要時間が線形に近い増え方になるようにする。
2. 束縛ごとに後続の文をすべて走査する処理が追加されたときに、時間のしきい値を使わずに検出できるテストを追加する。

## 現状と計測

- 入力は、`let` で `Array.map` を 1 段ずつ束縛して連結した関数 1 個である。値は dev プロファイルのコンパイラで、`tsuzuri check --report budgets`（コード生成を 1 回実行して IR を破棄する）などコード生成を 1 回実行するコマンドの所要時間である。計測中は、ほかの 4 レーンが同じマシンでビルドとテストを実行していた。

  | 束縛の個数 | `origin/main`（`bc6d547fc`） | PS04 の修正前 | PS04 の修正後 |
  | --- | --- | --- | --- |
  | 250 個 | – | – | 1.5 秒 |
  | 400 個 | 4.6 秒 | 4.7 秒 | 3.4 秒 |
  | 600 個 | 8.7 秒 | 126 秒 | 2.1 秒 |

- 250 個の値は、[GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md) の記録では `--report budgets` が 1.51 秒、`--report fusion` が 1.48 秒、`--report specialization` が 1.67 秒である。
- PS04 の修正後の値は、600 個（2.1 秒）が 400 個（3.4 秒）より短い。実装報告はこの理由を説明していない。400 個と 600 個の値を得たコマンドと試行回数も、実装報告に書かれていない。Phase 1 で、ほかの処理を実行していない状態で計測し直す。
- 250 個・400 個・600 個の入力では、`fusion passes`（1 関数あたり 8 回、`fusion_law.rs` の `MAX_PASSES_PER_FN`）と `fusion rounds`（12 ラウンド、`llvm.rs` の `FUSION_ROUNDS`）のどちらの上限にも達せず、すべてのプロデューサが融合される（GE19 の「CLI のテストで到達しない上限」の表）。
- PS04 の実装中のデグレ: `forward_slice_alias`（`src/fusion_law.rs`）がすべての束縛で後続の文の使用回数を数えていたため、600 個の入力のコード生成が 8.7 秒から 126 秒になった。副作用のない条件の評価順を入れ替えて 2.1 秒にした（[PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md)）。
- コンパイラのプロファイルは取っていない。時間を使っているパス（簡約、ストリーム融合、アキュムレータ昇格、`last_use` など）は未特定である。

## 変えてはいけない意味

- 生成される IR を変えない。計算量だけを変更し、融合則の成立条件（`E1`〜`E7`。`--report fusion` が出力するのは `E1`〜`E6` と `consumer`）と、上限（`fusion passes`・`fusion rounds`・`simplify added-nodes` など、`--report budgets` が出力する 9 種類）の値は変えない。
- `tsuzuri check --report fusion`・`--report budgets`・`--report specialization` の出力を、変更の前後で一致させる。
- 共有 CI に所要時間のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。

## 進め方

### Phase 1: 計測と原因の特定
- 束縛が 250 個・500 個・1,000 個・2,000 個の入力を生成するスクリプトを `target/scratch/` に置き、release ビルドのコンパイラで `tsuzuri check --report budgets` の所要時間を 5 回ずつ計測する。
- コンパイラをサンプリングプロファイラ（macOS では `sample` または Instruments）で計測し、時間を使っている関数を特定する。束縛ごとに後続の文を走査している箇所（使用回数の数え上げ、置換、自由変数の収集）を一覧にする。

### Phase 2: 線形化とデグレの検出
- 特定した箇所を、関数ごとに 1 回の走査で作る表（使用回数の表など）の参照へ置き換える。
- 走査した束縛の延べ数をテスト用のカウンタで数え、束縛の個数を 2 倍にしたときの増え方を検査する単体テストを追加する。カウンタは `#[cfg(test)]` の計測に限り、製品のコードパスに分岐を追加しない。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`
- `cargo nextest run --locked -p tsuzuri --lib`（追加する単体テスト。`src/llvm/tests.rs`）
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] 250 個・500 個・1,000 個・2,000 個の入力について、release ビルドのコンパイラの所要時間（変更前と変更後）と、時間を使っていた関数の名前を、このチケットに記録する。
- [x] 束縛の個数を 2 倍にしたとき、融合と簡約が走査する束縛の延べ数が 2.5 倍以下になることを、単体テストがカウンタの値で検査する（所要時間は検査しない）。
- [x] 束縛ごとに後続の文の使用回数を数える処理（PS04 の修正前の `forward_slice_alias` と同じ形）を追加すると、上の単体テストが失敗する。
- [x] 400 個の入力の `-O3` の IR と、`--report fusion`・`--report budgets` の出力が、変更の前後で一致する。

## 実装と検証（2027-01-02）

### Phase 1: プロファイルとボトルネックの特定

- 対象入力: `let a0 = Array.map (\x -> x + 1) xs; let a1 = Array.map (\x -> x + 1) (ref a0); ...; Array.sum (ref a_{N-1})`（N = 250 / 400 / 500 / 1,000 / 2,000）。
- macOS の `sample`（1 ms 間隔、N = 2,000 のシンボル付きバイナリで 5,371 サンプル）により、所要時間の 93.8%（5,038 / 5,371 サンプル）が `tsuzuri::llvm::fusion_law::FusionCtx::try_fuse_in_block` 配下に集中していることを特定した。主なホット関数は次のとおりである。
  - `FusionCtx::try_fuse_in_block_once` → `FusionCtx::find_view_consumer`（1,290 サンプル: 後続束縛 `after.to_vec()` の毎回複製と破棄、および全後続文への `mentions_only_length` 走査）
  - `FusionCtx::try_fuse_in_block_once` → `inline_aliases_of` および `flat_after` の無条件複製・破棄（559 + 556 + 538 + 458 = 2,111 サンプル）
  - `FusionCtx::try_fuse_in_block_once` → `FusionCtx::try_execute_fusion`（1,152 サンプル: `AliasEnv::collect_refs` / `to_refs` による `BTreeMap` 全体複製、`outer_prefix.to_vec()` による未変更前方束縛の毎回複製、E6 所有権閉包での非借用 `[i64]` 連鎖の遡及、および `fn_local_types` 全走査）

### Phase 2: 単一走査サマリテーブルとインプレース更新

- `src/fusion_law.rs`:
  - ブロックごとに 1 回の走査で各ローカルの出現位置・出現回数・宣言回数・自明別名・スライス別名を構築する `BlockUseIndex`（`TypedExpr::try_for_each_child` によるゼロ確保走査）と、`HashMap<usize, usize>` ベースの `IndexedBindings` を導入した。
  - `try_fuse_in_block` をインプレースのサフィックス差し替え（`vec_b.drain(splice_start..)` + `BlockUseIndex::replace_suffix`）と後方カーソル `scan_limit` へ書き換え、未変更前方束縛 `cur_bindings[..splice_start]` の複製と既検査の未融合束縛の再走査をなくした。
  - `try_fuse_in_block` からの融合時は `Producer::Comprehension` の `prefix_bindings`・`capture_bindings` 内の自明な非パラメータローカル別名（`let $cap = ref a_prev`）をその場で置換し、次段での `inline_aliases_of` の全サフィックス走査をなくした。
  - `find_single_consumer`・`find_single_consumer_call`・`find_view_consumer`・`report_unconsumed` が `BlockUseIndex` 経由で対象ローカル `t_id` の出現箇所だけを走査するようにし、`find_view_consumer` は単一読取り・結果読取りに対して `ViewScan` 受理前に `after.to_vec()` を複製しないようにした。また、`after_res` が `Block` のときの `flat_after` 展開は `result_mentions(t_id) > 0` の場合だけ実行するようにした。
  - `AliasEnv::collect_reachable_refs` を追加して `FusionEffects::expr_disjoint_from` と `rescue_between_drops` へ到達可能な別名だけを渡し、`try_execute_fusion` の `outer_mut_candidates` を `fn_mutated` 基準の走査へ変更し、E6 所有権閉包では `ty.carries_loans` を満たすローカルだけを別名追跡するようにした。
- `#[cfg(test)]` 専用の束縛走査カウンタ（`fusion_law::count_binding_visit` / `take_binding_visits`、製品ビルドでは空関数で分岐ゼロ）を `src/fusion_law.rs` と `src/llvm_simplify.rs`（`rewrite_block`・`optimize_state_machine_loops_with`）へ配置し、`src/llvm/tests.rs` に `pb59_long_let_chain_binding_visits_scale_linearly`（N = 100 → 200 および N = 500 → 1,000 で `visits(2N) <= 2.5 * visits(N)` を検査）を追加した。
  - ミューテーション検査: `try_fuse_in_block` の各束縛に後続の文を走査する 1 ループ（PS04 修正前の `forward_slice_alias` と同型）を一時追加すると、`pb59_long_let_chain_binding_visits_scale_linearly` が `N=100->200: 55711 -> 210911 (3.79x > 2.5x)` で失敗することを確認し、即座に元へ戻した。

### 計測結果（release ビルド、`tsuzuri check --report budgets`、各 5 回の中央値、Apple M3 / macOS）

| 束縛の個数 | 変更前（`38f8d372f`、5 回） | 変更前中央値 | 変更後（5 回） | 変更後中央値 | 変化 |
| ---: | --- | ---: | --- | ---: | ---: |
| 250 個 | 0.33, 0.31, 0.31, 0.31, 0.30 s | 0.31 s | 0.30, 0.27, 0.27, 0.28, 0.28 s | 0.28 s | 1.11× 高速化 |
| 500 個 | 0.97, 0.94, 0.94, 0.94, 0.93 s | 0.94 s | 0.70, 0.66, 0.66, 0.66, 0.66 s | 0.66 s | 1.42× 高速化 |
| 1,000 個 | 2.96, 2.91, 2.91, 2.91, 2.92 s | 2.91 s | 0.92, 0.87, 0.87, 0.87, 0.87 s | 0.87 s | 3.34× 高速化 |
| 2,000 個 | 10.31, 10.25, 10.27, 10.34, 10.25 s | 10.27 s | 1.56, 1.50, 1.50, 1.49, 1.50 s | 1.50 s | 6.85× 高速化 |

- 400 個の入力に対する `-O3` の LLVM IR（`--emit llvm -O3`）および `--report fusion`・`--report budgets`・`--report specialization` の出力が、変更の前後で 1 バイトの差分もなく一致することを `diff -u` で確認した。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `cargo clippy --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `cargo nextest run --locked -p tsuzuri --lib`: 全件通過（`pb59_long_let_chain_binding_visits_scale_linearly` を含む 1,113 件）
- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`: 全件通過
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order`: 通過（36 + 5 ケース）
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`: 通過（76 グループ・183 変種）

### 更新した文書と変更したファイル

- 更新した文書: なし（生成 IR・仕様・CLI 出力に変更なし）
- 変更したファイル: `src/fusion_law.rs`, `src/llvm_simplify.rs`, `src/llvm/tests.rs`, `_perfs/_completed/PB59-long-let-chain-fusion-codegen-time.md`
