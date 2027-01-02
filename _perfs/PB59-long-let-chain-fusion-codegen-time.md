# PB59: `let` で連結した長いパイプラインのコード生成時間の計測と、線形を超える増加の解消

| 項目 | 内容 |
| --- | --- |
| ID | PB59 |
| 分類 | ビルド速度（1 つの関数に数百個の束縛があるときの、簡約とストリーム融合の所要時間） |
| 優先度 | P3（`let` で `Array.map` を 250 個から 400 個連結した関数で確認した増加である。対象は、1 つの関数に数百個の束縛を持つ入力に限られる） |
| 規模 | S |
| 依存 | [PS04](_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), [GE19](../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md), ([PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md)) |
| 後続 | [PW42](PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PS07](_completed/PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md)（FP-M08: 大きい関数での `last_use` と簡約の線形化）・[PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md)・[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) |
| 状態 | todo |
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

- 250 個の値は、[GE19](../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md) の記録では `--report budgets` が 1.51 秒、`--report fusion` が 1.48 秒、`--report specialization` が 1.67 秒である。
- PS04 の修正後の値は、600 個（2.1 秒）が 400 個（3.4 秒）より短い。実装報告はこの理由を説明していない。400 個と 600 個の値を得たコマンドと試行回数も、実装報告に書かれていない。Phase 1 で、ほかの処理を実行していない状態で計測し直す。
- 250 個・400 個・600 個の入力では、`fusion passes`（1 関数あたり 8 回、`fusion_law.rs` の `MAX_PASSES_PER_FN`）と `fusion rounds`（12 ラウンド、`llvm.rs` の `FUSION_ROUNDS`）のどちらの上限にも達せず、すべてのプロデューサが融合される（GE19 の「CLI のテストで到達しない上限」の表）。
- PS04 の実装中のデグレ: `forward_slice_alias`（`src/fusion_law.rs`）がすべての束縛で後続の文の使用回数を数えていたため、600 個の入力のコード生成が 8.7 秒から 126 秒になった。副作用のない条件の評価順を入れ替えて 2.1 秒にした（[PS04](_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md)）。
- コンパイラのプロファイルは取っていない。時間を使っているパス（簡約、ストリーム融合、アキュムレータ昇格、`last_use` など）は未特定である。

## 変えてはいけない意味

- 生成される IR を変えない。計算量だけを変更し、融合則の成立条件（`E1`〜`E7`。`--report fusion` が出力するのは `E1`〜`E6` と `consumer`）と、上限（`fusion passes`・`fusion rounds`・`simplify added-nodes` など、`--report budgets` が出力する 9 種類）の値は変えない。
- `tsuzuri check --report fusion`・`--report budgets`・`--report specialization` の出力を、変更の前後で一致させる。
- 共有 CI に所要時間のしきい値を追加しない（[AGENTS.md](../AGENTS.md)）。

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

- [ ] 250 個・500 個・1,000 個・2,000 個の入力について、release ビルドのコンパイラの所要時間（変更前と変更後）と、時間を使っていた関数の名前を、このチケットに記録する。
- [ ] 束縛の個数を 2 倍にしたとき、融合と簡約が走査する束縛の延べ数が 2.5 倍以下になることを、単体テストがカウンタの値で検査する（所要時間は検査しない）。
- [ ] 束縛ごとに後続の文の使用回数を数える処理（PS04 の修正前の `forward_slice_alias` と同じ形）を追加すると、上の単体テストが失敗する。
- [ ] 400 個の入力の `-O3` の IR と、`--report fusion`・`--report budgets` の出力が、変更の前後で一致する。
