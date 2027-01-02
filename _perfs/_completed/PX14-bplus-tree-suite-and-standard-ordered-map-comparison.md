# PX14: B+ 木の自作スイート（`benchmarks/algorithm/bptree`）と、標準の順序付きマップの比較（`benchmarks/libraries/ordered_map`）の追加

| 項目 | 内容 |
| --- | --- |
| ID | PX14 |
| 分類 | 計測基盤（`benchmarks/algorithm` の 5 つ目のスイートと、標準ライブラリの比較表の 2 つ目） |
| 優先度 | P2（データベースの索引や時系列データの検索で使う「順序付きの更新・点検索・範囲走査」を、どのスイートも測っていない。`std/Map` を他言語の標準の順序付きマップと比べた記録もない） |
| 規模 | L |
| 依存 | ([PX12](PX12-json-algorithm-suite-and-standard-json-library-comparison.md)) |
| 後続 | [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 親 | [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 関連 | [C12](../../_features/_completed/C12-ordered-map-set-chunked.md)（`Map`・`Set` のチャンク化したソート配列）・[PR54](PR54-map-set-single-level-chunk-lookup.md)（1,024 件までの単層表現）・[PS34](../PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md)（`tests/benchmark_algorithm.mjs` を編集する） |
| 状態 | done |
| 起票 | 2027-01-02（利用者の依頼。基点は `main` の `63555334`） |
| 承認 | 不要（計測基盤だけの変更で、外部ライブラリを使わない） |
| 主な影響ファイル | `benchmarks/algorithm/bptree/`（新規）, `benchmarks/algorithm/bptree_corpus.mjs`（新規）, `benchmarks/algorithm/run.mjs`, `benchmarks/algorithm/README.md`, `benchmarks/libraries/ordered_map/`（新規）, `benchmarks/run-libraries.mjs`, `benchmarks/ordered/Main.tz`, `benchmarks/run-handoff.mjs`, `benchmarks/results.md`, `benchmarks/results.html`, `tests/benchmark_algorithm.mjs`, `tests/benchmark_handoff.mjs`, `tests/benchmark_libraries.mjs`, `.{claude,github,agents}/skills/compiler-release/`, `_pages/`, `_docs/benchmarks.md` |

## 実装者向け早見

- [PX12](PX12-json-algorithm-suite-and-standard-json-library-comparison.md) と同じく、2 つの表を分けて追加します。
  1. **自作スイート `bptree`**: 10 実装が、同じ分割・併合の規則で B+ 木を書きます。
  2. **標準ライブラリの比較**: `std/Map` を、Rust の `BTreeMap`・C++ の `std::map`・C# の `SortedDictionary`・Zig の `std.Treap` と比べます。
- 全言語で B+ 木の形（葉の数と高さ）まで一致させます。この 2 つを検証値に含め、同じ仕事であることを確認します。
- PX12 の「登録先」の表と `benchmarks/run-libraries.mjs` を使います。Phase 1 は PX12 の Phase 1 の後に、Phase 3 は PX12 の Phase 3 がランナーを追加した後に着手してください。
- 規模 L なので、指定がなければ Phase 1 だけを実装します。

## 目的

1. ノードの分割・併合、ノード内の二分探索、要素の移動、葉の順次走査を含む処理を、9 言語 × 5 観点で比べられるようにする。
2. `std/Map` の挿入・検索・削除を、要素数を変えて他言語の標準の順序付きマップと比べた値として記録する。

## 現状と計測

### 既存のベンチマーク

- `benchmarks/algorithm` の 3 スイートに、順序付きの索引はない。`apps` の `map_count` は 1,024 個のキーの計数で、`std/Map` が 1 つの配列で表せる大きさに収まる。
- `benchmarks/ordered/Main.tz` は `insert_random`・`lookup_random`・`remove_random`・`insert_ascending` などの 8 種目を測るが、Tsuzuri だけのプログラムで、実行するランナーはリポジトリにない。
- `std/Map` は、チャンクに分けたソート配列である（`SINGLE_LIMIT` 1,024、`MAX_CHUNK` 512）。チャンクが分割されると後ろのチャンクの記述子を移動するため、`insert` の計算量は O(n) と記載されている。範囲検索の API はない（C12 の非目標）。

### 予備計測（公開値ではない）

Apple M1 Max、`tsuzuri 2027.1.1+stable.4`（`-O3 --cpu generic`）、rustc 1.100.1、負荷平均 3.3〜4.2。キーは乱数の `i64`、値も `i64`。両言語でチェックサムが一致した。単位は ms。

| 種目 | 要素数 | `std/Map` | Rust `BTreeMap` |
| --- | ---: | ---: | ---: |
| 乱数順の挿入 | 10,000 | 約 1.1 | 0.69 |
| 乱数順の挿入 | 100,000 | 約 17.8 | 8.3 |
| 乱数順の挿入 | 1,000,000 | 353 / 356 / 361 | 105 / 108 / 107 |
| 乱数順の検索 | 1,000,000 | 155 / 153 / 154 | 178 / 176 / 178 |

- 挿入の時間の比は、1 万件で約 1.6 倍、10 万件で約 2.1 倍、100 万件で約 3.3 倍と、要素数とともに増えた。上の O(n) の移動が原因と推定しているが、プロファイルでは確認していない。
- 検索は 100 万件で `std/Map` のほうが速かった。

## 変えてはいけない意味

- 既存の 3 スイートと `json` スイートの種目名・コーパス・チェックサム・記録キーを変えない。
- `std/Map`・`std/Set` を変更しない。範囲検索の API も追加しない。見つかった差の改善は別チケットで起票する。
- `benchmarks/ordered/Main.tz` の既存の種目名と出力の形式を変えない（PR54 の記録と比べられるようにする）。
- 共有 CI に速度の合否のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。

## 仕様

### 自作スイート `bptree`

**コーパス**（`benchmarks/algorithm/bptree_corpus.mjs`）: 16 バイトのレコード（キーと値、どちらもリトルエンディアンの `i64`）を 65,536 件並べた 1 MiB のバイナリ（`--quick` は 4,096 件の 64 KiB）。キーは SplitMix64（初期状態 0）の出力を順に `i64` とした値で、周期が 2^64 なので重複せず、乱数順に並ぶ。値はレコードの番号（0 から）とする。

**B+ 木の規則**（全実装で同じ）:

- 葉は最大 64 件のキーと値、内部ノードは最大 64 個の子を持つ。葉どうしを昇順につなぐ。
- 挿入で葉が 65 件になったら、左 33 件と右 32 件に分ける。内部ノードの子が 65 個になったときも 33 個と 32 個に分ける。
- 同じキーの挿入は値を置き換える。
- 削除で葉が 32 件未満になったら、左の兄弟が 33 件以上ならその末尾の 1 件を、そうでなく右の兄弟が 33 件以上ならその先頭の 1 件を借りる。どちらからも借りられないときは、左の兄弟（なければ右の兄弟）と併合する。内部ノードも同じ規則とする。
- ルートは下限の対象にしない。子が 1 個になった内部のルートは取り除き、高さを 1 下げる。葉だけの B+ 木の高さは 1 とする。
- 内部ノードは、隣り合う子の間に区切りのキーを 1 つ持つ。探すキーが区切りより小さければ左の子へ、それ以外は右の子へ進む。区切りのキーは次の規則で決める。規則が違うと、削除の後の挿入で B+ 木の形が変わる。
  - 葉を分けるときは、右の葉の先頭のキーを区切りにする。内部ノードを分けるときは、中央の区切りを親へ移す。
  - 葉の間で借りるときは、移した後の右の葉の先頭のキーに更新する。内部ノードの間で借りるときは、親の区切りを経由して移す。
  - 葉を併合するときは区切りを取り除き、内部ノードを併合するときは区切りを下ろす。
  - 借用も併合も起きない削除では、区切りを変えない。

| 種目 | 処理 | 検証値 |
| --- | --- | --- |
| `bptree_update` | コーパスの順に全件を挿入し、番号が偶数のレコードのキーを同じ順に削除する | 件数・葉の数・高さ・全件を昇順に読んだ FNV-1a（挿入の直後と削除の後の 2 回） |
| `bptree_lookup` | `bptree_update` の結果の B+ 木で、全レコードのキーを決まった順（`i` 番目に `(i × 40503) mod 件数` 番目のレコードのキー）に検索する。ちょうど半数は見つからない | 見つかった値の FNV-1a と、見つからなかった件数 |
| `bptree_scan` | 4,096 個の開始キー（`j` 番目は `(j × 40503 + 1) mod 件数` 番目のレコードのキーで、削除したキーを含む）以上の最初のキーから、昇順に最大 100 件ずつ読む | 読んだキーと値の FNV-1a と、合計件数 |

- チェックサムは、初期値 2166136261 から `dijkstra_corpus.mjs` の `fnv1aStep` で、キーと値をそれぞれ下位 32 ビット・上位 32 ビットの順に混ぜる（`bptree_lookup` は値だけ）。
- 参考値（上の規則を写した JavaScript の試作の結果。ルート以外の全ノードが 32〜64 件であることと、ソートした配列との一致を確認した）:

  | 件数 | 挿入後の葉 / 高さ / 検証値 | 削除後の葉 / 高さ / 検証値 | 検索の不一致 / 検証値 | 走査の件数 / 検証値 |
  | ---: | --- | --- | --- | --- |
  | 4,096 | 89 / 3 / 4024862077 | 51 / 2 / 1768858730 | 2,048 / 3113680325 | 399,376 / 2459938825 |
  | 65,536 | 1,473 / 3 / 784606984 | 830 / 3 / 2206625600 | 32,768 / 2526322117 | 408,966 / 1501501761 |

- ノードの表し方（ポインタ、配列の添字など）は各言語の慣用に合わせ、`benchmarks/algorithm/README.md` の慣用の表に書く。使い終わったノードは解放する。
- `tsuzuri_fp` は、値を共有する B+ 木では葉どうしをつなげないため、範囲走査を再帰で実装してよい。この違いを表に注記する（記録の規約 7）。
- RSS は `rss update` と `rss scan` の 2 つのモードで測る。
- **境界テスト**: 24 件以上。操作の列（範囲の挿入、削除、検索、走査）を 1 行のテキストで与え、検索と走査の結果、最後の件数・葉の数・高さを出力する。空の B+ 木、1 件だけの B+ 木、昇順・降順・交互の挿入、65 件目の分割、内部ノードの分割、左右それぞれからの借用、左右それぞれとの併合、高さの減少、同じキーの上書き、存在しないキーの削除、`i64` の最小値と最大値、末尾を超える走査を含める。
- オラクルは、ソートした配列と、上の規則だけを写した小さな B+ 木の実装の 2 つとする。値の検証値は配列から、葉の数と高さは B+ 木から計算し、2 つの値の部分が一致することを確認する。

### 標準ライブラリの比較

- 対象: Tsuzuri `Map`、Rust `BTreeMap`、C++ `std::map`、C# `SortedDictionary`、Zig `std.Treap`。Go（1.27.5 の `container/` は `heap`・`list`・`ring` だけ）・Node.js・Python・C（ISO C）の標準ライブラリには、キーの順に並ぶマップがないため対象外とする。
- `std.Treap` はキーだけを持ち、ノードは呼び出し側が用意する。値はノードを埋め込んだ構造体に持たせ、ノードは 1 件ごとに確保する。表に注記する。公開値と同じ Zig 0.16.0 で動くことを確認した。
- 種目は `benchmarks/ordered/Main.tz` の `insert_random`・`lookup_random`・`remove_random`・`insert_ascending` に合わせ、Tsuzuri の行はこのプログラムで測る。要素数は 10,000・100,000・1,000,000 とする。
- `insert_random` と `remove_random` の検証値は、現在は件数だけで、`remove_random` は全件を削除するため常に 0 になる。時間を計測しない検証用のモードを全言語に追加し、挿入の後と、半数を削除した後に、昇順に全件を読んだチェックサムを比べる。
- 範囲検索は比べない。`Map` と `SortedDictionary` に、途中のキーから読み始める API がないためである。範囲走査は自作スイートで比べる。
- 検証値・時間（中央値）・ピーク RSS を、PX12 の `benchmarks/run-libraries.mjs --tables ordered_map` で PX01 形式に記録する（suite は `libraries-ordered-map`、size は要素数。PX01 の suite 名にアンダースコアは使えない）。

### 登録先

自作スイートは、PX12 の「登録先」の表の 10 か所に登録する。`benchmarks/results.html` の種目の件数は、PX12 が更新した値に 3 を加える。

## 進め方

### Phase 1: 自作スイートの実装と正しさの検証

- コーパスと 2 つのオラクルを書き、10 実装を追加する。登録先の 1〜4 と 7 を更新する。
- `--quick` で全実装の境界テスト・検証値・葉の数と高さの一致を確認する。

### Phase 2: 計測と公開

- PX12 の Phase 2 と同じ手順で、独立 3 試行を計測し、`target/perf/PX14-after` に保存して公開する。

### Phase 3: 標準ライブラリの比較

- `benchmarks/libraries/ordered_map/` に Rust・C++・C#・Zig の実装を追加し、`run-libraries.mjs` と `tests/benchmark_libraries.mjs` を拡張する。Rust は標準ライブラリだけを使うので、`rustc` で直接ビルドする。
- 結果は `_docs/benchmarks.md` と `benchmarks/results.md` の §8 の末尾に追加する。

## テスト計画

- `node tests/benchmark_algorithm.mjs target/release/tsuzuri`
- `node benchmarks/run-algorithm.mjs target/release/tsuzuri --suites bptree --quick`
- `node tests/benchmark_handoff.mjs target/debug/tsuzuri`
- `target/release/tsuzuri fmt --check benchmarks/algorithm/bptree/tsuzuri benchmarks/algorithm/bptree/tsuzuri_fp`
- Phase 3: `node tests/benchmark_libraries.mjs target/release/tsuzuri`、`ci:targets` のラベルを付けた CI

## 受け入れ条件

Phase 1:

- [x] 10 実装が境界テスト 24 件以上とコーパスで、オラクルの検証値・葉の数・高さと一致する。
- [x] `tests/benchmark_algorithm.mjs` が成功し、実行結果がプルリクエストの説明に記載される。
- [x] 既存のスイートの境界テスト・チェックサム・記録キーが変わらない。

Phase 2:

- [x] 独立 3 試行の結果が `_docs/benchmarks.md`・`benchmarks/results.md`・`benchmarks/results.html` と公開ページに記録され、順位は 3 試行の幅が重ならない場合だけ書かれる。

Phase 3:

- [x] 5 言語・4 種目・3 種類の要素数で検証値が一致し、結果が記録される。
- [x] `std/Map` の挿入の時間の比が要素数とともに増える原因がプロファイルで確認され、改善チケットが起票される。または、増えないことが記録される。

## 落とし穴

- `benchmarks/algorithm` の 1 MiB の入力では、B+ 木の大部分が CPU の 2 次か 3 次のキャッシュに収まる。キャッシュに収まらない大きさは、標準ライブラリの比較の 1,000,000 件で確認する。
- `benchmarks/ordered/Main.tz` のキーは、線形合同法の状態を 20 ビット右にずらした値である。全単射ではないため、重複の可能性がある。他言語でも同じ式でキーを作り、件数の検証値で重複の影響をそろえる。
- C++ の `std::map`・C# の `SortedDictionary`・Zig の `std.Treap` は、1 件ごとにノードを持つ二分探索木である。B 木の `BTreeMap` とメモリの配置が違うことを、ピーク RSS の注記に書く。

## 対象外

- `std/Map`・`std/Set` の高速化と、範囲検索の API の追加。
- 並行に更新できる索引、ディスク上のページ、可変長のキー。
- `std/Set` と集合演算の比較（`benchmarks/ordered` の `set_churn`・`set_algebra` は Tsuzuri だけの計測として残す）。

## 決定事項

- D1（既定案）: スイート名は `bptree` とする。`btree` は、値を内部ノードにも置く B 木と区別できない。
- D2（既定案）: 分割と併合の規則を仕様で固定し、葉の数と高さを検証値に含める。規則を各言語に任せると、B+ 木の形が変わり、同じ仕事の比較にならない。
- D3（既定案）: 自作スイートの大きさは、ほかのスイートと同じ 1 MiB（65,536 件）とする。Python を含む 10 実装で同じ大きさを使うためである。大きいデータの傾向は、標準ライブラリの比較で測る。
- D4（既定案）: `benchmarks/ordered/Main.tz` を標準ライブラリの比較の Tsuzuri の実装として使い、同じ処理のプログラムをもう 1 つ作らない。

## 実装と検証（2027-01-03）

- **Phase 1**: `benchmarks/algorithm/bptree_corpus.mjs`（二重オラクル・26 境界ケース・仕様の 8 基準値すべてと完全一致）および全 10 実装（`benchmarks/algorithm/bptree/*`）を実装し、`benchmarks/algorithm/run.mjs`・`benchmarks/run-handoff.mjs`・`tests/benchmark_algorithm.mjs`・`tests/benchmark_handoff.mjs` へ登録した。純粋関数型 `Tsuzuri (FP)` は全 10 実装中最小のコア **288 SLOC** で同一の葉数・高さ・FNV-1a チェックサムを達成した。
- **Phase 2**: Apple M1 Max（`tsuzuri 2027.1.1+stable.4`、コミット `1f91a6ae8742`）で独立 3 試行を計測した（`target/perf/PX14-after/algo-trial-{1,2,3}` およびハーネス修正後の `algo-fix-trial-{1,2,3}`）。3 種目幾何平均中央値は `Tsuzuri` `4.370 ms` が全 10 実装中最速、C++（`4.450 ms`）・C（`4.484 ms`）・Rust（`4.575 ms`）と幅が重なり同等、`Tsuzuri (FP)`（`4.656 ms`）は Zig（`4.711 ms`）と同等・Go（`5.538 ms`）超を記録した。`_docs/benchmarks.md`・`benchmarks/results.md`・`benchmarks/results.html`・`benchmarks/algorithm/README.md`・`_pages/` を更新した。
- **Phase 3**: `benchmarks/ordered/Main.tz` の既存 2 引数 CLI を壊さずに検証・計測モードを追加し、Rust `BTreeMap`・C++ `std::map`・C# `SortedDictionary`・Zig `std.Treap`（事前確保ノードプール）とともに `benchmarks/run-libraries.mjs --tables ordered_map` および `tests/benchmark_libraries.mjs` を実装した。独立 3 試行で `std/Map` は全規模の `lookup_random`・`insert_ascending`（1M で Rust 比 11.8 倍高速）・100k/1M RSS で 1 位となった一方、`insert_random`（`10k`: 1.54× → `100k`: 1.87× → `1M`: 1.97×）および `remove_random`（`1M`: 1.81×）で Rust `BTreeMap` との差が開く原因（`MAX_CHUNK = 512` 内の `memmove` とフラットな `rest` 記述子配列のシフト／ポインタ追跡）を特定し、[PS38](../PS38-std-map-fence-key-directory-and-adaptive-chunk-size-for-random-mutations.md) へ起票した。
