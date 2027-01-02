# PW47: Wave 47: JSON・並行パイプライン・B+ 木の多言語ベンチマークと、標準ライブラリどうしの比較の追加（3 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW47 |
| 分類 | Wave（実装単位の親チケット。`benchmarks/` に種目を追加する計測基盤のチケット 3 件。コンパイラ・ランタイム・標準ライブラリは変更しない） |
| 優先度 | P1（子チケットで最も高い `PX12` に合わせる。JSON の解析と生成、チャネルを使う並行処理、順序付きの索引は、Web API・ログ処理・データベースで使われるが、多言語で比べる種目がない） |
| 規模 | XL（子チケット 3 件：`PX12` L・`PX13` M・`PX14` L） |
| 依存 | [PX12](PX12-json-algorithm-suite-and-standard-json-library-comparison.md), [PX13](PX13-concurrent-channel-pipeline-multi-language-benchmark.md), [PX14](PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md) |
| 後続 | – |
| 関連 | [PX02](_completed/PX02-workloads.md)・[PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md)（`PS34`）・[PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md)（`PX11`・`GE23`） |
| 子チケット | PX12, PX13, PX14 |
| 状態 | todo |
| 起票 | 2027-01-02（利用者の依頼。基点は `main` の `63555334`） |
| 承認 | 一部要承認（`PX12` の D5 だけ。Phase 3 の Rust の行に使う、`serde`・`serde_json` の Cargo プロジェクトを追加する。`PX12` の D6 と `PX13` の D3 は、既定案のまま進める場合は承認不要） |
| 主な影響ファイル | `benchmarks/algorithm/json/`（新規）, `benchmarks/algorithm/json_corpus.mjs`（新規）, `benchmarks/algorithm/bptree/`（新規）, `benchmarks/algorithm/bptree_corpus.mjs`（新規）, `benchmarks/algorithm/run.mjs`, `benchmarks/algorithm/README.md`, `benchmarks/pipeline/`（新規）, `benchmarks/run-pipeline.mjs`（新規）, `benchmarks/libraries/`（新規）, `benchmarks/run-libraries.mjs`（新規）, `benchmarks/ordered/Main.tz`, `benchmarks/run-handoff.mjs`, `benchmarks/results.md`, `benchmarks/results.html`, `tests/benchmark_algorithm.mjs`, `tests/benchmark_handoff.mjs`, `tests/benchmark_pipeline.mjs`（新規）, `tests/benchmark_libraries.mjs`（新規）, `.github/workflows/targets-host.yml`, `.{claude,github,agents}/skills/compiler-release/`, `_pages/`, `_docs/benchmarks.md`, `_docs/benchmarks-data/` |

## 実装者向け早見

- 既存のベンチマークで比べられない 3 つの処理を、`benchmarks/` に追加します。

  | 処理 | 子チケット | 言語とコンパイラの比較（自作の実装） | 標準ライブラリの比較 |
  | --- | --- | --- | --- |
  | JSON の解析と生成 | [PX12](PX12-json-algorithm-suite-and-standard-json-library-comparison.md) | スイート `json`（10 実装） | 標準の JSON ライブラリ（7 言語） |
  | 並行処理 | [PX13](PX13-concurrent-channel-pipeline-multi-language-benchmark.md) | – | チャネルとロックのパイプライン（5 言語） |
  | 順序付きの索引 | [PX14](PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md) | スイート `bptree`（10 実装） | 標準の順序付きマップ（5 言語） |

- 2 種類の比較は別の表にし、順位も別々に判定します。1 つの表に並べると、差がコンパイラとライブラリのどちらから生じたかを読み取れないためです。
- 実装（Stage A）、計測と公開（Stage B）、標準ライブラリの比較（Stage C）に分けて進めます。
- 計測には、公開値と同じ Apple M3 が必要です。使えない環境では Stage A だけを実装します。

## 目的

1. JSON の解析と生成、チャネルを使う並行処理、順序付きの索引を、多言語で同じ仕事として比べられるようにする。
2. `std/Json`・`Channel`・`Mutex`・`Map` と他言語の標準ライブラリの差を記録し、遅い種目は原因を調べて改善チケットを起票する。

## 着手条件と停止条件

- **着手条件**:
  - Stage A は、承認もほかの Wave の完了も待たずに着手できる。
  - Stage B は、Stage A を `main` へマージした後に着手する。
  - Stage C は、Stage A の後であれば Stage B を待たずに着手できる。`PX12` の D5 の承認を待つのは Rust の行だけで、ほかの行と `PX14` の Phase 3 は先に進める。
  - ほかの Wave の未完了のチケットも、次の 3 ファイルを編集する。先に `main` へ入った変更に合わせてリベースする。
    - `tests/benchmark_algorithm.mjs`: `PW41` の [PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md)
    - `tests/benchmark_handoff.mjs`: `PW45` の [PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md)
    - `.github/workflows/targets-host.yml`: `PW45` の [GE23](../_features/GE23-linux-main-stack-reservation-child-limits-indirect-recursion-and-refused-growth.md)
- **停止条件**:
  - **S1**: 既存のスイートの種目名・コーパス・チェックサム・記録キーのどれかが変わった場合。
  - **S2**: 実装の途中で、コンパイラ・ランタイム・標準ライブラリの修正が必要になった場合。再現コードを添えて別のチケットを起票し、修正が `main` に入るまで、該当する種目の計測と公開を止める。
  - **S3**: 検証値が一致しない実装が 1 つでもある場合。該当する種目は、計測も公開もしない。

## 子チケット一覧

| ID | 領域 | 内容 | CI スコープ | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PX12](PX12-json-algorithm-suite-and-standard-json-library-comparison.md) | JSON | `json_parse`・`json_decode`・`json_encode`（Phase 1・2）と、標準 JSON ライブラリの `tree_visit`・`typed_decode`・`typed_encode`（Phase 3） | `ci.yml`、Phase 3 は `ci:targets` | P1 | L | D5 だけ要承認 |
| [PX13](PX13-concurrent-channel-pipeline-multi-language-benchmark.md) | 並行処理 | `channel_transfer`・`log_aggregate`・`shared_table` を、ワーカー数 1・4・8 で計測 | `ci:targets` | P2 | M | 不要（D3 は既定案のまま） |
| [PX14](PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md) | 順序付きの索引 | `bptree_update`・`bptree_lookup`・`bptree_scan`（Phase 1・2）と、標準の順序付きマップの挿入・検索・削除（Phase 3） | `ci.yml`、Phase 3 は `ci:targets` | P2 | L | 不要 |

## 仕様・レーン構成（G70）

| Stage | 子チケットの範囲 | CI |
| --- | --- | --- |
| A. 実装と検証 | `PX12` Phase 1 → `PX14` Phase 1、`PX13` の手順 1〜4 | `ci.yml`・`docs.yml`・`ci:targets` |
| B. 計測と公開 | `PX12` Phase 2、`PX14` Phase 2、`PX13` の手順 5・6 | `ci.yml`・`docs.yml`・`pages.yml` |
| C. 標準ライブラリの比較 | `PX12` Phase 3 → `PX14` Phase 3 | `ci.yml`・`docs.yml`・`ci:targets` |

Stage ごとに 1 本のプルリクエストにまとめ、レビューの収束後に CI を 1 回実行します。Stage A は、ファイルが重ならない次の 2 レーンで並列に実装します。Stage B と Stage C は、同じ文書を続けて編集するので 1 レーンで進めます。

- **Lane 1（自作のスイート）**: `PX12` Phase 1 → `PX14` Phase 1（`benchmarks/algorithm/`, `benchmarks/run-handoff.mjs`, `tests/benchmark_algorithm.mjs`, `tests/benchmark_handoff.mjs`）。同じ登録箇所を編集するため、直列に進める。
- **Lane 2（パイプライン）**: `PX13` の手順 1〜4（`benchmarks/pipeline/`, `benchmarks/run-pipeline.mjs`, `tests/benchmark_pipeline.mjs`, `.github/workflows/targets-host.yml`）。

### 計測と公開の共通条件

- **コンパイラ**: Stage A をマージした後の `main` のコミットからビルドし、Stage B の全種目で同じ実行ファイルを使う（D2）。
- **計測機とツールチェーン**: `benchmarks/results.md` の §2 と同じ Apple M3 と、同じバージョンのツールを使う。Zig は 0.16.0 を `TSUZURI_ZIG` で指定する。指定しないと、`PATH` にある別のバージョンが使われる場合がある。
- **試行と順位**: 言語の順番を変えた独立 3 試行を計測し、[記録の規約](../_docs/benchmarks.md#記録の規約)に従って記録する。生データは子チケットごとの `target/perf/<ID>-after` に保存する。
- **`json` と `bptree` の公開先**: `benchmarks/results.md` の §5、`benchmarks/results.html`、`_pages/`。`benchmarks/results.html` の種目の件数は、2 スイートの 6 種目が加わって 58 から 64 になる。公開の時期は D3 に従う。
- **パイプラインと標準ライブラリの比較の公開先**: `_docs/benchmarks.md` と、`benchmarks/results.md` の §8 の末尾。公開ページには載せない。
- **公開ページ**: `_pages/` の変更を `main` へマージすると、`pages.yml` が公開ページを配信する。マージの前に `verify-compiler-release.mjs check-pages` を実行する。

## 決定事項

- **D1（既定案。独立した Wave にする）**: `PW41`〜`PW46` のどれにも依存させない。計測基盤だけの変更で、コンパイラの変更を前提にしないためである。
- **D2（既定案。計測は Stage A を `main` へマージした後に行う）**: 計測に使ったコンパイラとハーネスを、`main` のコミットで記録できる。マージ前のブランチで計測すると、squash でコミットが消えるため、6 個のソース識別とプルリクエストの番号を添える必要がある（記録の規約 2）。
- **D3（既定案。`json` と `bptree` は、全スイートの再計測と同じ回に公開する）**: 公開ページは、計測機と計測日を `_docs/benchmarks-data/summary.json` から 1 組だけ読み、全スイートのタブに同じ値を表示する。`benchmarks/results.html` も、全スイートを同じ環境で一括して計測したと書いている。2 スイートだけを別の日に計測して追加すると、この表示が事実と異なる。
  - 再計測の手順は `benchmarks/results.md` の §10 にある。時期は Stage A のマージ後ならいつでもよい。
  - 2 スイートの結果を先に公開する場合は、`benchmarks/results.md`・`benchmarks/results.html`・`_docs/benchmarks.md` に 2 スイートの計測日を分けて書き、公開ページへの追加だけを次の再計測まで待つ。
- **D4（既定案。この Wave では高速化しない）**: 計測の追加と同じ変更でコンパイラや標準ライブラリを速くすると、改善前の値が記録に残らない。見つかった差は、計測値を添えて別のチケットに起票する。

## テスト計画

| Stage | 実行するもの |
| --- | --- |
| A | `node tests/benchmark_algorithm.mjs target/release/tsuzuri`、`node tests/benchmark_handoff.mjs target/debug/tsuzuri`、`node tests/benchmark_pipeline.mjs target/release/tsuzuri`、`node tests/benchmark_report.mjs` |
| B | `node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs check-pages`、`node .claude/skills/compiler-release/scripts/verify-compiler-release.test.mjs` |
| C | `node tests/benchmark_libraries.mjs target/release/tsuzuri` |
| すべて | `node scripts/check-pr-ready.mjs` |

`tests/benchmark_algorithm.mjs` はどの CI ワークフローも実行しないため、Stage A の実行結果をプルリクエストの説明に貼ります。

## 受け入れ条件

- [ ] 子チケット 3 件（`PX12`・`PX13`・`PX14`）が完了し、`_perfs/_completed/` へ移動されている。`PX12` の D5 が承認されていない場合は、Rust の行を対象外にした理由が表に書かれている。
- [ ] 既存のスイートの種目名・コーパス・チェックサム・記録キーが変わっていない。
- [ ] `json`・`bptree`・パイプラインの結果が、同じ計測機と、同じ `main` のコミットからビルドしたコンパイラで計測され、`_docs/benchmarks.md` と `benchmarks/results.md` に記録されている。
- [ ] 自作の実装の表と標準ライブラリの表が分かれており、同じ仕事でない項目に注記がある。
- [ ] `tests/benchmark_pipeline.mjs` と `tests/benchmark_libraries.mjs` が `targets.yml` で実行されている。
- [ ] 公開ページに 2 スイートのタブがあり、表示される計測機と計測日が実際の計測と一致する。
- [ ] Tsuzuri のほうが遅い種目ごとに、原因の記録と改善チケットがある。遅い種目がない場合は、その旨が記録されている。
- [ ] `node scripts/check-pr-ready.mjs` と、Stage ごとの CI が通過する。
