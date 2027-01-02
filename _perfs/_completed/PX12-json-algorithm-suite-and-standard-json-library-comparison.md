# PX12: 自作の JSON スイート（`benchmarks/algorithm/json`）と、標準 JSON ライブラリの比較（`benchmarks/libraries/json`）の追加

| 項目 | 内容 |
| --- | --- |
| ID | PX12 |
| 分類 | 計測基盤（`benchmarks/algorithm` の 4 つ目のスイートと、標準ライブラリどうしを比べる新しいランナー） |
| 優先度 | P1（JSON の解析と生成は Web API・設定ファイル・ログ処理で使われるが、`benchmarks/algorithm` の 3 スイートと `apps` の 11 種目のどれも測っていない。`std/Json` と他言語の標準 JSON ライブラリを比べた記録もない） |
| 規模 | L |
| 依存 | – |
| 後続 | [PX14](PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md)（登録箇所と `benchmarks/run-libraries.mjs` を共有する）, [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 親 | [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 関連 | [D08](../../_features/_completed/D08-json-serialization.md)・[D29](../../_features/_completed/D29-direct-streaming-utf8-json-derive.md)（`std/Json` の設計と型付き UTF-8 の経路）・[PX02](PX02-workloads.md)・[PS34](../PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md)（`tests/benchmark_algorithm.mjs` を編集する） |
| 状態 | done |
| 起票 | 2027-01-02（利用者の依頼。基点は `main` の `63555334`） |
| 承認 | 承認済み（2027-01-02、利用者が承認）: D5（Phase 3 の Rust の行に使う、`serde`・`serde_json` の Cargo プロジェクトの追加）。D6（C / C++ の外部ライブラリ）は、既定案のまま進める場合は承認不要 |
| 主な影響ファイル | `benchmarks/algorithm/json/`（新規）, `benchmarks/algorithm/json_corpus.mjs`（新規）, `benchmarks/algorithm/run.mjs`, `benchmarks/algorithm/README.md`, `benchmarks/libraries/json/`（新規）, `benchmarks/run-libraries.mjs`（新規）, `benchmarks/run-handoff.mjs`, `benchmarks/results.md`, `benchmarks/results.html`, `tests/benchmark_algorithm.mjs`, `tests/benchmark_handoff.mjs`, `tests/benchmark_libraries.mjs`（新規）, `.github/workflows/targets-host.yml`, `.{claude,github,agents}/skills/compiler-release/`, `_pages/`, `_docs/benchmarks.md` |

## 実装者向け早見

- 2 つのものを追加します。混ぜて 1 つの表にしないでください。
  1. **自作スイート `json`**: 10 実装（`tsuzuri`・`tsuzuri_fp`・C・C++・Rust・Zig・Go・C#・JavaScript・Python）が、ライブラリを使わずに同じ JSON パーサとエンコーダを書きます。言語とコンパイラの比較です。
  2. **標準ライブラリの比較**: `std/Json` と、各言語で普段使われる JSON ライブラリを同じ入力で比べます。ライブラリの比較です。
- 種目は `json_parse`（木構造への解析）・`json_decode`（型付きデコード）・`json_encode`（型付きエンコード）の 3 つです。`benchmarks/results.html` は 1 スイートにつき 3 種目を前提にしています。
- 自作スイートの数値は整数だけです。小数は標準ライブラリの比較で扱います（D2）。
- `tests/benchmark_algorithm.mjs` はどの CI ワークフローも実行しません。実行結果をプルリクエストの説明に貼ってください。
- 規模 L なので、指定がなければ Phase 1 だけを実装します。

## 目的

1. JSON の解析・型付きデコード・エンコードを、9 言語 × 5 観点（速度・ピーク RSS・SLOC・ビルド時間・バイナリサイズ）で既存スイートと同じ条件で比べられるようにする。
2. `std/Json` の実力を、`serde_json`・`encoding/json`・`System.Text.Json` などと同じ仕事で比べた値として記録する。

## 現状と計測

### 既存のベンチマークと記録

- `benchmarks/algorithm` は `deflate`（圧縮）・`regex`（テキスト検索）・`dijkstra`（グラフ）の 3 スイートで、JSON の種目はない。`apps` の 11 種目（`tokenize`・`csv_aggregate` など）にもない。
- D08 の完了チケットは、`serde_json`・`System.Text.Json` との比較を実施していないと記録している。D29 は `serde_json` を上回ることを目標に挙げたが、計測で比べた相手は Tsuzuri の変更前の経路だけである。

### 標準ライブラリの予備計測（公開値ではない）

Apple M1 Max、`tsuzuri 2027.1.1+stable.4`（`-O3 --cpu generic`）、`serde` 1.0.230・`serde_json` 1.0.158、Go 1.27.5、.NET SDK 11.0.101、Node.js 26.15.1、負荷平均 3.3〜4.2。言語の順番は入れ替えていない。入力は注文データ 1,048,652 バイト（小数を含む）で、値は 1 プロセスの中央値を 3 回分並べたもの（ms）。

| ライブラリ | 木構造への解析 | 型付きデコード | エンコード |
| --- | ---: | ---: | ---: |
| Tsuzuri `std/Json` | 3.90 / 3.74 / 3.77 | 3.48 / 3.40 / 3.42 | 1.82 / 1.73 / 1.74 |
| Rust `serde_json` | 5.04 / 5.01 / 5.03 | 2.92 / 2.89 / 2.92 | 1.47 / 1.46 / 1.47 |
| C# `System.Text.Json` | 2.74 / 2.74 / 2.73 | 10.31 / 10.18 / 10.41 | 2.11 / 2.12 / 2.11 |
| Go `encoding/json` | 18.39 / 18.37 / 18.37 | 8.16 / 7.99 / 7.93 | 4.08 / 4.24 / 4.17 |
| Node.js `JSON` | 4.21 / 4.10 / 4.17 | – | 1.85 / 1.84 / 1.84 |

**木構造への解析の列は、同じ仕事の比較ではない。** この計測では解析だけを測り、解析した結果の値を読んでいない。

- `std/Json` の `Value` は、数値を文字列のまま保持する（`Numeral { text }`）。`serde_json` の `Value` は解析中に `i64`・`u64`・`f64` へ変換する。
- C# は `JsonDocument` で測った。入力のバイト列と索引を保持するだけで、値の木構造は作らない。
- 重複キーの検査は、`std/Json` は行い、`serde_json` は行わない。

このため「`std/Json` の木構造への解析は `serde_json` より速い」という結論は、この値からは出せない。仕様の「標準ライブラリの比較」で、解析後に全ノードの値を読む種目に改める。

### ライブラリごとの入力の扱い（2027-01-02 に実行して確認）

| 入力 | `std/Json` | `serde_json` | Go `encoding/json` | Go `encoding/json/v2` | Node.js `JSON` | Python `json` |
| --- | --- | --- | --- | --- | --- | --- |
| `{"a":1,"a":2}` を木構造へ | エラー | 後の値 | 後の値 | エラー | 後の値 | 後の値 |
| `{"a":1,"a":2}` を型付きへ | エラー | エラー | 後の値 | エラー | – | – |
| 型にないキー `zzz` を型付きへ | 無視 | 無視 | 無視 | 無視 | – | – |
| 孤立サロゲート `"\ud800"` を木構造へ | 受理（UTF-8 へ変換するとき `LoneSurrogate`） | エラー | U+FFFD に置換 | エラー | 受理 | 受理 |
| 不正な UTF-8 のバイト | 入力の型 `utf8string` が検証済み | エラー | U+FFFD に置換 | エラー | 未確認 | 未確認 |
| `1e400` を木構造へ | 受理（数値を文字列で保持） | エラー | エラー | エラー | `Infinity` | `inf` |

- Go 1.27.5 の `encoding/json/v2` は、`GOEXPERIMENT` を設定せずに import できた。
- C# と Zig（`std.json`）の扱いは、実装時に同じ 6 項目を実行して表に追加する。

## 変えてはいけない意味

- 既存の 3 スイートの種目名・コーパス・チェックサム・記録キーを変えない。
- `std/Json` を変更しない。見つかった差の改善は別チケットで起票する。
- 共有 CI に速度の合否のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。
- 比較のために、Tsuzuri の境界検査や他言語の安全検査を外さない。
- `_pages/` の既存の文章は書き換えず、`json` の項目を追加する（`.claude/rules/public-copy.md`）。例外は種目の件数など、追加によって事実でなくなる箇所の数値だけである。

## 仕様

### 自作スイート `json`

**コーパス**（`benchmarks/algorithm/json_corpus.mjs`）: 1 MiB（1,048,576 バイト、`--quick` は 64 KiB）の JSON テキスト 1 つ。SplitMix64 で生成し、実行ごとに同じバイト列になる。

- 最上位は注文レコードの配列で、各レコードは次のキーを持つ。
  - `id`（整数）、`customer`（`id`・`name`・`email`）、`items`（1〜5 個の `sku`・`title`・`qty`・`unit_price`）、`status`（4 種類の文字列）、`note`、`created_at`（整数）、`paid`（真偽値）、`coupon`（文字列か `null`）、`tags`（0〜3 個の文字列）、`meta`（型付きデコードの型にないオブジェクト）
- 文字列の約 30% は日本語などの 3 バイト文字を含み、約 10% は `\n`・`\"`・`\\`・`\uXXXX`（サロゲートペアを含む）のエスケープを含む。レコードの約 10% は、区切りの後に空白と改行を入れる。
- 末尾の `]` の後を空白で埋め、長さを指定どおりにする。

**文法**: RFC 8259 に従う。ただし数値は `i64` の範囲の整数だけを受理し、小数部・指数部・範囲外の整数はエラーにする（D2）。深さは 256 まで受理する。不正な UTF-8、孤立サロゲート、エスケープしていない制御文字、先頭の余分な `0`、末尾の余分なトークンはエラーにする。

| 種目 | 入力 → 出力 | 検証 |
| --- | --- | --- |
| `json_parse` | テキスト → 木構造（`null`・真偽値・整数・文字列・配列・オブジェクト） | ノード数と、先順の走査で計算する FNV-1a |
| `json_decode` | テキスト → 型付きの注文レコードの配列。中間の木構造を作らない | レコード数と、全フィールドの FNV-1a |
| `json_encode` | 型付きの配列 → 空白のない JSON テキスト。入力の準備は計測に含めない | 出力の長さと FNV-1a（全実装でバイト一致） |

- オブジェクトは、キーと値の組を出現順に並べて保持する。重複キーは検査しない。型付きデコードで同じキーが 2 回現れたときは、後の値を使う。
- エンコードで `"`・`\`・0x20 未満の文字をエスケープする。`\b`・`\f`・`\n`・`\r`・`\t` は短い形、ほかの制御文字は小文字の 16 進数の `\u00xx` で書く。ほかの文字は UTF-8 のまま出力する。
- RSS は `rss parse` と `rss decode` の 2 つのモードで測る。

**実装の規約**: 既存スイートと同じく標準ライブラリだけを使い、各言語の JSON ライブラリ（`std/Json`、`JSON`、`json`、`encoding/json`、`System.Text.Json`、`std.json`）は使わない。文字列の表現、コレクションの種類、エラーの返し方は各言語の慣用に合わせ、`benchmarks/algorithm/README.md` の慣用の表に書く。`tsuzuri_fp` は `tests/benchmark_algorithm.mjs` の関数型の規約を満たす。

**境界テスト**（`check` モード）: 24 件以上。木構造の解析と再エンコード（`parse`）、型付きデコードと再エンコード（`decode`）の 2 種類とし、期待値は `OK <再エンコードした JSON>` か `ERR` とする。含める項目:

- 空の配列とオブジェクト、深さ 256（受理）と 257（エラー）、空白の全種類
- 各エスケープ、`\u0000`、サロゲートペア、孤立サロゲート、不正な UTF-8、エスケープしていない制御文字
- `-0`、`i64` の最小値と最大値、範囲外の整数、`01`、`1.0`、`1e3`、末尾のカンマ、末尾の余分なトークン、途中で終わる入力
- 型付きデコードの必須フィールドの欠落、型の不一致、型にないキー、重複キー、`coupon` の `null`

基準の実装（オラクル）は `json_corpus.mjs` に書く専用のパーサとする。`JSON.parse` は重複キーの後の値だけを残し、孤立サロゲートを受理するため、オラクルに使わない。

### 標準ライブラリの比較

- 対象: Tsuzuri `std/Json`、Rust `serde_json`（`serde` の derive）、Go `encoding/json` と `encoding/json/v2`、C# `System.Text.Json`（ソース生成）、Node.js `JSON`、Python `json`、Zig `std.json`。C と C++ の標準ライブラリには JSON がないため対象外とする（D6）。
- 入力は自作スイートと同じ生成器で作り、`unit_price` を小数（有効数字 1〜17 桁）に変えたものを使う。大きさは 1 MiB と 64 KiB とする。
- 種目:
  - `tree_visit`: 木構造へ解析し、全ノードを読む。数値は `f64` へ変換して合計し、文字列は UTF-8 の長さを合計する。各ライブラリが解析時に済ませる処理と、読むときに行う処理の差をなくすためである。
  - `typed_decode`: 型付きデコード。型付きデコードの機能がない Node.js と Python は「–」とする。
  - `typed_encode`: 型付きエンコード。Node.js と Python は、標準の値（オブジェクトと辞書）をエンコードする。
- 出力の検証: 小数の表記はライブラリごとに異なるため、バイト列ではなく、出力を解析し直した値（`f64` はビット単位）を比べる。
- 表の注記: 「ライブラリごとの入力の扱い」の表のうち、計測した入力で仕事の量が変わる項目（重複キーの検査など）を、記録の規約 7 に従って書く。
- ランナー `benchmarks/run-libraries.mjs` は `[compiler] --tables json [--languages …] [--samples N] [--quick] [--metrics <dir>]` を受け取り、PX01 形式で記録する（suite `libraries-json`、workload は種目名、variant は `serde-json`・`encoding-json-v2` のようなライブラリ名）。PX01 の suite と variant に使えるのは英小文字・数字・ハイフンだけで、`serde_json` や `System.Text.Json` はそのまま書けない。ツールは `benchmarks/algorithm/run.mjs` の `discoverTools` に `cargo`（`TSUZURI_CARGO`）を追加して探し、見つからない言語は、理由を表示して対象外にする。

### 登録先

自作スイートは次の 10 か所に登録する。[PX14](PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md) も同じ表を使う。

| # | ファイル | 登録する内容 |
| ---: | --- | --- |
| 1 | `benchmarks/algorithm/run.mjs` | import、`ALL_SUITES`、`SUITE_SOURCES`、`USAGE`、`run<X>Suite`、`render<X>Section`、`renderMarkdownReport`、`runAlgorithmBenchmark`、Go の事前ビルドのパッケージ一覧 |
| 2 | `benchmarks/algorithm/<suite>_corpus.mjs` | コーパス、期待値、境界テスト、バンドルの出力 |
| 3 | `tests/benchmark_algorithm.mjs` | `ALL_SUITES` の期待値、関数型の規約の対象ファイル、境界テストの件数、決定性、記録の件数 |
| 4 | `benchmarks/algorithm/README.md` | スイートの説明、慣用の表、スナップショットの表 |
| 5 | `benchmarks/results.md` | §5 に `### 5.N` を追加する。公開ページの抽出が読むため、`#### 5.N.2` の見出しはスイート名をバッククォートで囲み、10 行の表に `<n> ms`・RSS・`core / total` の SLOC を書く。§1 の集計と §10 のコマンドも更新する |
| 6 | `benchmarks/results.html` | `WORKLOADS` に 3 行、`ALGO_SUITES` に 1 件を追加する。「58 ワークロード」「58 種目」と書いた見出し・ボタン・検索欄・コメントの件数を更新する |
| 7 | `benchmarks/run-handoff.mjs`・`tests/benchmark_handoff.mjs` | `writeCorpora` と、3 スイートを並べている検査 |
| 8 | `.claude/skills/`・`.github/skills/`・`.agents/skills/` の `compiler-release/scripts/` にある `verify-compiler-release.mjs` と `verify-compiler-release.test.mjs` | `PAGES_ALGORITHM_SUITES` と、生成した `spec-data.js` にスイートが含まれることを調べるテスト。3 つのディレクトリを同じ内容にする |
| 9 | `_pages/index.html`・`_pages/app.js`・`_pages/translations.js` | `data-algo-tab` のボタン、`ALGO_COMPARISONS` の項目、5 言語（en・ja・zh・ko・es）の `algo.tab.<suite>` と `algo.<suite>.summary`。コードの抜粋は省略せず、`tsuzuri check` と `tsuzuri fmt --check` に通す |
| 10 | `_pages/spec-data.js` | 手で編集せず、`node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs sync-pages` で生成する |

次の 2 か所は変更しない。

- `benchmarks/run-build.mjs` の `ALGORITHM_EDIT_PROJECTS`: 1 行編集のビルド時間を測る対象で、スイートの一覧ではない。
- `tests/benchmark_report.mjs` の `sizeWorkloadNames` の検査: 入力をテストに直接書いている。

## 進め方

### Phase 1: 自作スイートの実装と正しさの検証

- コーパスとオラクルを書き、10 実装を追加する。登録先の 1〜4 と 7 を更新する。
- `--quick` で全実装の境界テスト・チェックサム・出力のバイト一致を確認する。

### Phase 2: 計測と公開

- 独立 3 試行を、言語の順番を変えて実行する。計測の条件と記録は `_docs/benchmarks.md` の「記録の規約」に従い、PX01 形式で `target/perf/PX12-after` に保存する。計測機と公開の時期は、PW47 の「計測と公開の共通条件」に従う。
- 登録先の 5・6・8〜10 を更新し、`_docs/benchmarks.md` に記録を追加する。

### Phase 3: 標準ライブラリの比較

- `benchmarks/libraries/json/` と `benchmarks/run-libraries.mjs`、`tests/benchmark_libraries.mjs` を追加する。
- Rust は、ルートのワークスペースから切り離した Cargo プロジェクト（`Cargo.toml` に空の `[workspace]` を書く）とし、`Cargo.lock` をコミットする。ランナーは `cargo build --release --locked --offline` でビルドし、依存クレートが手元にないときは `cargo fetch` のコマンドを示して対象外にする。
- 結果は `_docs/benchmarks.md` と `benchmarks/results.md` の §8 の末尾に追加する。§5 の下に置くと、公開ページの抽出が `#### 5.N.2` の見出しとして読む。
- `tests/benchmark_libraries.mjs` を `.github/workflows/targets-host.yml` の手順「Benchmark correctness and metric records」に追加する。同じ手順で、先に `cargo fetch --locked --manifest-path benchmarks/libraries/json/rust/Cargo.toml` を実行する。CI のキャッシュには、ルートの `Cargo.lock` のクレート（`serde` 1.0.229・`serde_json` 1.0.151）しか入っていない。取得しないと、Rust の行が対象外になり、検査されないまま CI が成功する。

## テスト計画

- `node tests/benchmark_algorithm.mjs target/release/tsuzuri`
- `node benchmarks/run-algorithm.mjs target/release/tsuzuri --suites json --quick`
- `node tests/benchmark_handoff.mjs target/debug/tsuzuri`
- `node tests/benchmark_report.mjs`
- `node .claude/skills/compiler-release/scripts/verify-compiler-release.test.mjs`
- `target/release/tsuzuri fmt --check benchmarks/algorithm/json/tsuzuri benchmarks/algorithm/json/tsuzuri_fp`
- Phase 3: `node tests/benchmark_libraries.mjs target/release/tsuzuri`、`ci:targets` のラベルを付けた CI

## 受け入れ条件

Phase 1:

- [x] 10 実装が境界テスト 24 件以上と、1 MiB・64 KiB のコーパスで、オラクルとチェックサムが一致する。`json_encode` の出力は全実装でバイト一致する。
- [x] `tests/benchmark_algorithm.mjs` が成功し、実行結果がプルリクエストの説明に記載される。
- [x] 既存の 3 スイートの境界テスト・チェックサム・記録キーが変わらない。

Phase 2:

- [x] 独立 3 試行の結果が `_docs/benchmarks.md`・`benchmarks/results.md`・`benchmarks/results.html` に記録され、順位は 3 試行の幅が重ならない場合だけ書かれる。
- [x] `node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs sync-pages` を実行しても差分が出ず、公開ページに `json` が表示される。

Phase 3:

- [x] `tree_visit`・`typed_decode`・`typed_encode` の結果が、ライブラリごとの入力の扱いの表とともに記録される。
- [x] `tests/benchmark_libraries.mjs` が CI で実行され、Rust の行も検査される。
- [x] `std/Json` が他のライブラリより遅い種目について、原因を IR かプロファイルで確認し、改善チケットを起票する。または差がないことを記録する。

## 落とし穴

- `serde` 1.0.229 は crates.io で取り下げられている。`Cargo.lock` に 1.0.230 以降を固定する。
- Python の再帰の上限は既定で 1,000 フレームである。1 段につき 2 フレームを使う再帰下降パーサでは、深さ 256 が約 512 フレームになる。1 段のフレーム数を増やす変更では、上限を超えないかを深さ 256 の境界テストで確認する。
- `{` は Tsuzuri の補間文字列で `{{` と書く。JSON のテストデータは、補間しない文字列かファイルから読む。
- PS34 も `tests/benchmark_algorithm.mjs` を編集する。同時に作業する場合は、先に `main` へ入ったほうに合わせる。

## 対象外

- `std/Json` の高速化と API の変更。
- JSON Schema の検証、JSON Lines、ストリーム入力、整形出力（`Json.encode_pretty`）。
- 小数と文字列の変換だけを取り出した種目（既存の `cpp/format_parse` は 64 ビット整数の種目である）。小数の変換は、標準ライブラリの比較に含まれる。

## 決定事項

- D1（既定案）: 自作スイートと標準ライブラリの比較を別の表にし、2 つの値を並べて順位を付けない。言語の比較とライブラリの比較を区別するためである。
- D2（既定案）: 自作スイートの数値を `i64` の整数に限る。C の標準ライブラリには、読み戻して同じ値になる最短の桁数で小数を書く関数がない。小数を含めると、全言語の出力をバイト一致にするために小数の変換を自作することになり、JSON の処理より小数の変換を測る種目になる。
- D3（既定案）: `json_parse` は重複キーを検査しない。自作スイートでは全実装が同じ規則に従うので、検査の有無で順位は変わらない。
- D4（既定案）: 標準ライブラリの比較では、解析だけの種目を測らず、解析後に全ノードを読む `tree_visit` を測る。
- D5（承認済み、2027-01-02、利用者が承認）: `serde`・`serde_json` を使う Cargo プロジェクトを `benchmarks/libraries/json/rust/` に置く。コンパイラと配布物の依存には含めない。[GUIDE](../../_features/GUIDE.md) は使ってよいクレートを既存の `serde_json` と標準ライブラリに限っており、derive のために `serde` を直接の依存へ追加する点が例外になる。
- D6（既定案採用）: C と C++ の外部ライブラリ（yyjson・simdjson など）は加えない。

## 実装と検証（2027-01-03）

- **Phase 1**: `benchmarks/algorithm/json_corpus.mjs`（35 境界ケース・専用 RFC 8259 `i64` オラクル）と全 10 実装（`benchmarks/algorithm/json/*`）を実装し、`benchmarks/algorithm/run.mjs`・`benchmarks/run-handoff.mjs`・`tests/benchmark_algorithm.mjs`・`tests/benchmark_handoff.mjs` へ登録した。全 10 実装で 35 境界ケース、`json_parse` / `json_decode` チェックサム、および `json_encode` の `855,420 B` バイト完全一致を確認した。
- **Phase 2**: Apple M1 Max（`tsuzuri 2027.1.1+stable.4`、コミット `1f91a6ae8742`）で独立 3 試行を計測した（`target/perf/PX12-after/algo-trial-{1,2,3}`）。3 種目幾何平均は `Tsuzuri` **1.425 ms**（1 位）・`Tsuzuri (FP)` `1.592 ms`（2 位）で、C++（`1.890 ms`）・C（`1.904 ms`）・Rust（`2.070 ms`）・Zig（`2.399 ms`）を 3 試行幅すべてで上回った。`_docs/benchmarks.md`・`benchmarks/results.md`・`benchmarks/results.html`・`benchmarks/algorithm/README.md`・`_pages/` を更新し、`verify-compiler-release.mjs sync-pages` / `check-pages` を通過した。
- **Phase 3**: 7 言語 8 実装の標準 JSON ライブラリ比較（`benchmarks/libraries/json/*`・`benchmarks/run-libraries.mjs`・`tests/benchmark_libraries.mjs`、Rust は `serde 1.0.230` + `serde_json 1.0.158` の独立 `[workspace]` と `Cargo.lock` 固定）を実装し、`.github/workflows/targets-host.yml` に `cargo fetch --locked` と `tests/benchmark_libraries.mjs` を追加した。6 項目プローブを全 8 行で検証し、独立 3 試行で `std/Json` が Rust `serde_json` に次ぐ 2 位（`tree_visit` `6.125` 対 `5.062 ms`、`typed_decode` `2.753` 対 `2.454 ms`、`typed_encode` `1.101` 対 `1.010 ms`）であることを確認した。`serde_json` との差および `json_decode` の対 C++ 差の原因を [PS36](../PS36-std-json-simd-span-strings-direct-field-dispatch-and-utf8-ascii-fastpath.md) へ起票した。
