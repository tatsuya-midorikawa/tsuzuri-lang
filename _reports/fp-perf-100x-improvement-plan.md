# Tsuzuri 関数型スタイルの性能改善案（手続き型スタイルとの差の調査）

- **版**: 第 2 版（2026-12-30、技術レビュー反映・比較基準および中央値での再計測版）
- **目的**: Tsuzuri で同じ処理を関数型の書き方（高階関数、パイプライン、再帰、イミュータブルな値の受け渡し）で記述したときに、手続き型の書き方（`for`・`while`、`let mut`、`ref mut`）より遅くなる箇所を現行実装から洗い出し、原因と改善案を整理する。効果が 1% 未満の項目も除外せずに記載する。
- **範囲**: 調査と改善案の整理を対象とする。コンパイラ・標準ライブラリ（`std/`）・ベンチマークのコードは変更していない。
- **計測対象**: `main` のコミット `cc81dddd` からビルドした `tsuzuri 2026.12.30+stable.1`（リリースビルド）。Apple M1 Max、macOS `arm64`、`build -O3 --cpu generic --no-kg`。計測条件の詳細は付録 A に記載する。
- **既存の文書との関係**: [perf-100x-improvement-plan.md](perf-100x-improvement-plan.md) は他言語（C・C++・Go・Rust・Zig）との差を 4 軸で扱っているのに対し、本書は Tsuzuri 内での記述スタイルによる性能差のみを扱う。関数型と手続き型の差を縮めた過去の作業（PX07、PX08、PW04、PW06、PW07、PW08、PW32 およびその子チケット）は `_perfs/_completed/` に記録されており、本書はその後に残っている差を対象とする。
- **関連文書**: [../AGENTS.md](../AGENTS.md)・[../docs/benchmarks.md](../_docs/benchmarks.md)・[../docs/architecture.md](../_docs/architecture.md)・[../_features/GUIDE.md](../_features/GUIDE.md)（D-59、D-70、D-75、D-76）・[../_perfs/README.md](../_perfs/README.md)
- **プローブ**: 本調査で作成した計測プログラム、計測スクリプト、および IR 調査用のプローブは [fp-perf-100x-improvement-plan-probes.md](fp-perf-100x-improvement-plan-probes.md) に収録した。
- **表記**:
  - 「比」は、関数型の計測値を、同じ処理を手続き型で記述した基準の計測値で割った値である。1 より大きい場合は関数型が遅いことを示す。
  - 「バリアント」は、1 つの処理に対する 1 通りの実装パターンである。`グループ/バリアント` の形式で表記する（例: `lists/zip`）。
  - 数値と事実には次の根拠ラベルを付ける。

| 根拠ラベル | 意味 |
| --- | --- |
| 【実測】 | 本調査の計測値。独立した 3 試行の範囲で記載し、基準の範囲と重なる場合は「同等」と表記する（`docs/benchmarks.md` の記録の規約 4） |
| 【実測単発】 | 本調査の 1 試行のみの計測値 |
| 【IR 確認】 | 生成された LLVM IR または実行ファイルの逆アセンブル結果で確認した事実 |
| 【コード確認】 | コンパイラまたは標準ライブラリのソースコードで確認した事実（行番号は `main` `cc81dddd` 時点） |
| 【公開値】 | 完了済みチケット、`docs/benchmarks.md`、`benchmarks/results.md` に記録された値 |
| 【推定】 | 上記の根拠からの推定値（未計測） |
| 【未計測】 | 計測値なし |

---

## 0. 要点

### 0.1 結論

1. **性能差は記述パターンによって決まり、「手続き型より高速」から「スタックオーバーフローによる異常終了」まで分布している。** `build -O3` で計測した関数型の 174 バリアントの実行時間は次のように分類された【実測】（§2.1）。

   | 手続き型の基準に対する実行時間 | バリアント数 |
   | --- | ---: |
   | 基準より速い | 31 |
   | 同等（1.05 倍以下） | 59 |
   | 1.05〜2 倍 | 26 |
   | 2〜10 倍 | 37 |
   | 10〜100 倍 | 15 |
   | 100 倍以上 | 5 |
   | 完走しない（スタックオーバーフローのトラップ） | 1 |

   計測対象のバリアントは性能差が生じるケースを探索するために選定したものであり、この分布は実アプリケーションの平均を表すものではない。

2. **100 倍以上の改善が見込めるのは、時間計算量が悪化する書き方とスタックオーバーフローで完走しない書き方（分類 A の 7 件）のみである。** 性能差が要素数やキャプチャ対象のサイズに比例して拡大するため、入力サイズが大きいほど改善倍率も大きくなる。

   | 書き方 | 現状の時間比 | 改善案 |
   | --- | ---: | --- |
   | `own` なしのコールバック引数に、4,096 要素の配列をキャプチャしたラムダ式を渡す | 13,173〜14,470 | FP-A03 |
   | `(Array.map f xs)[i]`（N = 10,000） | 8,317〜8,874 | FP-A06 |
   | `Array.map \|> Array.take k \|> Array.sum`（N = 10,000） | 3,043〜3,160 | FP-A06 |
   | `Array.append acc [v]` を `fold` で反復処理する（N = 20,000） | 1,907〜2,137 | FP-A01 |
   | 文字列補間 `$"{acc},{v}"` を `fold` で反復処理する（N = 20,000） | 114〜119 | FP-A02 |
   | リストを再構築する非末尾再帰、`ref [\|T\|]` を分解する再帰（N = 1,000,000） | 完走しない | FP-A04、FP-A05 |

3. **計算量が悪化しないケースでは、改善の上限は現状の手続き型との比に一致する。** 10〜100 倍のバリアントは、`Seq`、`List` モジュールの標準ライブラリ関数、`Array.collect`・`windowed`・`partition`、引数で受け取った関数値を標準ライブラリの高階関数へ渡すパターン、継続渡しスタイル（CPS）である（§2.3）。2〜10 倍のバリアントは、ループ融合が適用されないパイプライン、`Result` 型に格納した状態の受け渡し、条件分岐を伴うレコード更新、二分探索木の再帰操作などである（§2.4）。4.C〜4.L にバリアントごとの現状の比と改善案を記載した。

4. **ループ融合とコールバック特殊化が適用される書き方は、すでに手続き型と同等以上の速度で動作する。** `Array.filter |> Array.map |> Array.fold`、ラムダ式や部分適用を標準ライブラリの高階関数へ渡すパターン、`>>` による関数合成、アキュムレータ引数を持つ末尾再帰、`Iter` のパイプライン、`Maybe`／`Result` の連鎖がこれに該当する（§2.7）。この領域に大幅な高速化の余地はない。

5. **ビルド条件が変わると、`-O3` で同等だった書き方にも性能差が生じる。** 関数型コードを手続き型と同等のループへ変換するフロントエンド最適化パスが、フラグや最適化レベルによって無効になるためである（§2.5、分類 B）。

   | ビルド条件 | 命令数比の幾何平均 | 2 倍以上のバリアント数（完走しないものを含む） |
   | --- | ---: | ---: |
   | 既定（`build -O3`） | 1.96 | 59（全 174 バリアント） |
   | `--trap-info`（`tsuzuri run` の既定） | 2.27 | 76（全 174 バリアント） |
   | `-g` | 2.33 | 78（全 174 バリアント） |
   | `-O0`（`tsuzuri test` の既定） | 4.41 | 129（全 174 バリアント） |

   `-O0` での実行時間比の幾何平均は 4.13 であり、最大は `seq/seq-map-filter` の 61.24〜61.59、`take/iter-enum-take` の 60.90〜61.53 である。

6. **アプリケーション規模のベンチマークでの実行時間差は 1.2〜1.4 倍であり、改善案をすべて適用した場合の上限は「手続き型と同等」である。** deflate・regex・dijkstra の関数型実装は、手続き型実装の 1.33 倍・1.18 倍・1.36 倍の実行時間となっている【公開値】（§2.8）。アプリケーション全体で 100 倍の高速化にはならない。

7. **効果が 1% 未満の改善案もすべて一覧に収録した。** 改善案は計 238 件であり、見込み効果が「微」（1% 未満）および「小」（1〜10%）の項目も除外していない。この規模の差分は実行時間ではばらつきに埋もれるため、実行命令数と生成 IR の差分で検証する手順を FP-N04 に定義した。

### 0.2 改善案の件数

| 分類 | 内容 | 件数 |
| --- | --- | ---: |
| A | 計算量が悪化する書き方と完走しない書き方 | 7 |
| B | ビルド条件によって最適化が無効になるケース | 7 |
| C | 関数値とクロージャ | 25 |
| D | コレクションパイプラインのループ融合 | 27 |
| E | 再帰・パターンマッチ・代数的データ型 | 23 |
| F | 所有権と状態の受け渡し | 13 |
| G | `Seq` と `Iter` | 14 |
| H | `List` | 21 |
| I | `Array` と `Vec` | 27 |
| J | `Map`・`Set`・`HashMap`・`HashSet` | 15 |
| K | 文字列・`Maybe`／`Result`・`IO`・その他の標準ライブラリ | 23 |
| L | アロケータとランタイム | 10 |
| M | コード生成の細部 | 11 |
| N | 計測基盤と診断 | 15 |
| 計 | | 238 |

### 0.3 「100 倍」に届く範囲

| 対象 | 現状の差（`build -O3` の実行時間） | 改善後の見込み |
| --- | --- | --- |
| 計算量が悪化する書き方（FP-A01〜A03、A06、A07） | 114〜14,500 倍（要素数やサイズに比例して拡大） | 線形時間または定数時間に改善され、手続き型と同水準になる（100 倍以上の改善） |
| スタックオーバーフローで完走しない書き方（FP-A04、A05） | 要素数 1,000,000 でトラップ | ループ化またはスタック拡張により完走する |
| `Seq`、`List` の標準ライブラリ関数、`Array.collect`・`windowed`・`partition`、未解決の関数値、継続渡し | 10〜40 倍 | 現状の比が上限（最大 10〜40 倍の改善） |
| ループ融合が適用されないパイプライン、`Result` 等に格納した状態、二分探索木の再帰など | 2〜10 倍 | 現状の比が上限（最大 2〜10 倍の改善） |
| アロケータの高速パス、可変長ビルダ、連想コレクションなど | 1.05〜2 倍 | 現状の比が上限 |
| ループ融合と特殊化が適用される書き方 | 0.09〜1.05 倍 | 改善の余地なし |
| `-O0`・`--trap-info`・`-g` 指定時のビルド | 命令数比の幾何平均 4.41・2.27・2.33 | 既定の `-O3` ビルドと同等の比まで縮小 |
| アプリケーション規模（deflate・regex・dijkstra） | 1.18〜1.36 倍 | 1.0 倍（手続き型と同等）が上限 |

---

## 1. 調査の方法

### 1.1 計測

- **対象**: 既存のスタイル比較ベンチマーク `benchmarks/styles`（26 グループ）と、本調査で追加した 48 グループを対象とした。各グループは同一の処理を手続き型の基準実装と 1 つ以上の関数型バリアントで記述し、命令数計測・時間計測の双方で出力されるチェックサムが一致することを検証している。追加したグループの内訳は、関数値（`hof`・`hof-cps`・`callback`・`table`）、リスト（`lists`・`lists-owned`）、連想コレクション（`count`・`histogram`・`distinct`）、文字列（`split`・`upper`・`concat`・`format`・`format-fold`）、二分探索木（`bst-*`・`reuse`）、遅延イテレータ（`range`・`take`・`find`）、レコード配列（`move`・`weighted`・`partition`・`pairwise`・`flat`・`sort`・`rev-append`）、複数回走査と状態受け渡し（`stats3`・`fsum`・`fdot`・`result`・`push`・`push-append`・`qsort`・`state`・`state-inline`・`state-result`・`pipe`）、ループ融合が適用されないパイプライン（`fuse-*`）である。
- **指標**:
  - 命令数: `/usr/bin/time -l` で取得した実行命令数から入力データ生成のみのモード（セットアップ）の命令数を差し引き、要素数と反復回数で割った値（命令/要素）。
  - 実行時間: カーネル部分の実行時間が約 300 ms になるよう反復回数を調整し、3 サンプルの中央値から入力データ生成のみのモード（5 サンプルの中央値）を差し引いた値（ns/要素、`docs/benchmarks.md` 記録の規約 4 に準拠）。
  - 解放回数: `--allocator system` を付与してビルドし、`free` 呼び出し回数を `benchmarks/handoff/free_probe.c` で計測した 1 反復あたりの回数。
  - 最大 RSS: `/usr/bin/time -l` で取得したピーク RSS。
- **試行**: 命令数と実行時間は、バイナリのビルドからやり直す独立した 3 試行で計測した。比は 3 試行の範囲で記載し、関数型バリアントの範囲と基準の範囲が重なる場合は「同等」と記載する。
- **要素数**: グループごとの要素数は付録 B に示す。`-O0` の計測では、本調査で追加したグループの要素数を `-O3` の 1/4 に縮小した。既存の `benchmarks/styles` のグループは、`-O0` の命令数を `-O3` と同じ要素数（1,000,000）で計測し、`-O0` の実行時間を 1/4 の要素数で計測した。
- **ビルド条件**: 既定のビルドオプションは `build -O3 --cpu generic --no-kg` とした。これに加えて `--trap-info`、`-g`、`--lto full`、`--lto thin` をそれぞれ単独で追加した条件および `-O0` で命令数を計測した。実行時間は既定条件（`-O3`）と `-O0` で計測した。
- **計測環境**: macOS `arm64` の 1 環境のみで実施した。Linux、x86-64、Windows、WebAssembly は【未計測】である。

### 1.2 コードの調査

コンパイラと標準ライブラリを次の 5 領域に分けて精査した。各領域で小規模なプローブを `--emit llvm` で出力し、`clang -O3` 適用後の最適化済み LLVM IR を確認した。

| 領域 | 調査範囲 | 対応する改善案 |
| --- | --- | --- |
| 関数値 | クロージャ表現、呼び出しアダプタ、コールバック特殊化、型付き IR 簡約パスのインライン展開 | 4.C |
| パイプライン | ループ融合則、エフェクト・副作用判定、`Iter`・`Seq` | 4.D、4.G |
| 再帰とデータ構造 | 自己末尾再帰のループ変換、セル再利用、`match` のコード生成、インプレース更新規約 | 4.E、4.F |
| 標準ライブラリ | `List`・`Array`・`Vec`・`Seq`・`Iter`・`Maybe`・`Result`・`Map`・`Set`・`HashMap`・`HashSet`・`String`・`Utf8String` 等の関数実装 | 4.H〜4.K |
| 過去の改善履歴 | 完了済みチケットで実装された機構、残存課題、採用を見送った設計案 | §6 |

【IR 確認】と【コード確認】には次の前提と制約がある。

- 4.C〜4.K の【IR 確認】は、`--emit llvm` で出力された IR（システムアロケータの `malloc` を使用）を単一モジュールとして `clang -O3` で最適化した結果に基づいている。既定の実行ファイルは `small` アロケータを使用し（FP-L01）、条件によって自動 ThinLTO で複数モジュールに分割される（FP-B07）ため、最終的な実行ファイルの機械語とは異なる場合がある。実行ファイルの逆アセンブルで確認した項目（FP-L01）はその旨を明記した。
- IR の調査には、GE12 と GE16 が `main` にマージされる前の開発用ビルド（`target/debug/tsuzuri`）を使用した。調査用の 39 個のプローブ（[fp-perf-100x-improvement-plan-probes.md](fp-perf-100x-improvement-plan-probes.md) の第 4 章）を `main` `cc81dddd` のリリースビルドでも出力して比較した結果、38 個は生成 IR が一致した。残る 1 個（`fusion/p7`）の差異は GE16 による `Iter.to_vec` の実装変更のみであり、`Iter.to_array` に関する記述（FP-G07、FP-G08）は変更後のコードと `main` での実測値で確認した。
- 標準ライブラリ関数の実装に関する【コード確認】（4.H〜4.K）はソースコード読解に基づくものであり、プローブに含まれない個別関数の命令数は計測していないため、改善見込みは【推定】としている。

---

## 2. 現状の計測結果

全バリアントの計測値は付録 B に掲載する。本章の表における「時間比」と「命令数比」は、特記がない限り `build -O3` での値である【実測】。「解放/反復」は 1 反復あたりの非 null ポインタに対する `free` 呼び出し回数であり、中間コレクションやクロージャ環境のヒープ確保回数の指標となる。「改善案」は §4 の提案 ID を示す。

### 2.1 ビルド条件ごとの分布

関数型のバリアント（要素数スケーリング確認用の `list-scaling` と特殊化上限確認用の `budget-*` を除く）を、手続き型の基準に対する比で分類した。幾何平均は、「同等」と判定されたバリアントを 1.0 として、完走したバリアントのみで算出した。

| ビルド条件と指標 | バリアント数 | 基準より速い | 同等（1.05 倍以下） | 1.05〜2 倍 | 2〜10 倍 | 10〜100 倍 | 100 倍以上 | 完走しない | 幾何平均 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `build -O3`、実行時間 | 174 | 31 | 59 | 26 | 37 | 15 | 5 | 1 | 1.98 |
| `build -O3`、命令数 | 174 | 20 | 61 | 34 | 44 | 10 | 4 | 1 | 1.96 |
| `--lto full`、命令数 | 174 | 25 | 57 | 35 | 43 | 9 | 4 | 1 | 1.90 |
| `--lto thin`、命令数 | 174 | 22 | 58 | 35 | 43 | 11 | 4 | 1 | 1.97 |
| `--trap-info`（`tsuzuri run` の既定）、命令数 | 174 | 20 | 38 | 40 | 61 | 10 | 4 | 1 | 2.27 |
| `-g`、命令数 | 174 | 20 | 38 | 38 | 63 | 10 | 4 | 1 | 2.33 |
| `-O0`、実行時間 | 174 | 23 | 8 | 25 | 77 | 35 | 4 | 2 | 4.13 |
| `-O0`、命令数 | 174 | 15 | 3 | 27 | 97 | 26 | 3 | 3 | 4.41 |

対象バリアントは性能差が生じるパターンを網羅するために選定したものであり、幾何平均は一般的なプログラムの平均速度差を示すものではない。ビルド条件間の比較（`-O3` に対する `-O0` での乖離幅など）および改善前後の比較指標として使用する。

### 2.2 完走しないバリアントと 100 倍以上のバリアント

スタックオーバーフローのトラップにより完走しないバリアントは次のとおりである。

| バリアント | 関数型の書き方 | N | 完走しないビルド条件 | 結果 | 改善案 |
| --- | --- | ---: | --- | --- | --- |
| sum-recursion/nontail | 非末尾再帰 `xs[i] + f (i + 1)` | 1,000,000 | `-O0` | トラップ（スタックオーバーフロー） | FP-A04 |
| list-scaling@1000000/ref-pattern | `ref [\|T\|]` を `v :: rest` で分解する再帰 | 1,000,000 | 既定（`-O3`）、`-O0` | トラップ（スタックオーバーフロー） | FP-A05 |
| lists-owned/map-rec | `List.cons (f v) (map_rec f rest)` の後に `fold` | 1,000,000 | 既定（`-O3`）、`--trap-info`、`-g`、`-O0` | トラップ（スタックオーバーフロー） | FP-A04 |
| lists-owned/sum-rec | 所有リストに対する非末尾再帰 `f v + sum_rec rest` | 1,000,000 | `-O0` | トラップ（スタックオーバーフロー） | FP-A04、FP-H03 |

表の N は `-O3` での要素数である。`lists` の `-O0` はその 1/4（250,000）で計測した。

基準に対して 100 倍以上の実行時間を要したバリアントは次のとおりである。

| バリアント | 関数型の書き方 | 時間比 | 命令数比 | 解放/反復 | 改善案 |
| --- | --- | ---: | ---: | ---: | --- |
| table/read-capture | 同じラムダ式を `own` なしのコールバック引数へ渡す | 13,173〜14,470 | 4,079〜4,178 | 100,000 | FP-A03、FP-C02、FP-C03 |
| fuse-pick/map-index | `(Array.map f xs)[i]` | 8,317〜8,874 | 11,087〜15,075 | 1 | FP-A06、FP-D09 |
| fuse-prefix/map-take | `Array.map \|> Array.take k \|> Array.sum` | 3,043〜3,160 | 1,823〜1,883 | 2 | FP-A06、FP-D09 |
| push-append/append-fold | `Array.append acc [v]` を `fold` で反復処理する | 1,907〜2,137 | 698〜959 | 10,000 | FP-A01 |
| format-fold/format-fold | 文字列補間 `$"{acc},{v}"` を `fold` で反復処理する | 114〜119 | 27.36〜27.47 | 19,997 | FP-A02 |

`push-append/append-fold` と `format-fold/format-fold` は N = 20,000、`fuse-prefix/map-take` と `fuse-pick/map-index` は N = 10,000、`table/read-capture` はキャプチャ対象配列が 4,096 要素での計測値である。なお `fuse-pick` は 1 反復あたりの参照要素数が 1 個であるため、基準 `fuse-pick/imp` の時間は配列添字参照とモード分岐ループ 1 反復分の定数時間（約 1.1 ns/反復）を表し、`map-index` は全 N 要素の配列生成時間（N に比例）を表す。いずれも性能差が入力要素数またはキャプチャサイズに比例して拡大するため、特定の N における倍率自体に固定的な意味はない（§4.A）。

### 2.3 10〜100 倍のバリアント

| バリアント | 関数型の書き方 | 時間比 | 命令数比 | 解放/反復 | 改善案 |
| --- | --- | ---: | ---: | ---: | --- |
| flat/collect | `Array.collect \|> Array.sum` | 37.05〜39.74 | 53.73〜56.84 | 1,000,006 | FP-D11 |
| pairwise/windowed | `Array.windowed 2 \|> Array.fold` | 23.31〜23.60 | 16.76〜17.34 | 1,000,000 | FP-D12 |
| lists/fold-back | `List.fold_back` | 19.99〜20.34 | 14.29〜14.54 | 4 | FP-H06、FP-B07 |
| partition/partition | `Array.partition` の後に 2 回合計する | 15.83〜16.51 | 9.31〜10.56 | 8 | FP-D11、FP-L04 |
| pairwise/pairwise | `Array.pairwise \|> Array.fold` | 12.62〜16.71 | 7.61〜8.49 | 1 | FP-D12、FP-L04 |
| lists/zip | `List.zip` の後に `fold` | 13.13〜15.65 | 7.38〜8.18 | 4 | FP-H05、FP-L04 |
| fuse-len/iter-count | `Iter.slice \|> Iter.map \|> Iter.filter \|> Iter.count` | 13.87〜14.11 | 12.54〜12.56 | 0 | FP-G07 |
| lists/indexed | `List.indexed \|> List.fold` | 13.03〜13.30 | 6.50〜7.20 | 3 | FP-H05、FP-L04 |
| callback/param-direct | 引数で受け取った関数値を `Array.fold` へ渡す | 13.00〜13.31 | 14.91〜14.97 | 1,000,000 | FP-C06、FP-C01 |
| callback/param-wrapped | 引数で受け取った関数値をラムダ式でラップして `Array.fold` へ渡す | 12.46〜12.57 | 9.38〜9.41 | 0 | FP-C04、FP-B07 |
| lists/choose-sum | `List.choose \|> List.sum` | 10.89〜11.26 | 8.08〜8.20 | 265 | FP-H02 |
| hof-cps/cps | 継続渡しスタイル（CPS）の再帰 | 10.99〜11.08 | 10.22〜10.39 | 100,000 | FP-C09、FP-C01、FP-L02 |
| rev-append/rev-append | `Array.rev`・`Array.append`・`Array.mapi`・`Array.sum` | 10.48〜11.63 | 5.34〜6.00 | 2 | FP-D11、FP-D09、FP-L04 |
| range/seq-unfold | `Seq.unfold \|> Seq.filter \|> Seq.map` を `for` で走査する | 10.65〜10.70 | 20.39〜20.44 | 3 | FP-G01、FP-G03 |
| seq/seq-map-filter | `Array.to_seq \|> Seq.filter \|> Seq.map` を `for` で走査する | 9.89〜10.24 | 22.14 | 3 | FP-G01 |

### 2.4 1.05〜10 倍のバリアント

2〜10 倍のバリアントは次のとおりである。

| バリアント | 関数型の書き方 | 時間比 | 命令数比 | 解放/反復 | 改善案 |
| --- | --- | ---: | ---: | ---: | --- |
| list-map/mapi-fold | `List.mapi \|> List.fold` | 8.78〜9.00 | 6.75 | 262 | FP-H02 |
| sum-recursion/divide-conquer | 分割統治による再帰 | 8.59〜8.91 | 11.49〜11.76 | 0 | FP-E02 |
| fuse-len/filter-len | `Array.filter \|> Array.len` | 8.40〜9.04 | 5.43〜5.45 | 3 | FP-D04 |
| upper/chars-filter | `String.chars \|> Array.filter \|> Array.len` | 6.95〜7.00 | 5.64〜5.69 | 2 | FP-K02、FP-D04 |
| find/map-find | `Array.map \|> Array.find_index` | 5.82〜5.96 | 3.94 | 1 | FP-A06、FP-D09 |
| distinct/set-fold | `Set.insert` を `fold` で反復処理する | 5.09〜5.37 | 2.53 | 193 | FP-J06、FP-J07、FP-J10 |
| hof/user-combinators | 利用者定義の `my_map` 2 回と再帰版 `my_fold` | 4.24〜4.49 | 2.40〜2.55 | 2 | FP-C21、FP-D14 |
| lists/map-filter-sum | `List.map \|> List.filter \|> List.sum` | 4.12〜4.31 | 3.80〜3.87 | 1 | FP-H01、FP-B07 |
| max/map-max | `Array.map \|> Array.max` | 3.79〜3.84 | 2.67 | 0 | FP-D19 |
| range/iter-unfold | `Iter.unfold` で範囲列を生成する | 3.77〜3.81 | 4.28〜4.29 | 0 | FP-C24 |
| callback/strategy | クロージャを格納したレコードを借用で渡す | 3.36〜3.40 | 3.34〜3.35 | 0 | FP-C07 |
| list-map/map-fold | `List.map \|> List.fold` | 3.08〜3.52 | 2.19 | 1 | FP-H01、FP-B07 |
| fuse-table/map-fold-table | `Array.map \|> Array.fold`（消費側が配列を添字参照する） | 3.25〜3.31 | 2.26 | 1 | FP-D01 |
| lists-owned/map-acc-rev | `List.cons` で逆順に先頭へ追加し、`List.rev` の後に `fold` | 3.23〜3.32 | 3.98〜4.16 | 263 | FP-A01、FP-H04 |
| fuse-for/acc-first | アキュムレータ変数を `let ys` より前に宣言する | 3.16〜3.25 | 2.36〜2.37 | 1 | FP-D02 |
| lists/rev-fold | `List.rev \|> List.fold` | 3.15〜3.25 | 2.08〜2.15 | 1 | FP-H01、FP-H04 |
| list-reduce/pipeline | `List.filter \|> List.map \|> List.fold` | 3.07〜3.27 | 3.02 | 5 | FP-H01、FP-B07 |
| fuse-for/for-call | `for y in Array.map f xs` | 3.10〜3.20 | 2.36〜2.37 | 1 | FP-D02 |
| state-result/result-rec | `Result<S, string>` を返すステップ関数の再帰 | 3.03〜3.12 | 3.79〜3.80 | 0 | FP-F02 |
| fuse-prefix/take-map | `Array.take k \|> Array.map \|> Array.sum` | 2.99〜3.06 | 2.26〜2.31 | 1 | FP-D09 |
| state-result/result-fold | `Result.bind` を `fold` で反復処理する | 2.93〜2.99 | 3.79〜3.80 | 0 | FP-F02 |
| lists/to-array | `List.to_array` の後に `Array.fold` | 2.88〜2.91 | 2.07〜2.13 | 1 | FP-H08 |
| qsort/filter-append | `filter` と `append` による関数型クイックソート | 2.79〜2.89 | 3.83 | 806,182 | FP-I27 |
| stats/record-with | `if c then { s with f = v } else s` を重ねる `fold` | 2.66〜2.95 | 2.50〜2.52 | 0 | FP-F03 |
| stats3/three-passes | `Array.min`・`Array.max`・`Array.sum` を個別に呼び出す | 2.67〜2.68 | 2.30〜2.31 | 0 | FP-D08 |
| take/array-take | `Array.take \|> Array.mapi \|> Array.sum` | 2.63〜2.70 | 1.82〜1.83 | 1 | FP-D09 |
| upper/iter-chars | `Iter.chars \|> Iter.filter \|> Iter.count` | 2.57〜2.59 | 4.36〜4.39 | 0 | FP-G07、FP-B07 |
| fuse-build/iter-to-array | `Iter.slice \|> Iter.map \|> Iter.to_array` | 2.46〜2.64 | 3.11〜3.12 | 4 | FP-G08、FP-G07 |
| fuse-init/init-sum | `Array.init n f \|> Array.sum` | 2.42〜2.64 | 1.68〜1.69 | 1 | FP-D06 |
| split/split-ranges | `Iter.split_ranges \|> Iter.map \|> Iter.filter \|> Iter.fold` | 2.48〜2.49 | 1.63〜1.64 | 0 | FP-K04 |
| state-result/maybe-rec | `Maybe<S>` を返すステップ関数の再帰 | 2.24〜2.34 | 3.33 | 0 | FP-F02 |
| bst-sum/insert-sum | 再帰的共用体の二分探索木へ `fold` で挿入し、再帰で合計する | 2.14〜2.39 | 2.12 | 200,000 | FP-E01、FP-L02、FP-L05 |
| lists/item | `List.item i xs` を再帰で走査する | 2.20〜2.27 | 3.75〜3.81 | 0 | FP-H07 |
| bst-map/insert-map-sum | 二分探索木を構築し、全キーを変換して再構築した後に合計する | 2.20〜2.26 | 2.20 | 200,000 | FP-E01、FP-L02、FP-L05 |
| stats3/three-folds | `Array.fold` を 3 回実行する | 2.09〜2.13 | 1.33 | 0 | FP-D08 |
| upper/chars-count | `String.chars \|> Array.count` | 2.04〜2.07 | 3.05〜3.07 | 0 | FP-K01 |
| callback/chosen | 実行時の条件で選択したクロージャ | 2.03〜2.04 | 2.17〜2.18 | 0 | FP-C05 |

1.05〜2 倍のバリアントは次のとおりである。

| バリアント | 関数型の書き方 | 時間比 | 命令数比 | 解放/反復 | 改善案 |
| --- | --- | ---: | ---: | ---: | --- |
| bst-height/insert-height | 二分探索木を構築し、再帰で高さを求める | 1.83〜2.15 | 1.98 | 200,000 | FP-E01、FP-L02、FP-L05 |
| state/fold | 104 バイトの状態を `Array.fold` で受け渡す | 1.88〜1.90 | 2.56〜2.57 | 0 | FP-F01 |
| fuse-array/map-filter | `Array.map \|> Array.filter` による配列生成 | 1.82〜1.84 | 1.64 | 4 | FP-D03 |
| fuse-three/three-maps | `Array.map` 3 段による配列生成 | 1.73〜1.83 | 1.40 | 2 | FP-D03 |
| split/split | `String.split \|> Array.mapr \|> Array.filter \|> Array.sum` | 1.70〜1.71 | 1.19 | 1 | FP-K03 |
| count/map-get-insert | `Map.get` と `Map.insert` を `fold` で反復処理する | 1.68〜1.71 | 1.58 | 1 | FP-J09 |
| push/cons-rev | `List.cons` を `fold` で反復処理し、`List.rev` と `List.to_array` で変換する | 1.67〜1.72 | 1.69〜1.72 | 141 | FP-A01、FP-H04 |
| move/owned | 以降参照しない所有配列に対する `Array.map` | 1.66〜1.71 | 1.65〜1.71 | 2 | FP-D17 |
| distinct/distinct | `Array.map \|> Array.distinct \|> Array.len` | 1.60〜1.66 | 0.89〜0.90 | 18 | FP-I12 |
| weighted/tuples | タプルへ射影してから `fold` | 1.60〜1.65 | 1.80〜1.81 | 0 | FP-D26 |
| reuse/guard | 引数をそのまま返すガード付き分岐を持つ二分探索木への挿入 | 1.40〜1.72 | 3.04 | 4,141,858 | FP-E03 |
| distinct/sort-runs | ソート後に連続する重複を除いて数える | 1.51〜1.56 | 2.11〜2.13 | 3 | FP-I16 |
| reuse/helper | ヘルパ関数でノードを構築する二分探索木への挿入 | 1.38〜1.55 | 2.61 | 4,141,858 | FP-E03 |
| lists-owned/sum-rec | 所有リストに対する非末尾再帰 `f v + sum_rec rest` | 1.37〜1.38 | 2.02〜2.12 | 1 | FP-A04、FP-H03 |
| filter-build/filter-map | `Array.filter \|> Array.map` による配列生成 | 1.33〜1.37 | 1.17 | 3 | FP-D15 |
| build/init | `Array.init` による配列生成 | 1.30〜1.40 | 1.30 | 1 | FP-L01 |
| count/hash-fold | `HashMap` を値渡しで更新する `fold` | 1.33〜1.34 | 1.32 | 2 | FP-J01、FP-J02 |
| filter-build/choose | `Array.choose` による配列生成 | 1.28〜1.38 | 1.17 | 3 | FP-D15 |
| build/mapi | `Array.mapi` による配列生成 | 1.31〜1.32 | 1.30 | 1 | FP-L01 |
| fuse-build/map | `Array.map` による配列生成 | 1.22〜1.31 | 1.29 | 1 | FP-L01 |
| range/iter-step | `Iter.range \|> Iter.step_by 2 \|> Iter.map \|> Iter.fold` | 1.24〜1.26 | 1.07 | 0 | FP-G10 |
| bsearch/rec | 再帰による二分探索 | 1.20〜1.21 | 1.10 | 0 | FP-E23、FP-B07 |
| result/array | `Result` の配列を生成してから `fold` | 1.17〜1.19 | 1.22 | 0 | FP-D07 |
| table/let-capture | 配列をキャプチャしたクロージャを `let` で束縛する | 1.10〜1.13 | 1.02〜1.04 | 1 | FP-C08、FP-B07 |
| take/iter-zip | 範囲とスライスの `Iter.zip` | 1.10〜1.12 | 1.54 | 0 | FP-G09、FP-B03 |
| take/iter-enum-take | `Iter.slice \|> enumerate \|> take \|> filter \|> map \|> fold` | 1.10〜1.12 | 1.54 | 0 | FP-G09、FP-B03 |

### 2.5 ビルド条件による違い

`--trap-info`（`tsuzuri run` の既定）、`-g`、`-O0`（`tsuzuri test`・`repl`・`script` の既定）、および自動 ThinLTO では、`-O3` で手続き型と同等だったバリアントにも性能差が生じる。各条件の詳細と原因は §4.B に、全バリアントの数値は付録 B.3・B.4 に示す。主な傾向は次のとおりである【実測】。

- `--trap-info` 指定時は、標準ライブラリ関数を含むパイプラインのループ融合が適用されなくなる。`reduce/pipeline-fold` の命令数比は 0.86 → 2.20〜2.21、`weighted/filter-map-sum` は同等 → 7.04、`lists/map-filter-sum` は 3.80〜3.87 → 8.85〜9.54 に悪化する。
- `-g` 指定時は、型付き IR の簡約パスとループ融合に加え、大型所有値のインプレース更新規約が無効になる。`state-builder/state-ce` は 1.14 → 16.32〜16.36、`hof/compose5` は 1.00〜1.01 → 11.96〜11.97、`state/rec` は同等 → 3.88〜3.91 に増加する。
- `-O0` 指定時は、`Iter` や `Seq` のパイプライン、`Maybe`／`Result` の連鎖、利用者定義のコンピュテーション式ビルダが実行時間で 10〜61 倍になる。非末尾再帰（`sum-recursion/nontail`、`lists-owned/sum-rec`）は、`-O3` では LLVM の末尾再帰除去によってループへ変換されるが、`-O0` ではスタックオーバーフローでトラップする。
- 自動 ThinLTO によるコード生成単位（CGU）分割の有無によって、同一のフロントエンド IR から異なる機械語が生成される。`callback/param-wrapped` の命令数比は既定ビルドで 9.38〜9.41 だが、`--lto full` では 0.83 になる（FP-B07）。
- 反対に、`-g` や `--lto full` のほうが命令数比が小さくなるバリアントも存在する（`fuse-len/iter-count` は既定 12.54〜12.56 に対し `-g` で同等、`lists/fold-back` は既定 14.29〜14.54 に対し `--lto full` で 4.25〜4.42）。簡約パスが標準ライブラリ関数の一部のみをインライン展開した中間形（FP-G07）や、ThinLTO の CGU 分割境界（FP-B07）が LLVM バックエンドのインライン展開を阻害している。

### 2.6 命令数比と時間比が乖離するバリアント

時間比を命令数比で割った値が 1.5 以上または 1/1.5 以下のバリアントは次のとおりである。

| バリアント | 関数型の書き方 | 時間比 | 命令数比 | 時間比 ÷ 命令数比 |
| --- | --- | ---: | ---: | ---: |
| format-fold/format-fold | 文字列補間 `$"{acc},{v}"` を `fold` で反復処理する | 114〜119 | 27.36〜27.47 | 4.25 |
| table/read-capture | 同じラムダ式を `own` なしのコールバック引数へ渡す | 13,173〜14,470 | 4,079〜4,178 | 3.34 |
| push-append/append-fold | `Array.append acc [v]` を `fold` で反復処理する | 1,907〜2,137 | 698〜959 | 2.47 |
| distinct/set-fold | `Set.insert` を `fold` で反復処理する | 5.09〜5.37 | 2.53 | 2.07 |
| rev-append/rev-append | `Array.rev`・`Array.append`・`Array.mapi`・`Array.sum` | 10.48〜11.63 | 5.34〜6.00 | 1.95 |
| lists/indexed | `List.indexed \|> List.fold` | 13.03〜13.30 | 6.50〜7.20 | 1.92 |
| lists/zip | `List.zip` の後に `fold` | 13.13〜15.65 | 7.38〜8.18 | 1.85 |
| distinct/distinct | `Array.map \|> Array.distinct \|> Array.len` | 1.60〜1.66 | 0.89〜0.90 | 1.82 |
| pairwise/pairwise | `Array.pairwise \|> Array.fold` | 12.62〜16.71 | 7.61〜8.49 | 1.81 |
| hof/user-combinators | 利用者定義の `my_map` 2 回と再帰版 `my_fold` | 4.24〜4.49 | 2.40〜2.55 | 1.76 |
| concat/concat | `String.concat` | 0.21 | 0.13 | 1.70 |
| fuse-prefix/map-take | `Array.map \|> Array.take k \|> Array.sum` | 3,043〜3,160 | 1,823〜1,883 | 1.67 |
| partition/partition | `Array.partition` の後に 2 回合計する | 15.83〜16.51 | 9.31〜10.56 | 1.63 |
| count/count-by | `Array.count_by` | 同等 | 0.62〜0.63 | 1.61 |
| fuse-len/filter-len | `Array.filter \|> Array.len` | 8.40〜9.04 | 5.43〜5.45 | 1.60 |
| stats3/three-folds | `Array.fold` を 3 回実行する | 2.09〜2.13 | 1.33 | 1.58 |
| split/split-ranges | `Iter.split_ranges \|> Iter.map \|> Iter.filter \|> Iter.fold` | 2.48〜2.49 | 1.63〜1.64 | 1.52 |
| lists/rev-fold | `List.rev \|> List.fold` | 3.15〜3.25 | 2.08〜2.15 | 1.51 |
| list-map/map-fold | `List.map \|> List.fold` | 3.08〜3.52 | 2.19 | 1.51 |
| fuse-pick/map-index | `(Array.map f xs)[i]` | 8,317〜8,874 | 11,087〜15,075 | 0.66 |
| lists-owned/sum-rec | 所有リストに対する非末尾再帰 `f v + sum_rec rest` | 1.37〜1.38 | 2.02〜2.12 | 0.66 |
| option-chain/maybe-match | `Maybe` を返す 2 段の処理を入れ子の `match` で連結する | 0.70〜0.71 | 1.12 | 0.63 |
| lists/item | `List.item i xs` を再帰で走査する | 2.20〜2.27 | 3.75〜3.81 | 0.59 |
| upper/iter-chars | `Iter.chars \|> Iter.filter \|> Iter.count` | 2.57〜2.59 | 4.36〜4.39 | 0.59 |
| reuse/helper | ヘルパ関数でノードを構築する二分探索木への挿入 | 1.38〜1.55 | 2.61 | 0.56 |
| range/seq-unfold | `Seq.unfold \|> Seq.filter \|> Seq.map` を `for` で走査する | 10.65〜10.70 | 20.39〜20.44 | 0.52 |
| reuse/guard | 引数をそのまま返すガード付き分岐を持つ二分探索木への挿入 | 1.40〜1.72 | 3.04 | 0.51 |
| option-builder/std-ce | `Maybe { ... }` | 0.55 | 1.12 | 0.49 |
| option-chain/user-map-bind | 利用者定義の `map` と `bind` | 0.54〜0.55 | 1.12〜1.13 | 0.48 |
| option-chain/user-bind | 利用者定義の `bind` | 0.54〜0.55 | 1.12〜1.13 | 0.48 |
| option-builder/user-ce | 利用者定義の `Opt { ... }` | 0.54 | 1.12 | 0.48 |
| option-chain/maybe-ce | `Maybe { ... }` | 0.54 | 1.12〜1.13 | 0.48 |
| option-chain/maybe-bind | `Maybe.bind \|> Maybe.or` | 0.54 | 1.12〜1.13 | 0.48 |
| seq/seq-map-filter | `Array.to_seq \|> Seq.filter \|> Seq.map` を `for` で走査する | 9.89〜10.24 | 22.14 | 0.45 |

時間比 ÷ 命令数比が 1 より大きいバリアントは、命令数の増加以上に実行時間が増加している。主な要因として、バッファ全体のコピーの反復（FP-A01〜A03）、数 MiB の中間コレクション確保に伴う OS からのページ取得とキャッシュミス（FP-L04）、SIMD 自動ベクトル化の不成立（FP-D19、FP-L01）が考えられる【推定】。逆に 1 より小さいバリアントは、命令数が増加した割に実行時間が増えていないケースである（個別要因は未調査）。既存の `benchmarks/styles` は命令数のみを記録するため、これらの乖離を検出できない（FP-N03）。

### 2.7 手続き型と同等以上の速度になる書き方

`build -O3` で実行時間が基準の 1.05 倍以下に収まるバリアントは次のとおりである。

| バリアント | 関数型の書き方 | 時間比 | 命令数比 |
| --- | --- | ---: | ---: |
| reduce/imp-foreach | `for v in xs`（手続き型の別パターン） | 同等 | 同等 |
| reduce/fold | `Array.fold` | 同等 | 同等 |
| reduce/rec | トップレベルの自己末尾再帰 | 同等 | 同等 |
| reduce/let-rec | `let rec` による自己末尾再帰 | 同等 | 同等 |
| reduce/user-fold-rec | 利用者定義の再帰 `fold`（コールバック引数は `own`） | 同等 | 同等 |
| reduce/user-fold-loop | 利用者定義のループ版 `fold` | 同等 | 同等 |
| reduce/pipeline-fold | `Array.filter \|> Array.map \|> Array.fold` | 0.60〜0.61 | 0.86 |
| reduce/pipeline-sum | `Array.filter \|> Array.map \|> Array.sum` | 0.60〜0.61 | 0.86 |
| reduce/let-callbacks | `let` で束縛したコールバックを使うパイプライン | 0.60〜0.61 | 0.86 |
| reduce/compose | `Array.filter is_even \|> Array.map (triple >> inc) \|> Array.fold` | 0.60〜0.61 | 0.86 |
| reduce/iter-slice-fold | `Iter.slice \|> Iter.fold` | 同等 | 同等 |
| reduce/range-fold | `Iter.range \|> Iter.fold` | 同等 | 同等 |
| reduce/iter-chain | `Iter.range \|> Iter.map \|> Iter.filter \|> Iter.map \|> Iter.fold` | 0.61〜0.62 | 0.86 |
| reduce/iter-slice-chain | `Iter.slice \|> Iter.filter_map \|> Iter.fold` | 0.59〜0.61 | 0.86 |
| dot/fold2 | `Array.fold2` | 同等 | 同等 |
| dot/map2-sum | `Array.map2 \|> Array.sum` | 同等 | 同等 |
| dot/zip-fold | `Array.zip \|> Array.fold` | 同等 | 同等 |
| dot/let-rec | `let rec` による自己末尾再帰 | 同等 | 同等 |
| build/map-mapi | `Array.map \|> Array.mapi` による配列生成 | 同等 | 同等 |
| scan/scan | `Array.scan` | 同等 | 1.29 |
| count/map-count | `Array.map \|> Array.count` | 同等 | 同等 |
| max/map-fold-max | `Array.map \|> Array.fold`（最大値） | 同等 | 同等 |
| option-chain/maybe-match | `Maybe` を返す 2 段の処理を入れ子の `match` で連結する | 0.70〜0.71 | 1.12 |
| option-chain/maybe-bind | `Maybe.bind \|> Maybe.or` | 0.54 | 1.12〜1.13 |
| option-chain/maybe-ce | `Maybe { ... }` | 0.54 | 1.12〜1.13 |
| option-chain/user-bind | 利用者定義の `bind` | 0.54〜0.55 | 1.12〜1.13 |
| option-chain/user-map-bind | 利用者定義の `map` と `bind` | 0.54〜0.55 | 1.12〜1.13 |
| closures/capture | 変数をキャプチャしたラムダ式を `Array.fold` へ渡す | 同等 | 同等 |
| closures/partial | 部分適用を `let` で束縛して呼び出す | 1.00〜1.04 | 同等 |
| closures/returned | 関数が返したクロージャを呼び出す | 同等 | 同等 |
| closures/passed | クロージャを別の関数へ渡す | 同等 | 同等 |
| closures/record-fn | 関数をフィールドに持つレコード | 同等 | 同等 |
| closures/compose | `>>` で合成した関数を `let` で束縛して呼び出す | 同等 | 同等 |
| stats/record-literal | レコードリテラルをアキュムレータにする `fold` | 同等 | 1.03〜1.05 |
| stats/tuple | タプルをアキュムレータにする `fold` | 同等 | 1.03〜1.04 |
| wide/record-literal | 56 バイトのレコードをアキュムレータにする `fold` | 同等 | 同等 |
| wide/let-rec | 56 バイトのレコードを受け渡す `let rec` | 0.55〜0.57 | 0.45 |
| sum-recursion/nontail | 非末尾再帰 `xs[i] + f (i + 1)` | 同等 | 同等 |
| machine/mutual-tail | 相互末尾再帰による状態機械 | 0.69 | 0.83 |
| dispatch/rec | 16 分岐の `match` を自己末尾再帰で走査する | 同等 | 同等 |
| list-reduce/fold | `List.fold` | 同等 | 同等 |
| class-generic/class-foldr | 型クラスのメソッドを呼び出す `fold` | 同等 | 同等 |
| grid/mapir-mapi-sum | `Array.mapir (... Array.mapi ... \|> Array.sum) \|> Array.sum` | 同等 | 1.00 |
| state-builder/direct | 状態をタプルで受け渡す `fold` | 0.86〜0.87 | 同等 |
| state-builder/state-ce | 利用者定義の `State` ビルダ | 0.87 | 1.14 |
| option-builder/std-ce | `Maybe { ... }` | 0.55 | 1.12 |
| option-builder/user-ce | 利用者定義の `Opt { ... }` | 0.54 | 1.12 |
| list-map/fold | `List.fold` | 同等 | 同等 |
| hof/partial2 | トップレベル関数の 2 段階の部分適用 | 同等 | 同等 |
| hof/compose5 | 5 個のラムダ式の合成 | 同等 | 1.00〜1.01 |
| hof/flip | 利用者定義の `flip` を使う `fold` | 同等 | 同等 |
| hof/twice | `twice (twice f)` | 同等 | 同等 |
| hof/levels | コールバックを 3 段の関数経由で渡す | 同等 | 同等 |
| hof/record-passed | クロージャを格納したレコードを別の関数へ渡す | 同等 | 同等 |
| count/map-change | `Map.change` を `fold` で反復処理する | 0.89 | 0.89〜0.90 |
| count/count-by | `Array.count_by` | 同等 | 0.62〜0.63 |
| histogram/update-at | `Array.update_at` を `fold` で反復処理する | 同等 | 1.00〜1.09 |
| concat/fold-concat | `Array.fold (\acc w -> acc + w) ""` | 同等 | 同等 |
| concat/concat | `String.concat` | 0.21 | 0.13 |
| format/format-join | `Array.map str \|> String.join` | 0.09〜0.10 | 0.09 |
| range/iter-range | `Iter.range \|> Iter.filter \|> Iter.map \|> Iter.fold` | 0.25 | 0.28〜0.29 |
| find/iter-any | `Iter.slice \|> Iter.map \|> Iter.any` | 0.72〜0.73 | 0.71〜0.72 |
| find/map-exists | `Array.map \|> Array.exists` | 0.80〜0.82 | 0.86 |
| move/with | `Array.map (\p -> { p with ... })` | 0.76〜0.80 | 0.86〜0.88 |
| move/two-maps | `Array.map` 2 回（フィールドを 1 つずつ更新） | 0.80〜0.87 | 同等 |
| weighted/filter-map-sum | レコード配列に対する `Array.filter \|> Array.map \|> Array.sum` | 同等 | 同等 |
| weighted/sum-by | 条件分岐を含む `Array.sum_by` | 同等 | 1.36〜1.37 |
| sort/sort-by | `Array.sort_by` | 0.74〜0.78 | 0.96 |
| sort/sort-with | `Array.sort_with` | 0.69〜0.75 | 0.83 |
| fsum/map-sum | 浮動小数点配列の `Array.map \|> Array.sum` | 同等 | 同等 |
| fsum/fold | 浮動小数点配列の `Array.fold` | 同等 | 同等 |
| fdot/map2-sum | 浮動小数点配列の `Array.map2 \|> Array.sum` | 同等 | 同等 |
| result/bind | `Result.bind` の連鎖 | 0.94〜0.96 | 同等 |
| result/ce | `Result { ... }` | 0.94〜0.96 | 同等 |
| push/push-owned | `Vec.push_owned` を `fold` で反復処理する | 同等 | 同等 |
| callback/own-callback | `own` 修飾付きのコールバック引数を取る再帰 `fold` | 同等 | 同等 |
| callback/read-callback | `own` なしのコールバック引数（キャプチャは整数 1 個） | 同等 | 同等 |
| callback/read-nocapture | `own` なしのコールバック引数（キャプチャなし） | 同等 | 1.17 |
| table/fold-capture | 配列をキャプチャしたラムダ式を `Array.fold` へ渡す | 同等 | 同等 |
| table/own-capture | 同じラムダ式を `own` 修飾付きのコールバック引数へ渡す | 同等 | 同等 |
| state/loop | 同じ状態を `for` の再代入で受け渡す | 同等 | 同等 |
| state/rec | 同じ状態を自己末尾再帰で受け渡す | 同等 | 同等 |
| pipe/direct-tail | 直接記述した自己末尾呼び出し | 同等 | 同等 |
| pipe/pipe-tail | パイプ演算子で記述した自己末尾呼び出し | 同等 | 同等 |
| fuse-for/let-first | `let ys = Array.map f xs` を先に宣言する | 同等 | 同等 |
| fuse-len/count | `Array.count` | 同等 | 同等 |
| fuse-array/filter-map | `Array.filter \|> Array.map` による配列生成 | 同等 | 同等 |
| fuse-init/new-sum | `Array.sum (new [i64](n, f))` | 0.98〜0.99 | 同等 |
| fuse-prefix/iter-take | `Iter.slice \|> Iter.take k \|> Iter.fold` | 0.82 | 0.86 |
| state-inline/fold-with | `{ s with ... }` を直接記述した `fold` | 同等 | 同等 |

基準より高速になったバリアントのうち、ソースコードから理由を確認したものは次の 3 件である【コード確認】。`Array.sort_by` はソート済みインデックス順に新規配列へ連続書き込みするのに対し、基準の `Array.sort_by_mut` はインデックス配列に従ってインプレースで巡回置換を行うためメモリアクセスがランダムになる（FP-I14）。`Map.change` を `fold` で反復処理するパターンはキー探索が 1 回で済むのに対し、基準の `HashMap.get_or_insert_mut` + `HashMap.insert_mut` は探索が 2 回発生する（FP-J01）。`Array.map str |> String.join` は要素ごとの一時文字列を生成せず単一バッファへ直接書き込む（PM30）。パイプラインや `Iter` 連鎖が基準より高速になるケース（`reduce/pipeline-fold`、`range/iter-range` など）の機械語レベルの要因は未確認である。

### 2.8 アプリケーション規模での性能差

`benchmarks/algorithm` の deflate・regex・dijkstra には、手続き型実装（`tsuzuri`）と関数型実装（`tsuzuri_fp`）が用意されている。

| ベンチマーク | 関数型 | 手続き型 | 比 | 根拠 |
| --- | ---: | ---: | ---: | --- |
| deflate の実行時間（幾何平均） | 3.268 ms | 2.453 ms | 1.33 | 【公開値】`benchmarks/results.md`（2026-12-29、M1 Max） |
| regex の実行時間（幾何平均） | 1.228 ms | 1.038 ms | 1.18 | 同上 |
| dijkstra の実行時間（幾何平均） | 4.651 ms | 3.429 ms | 1.36 | 同上 |
| deflate の命令数（1 サンプル） | 156.86 M | 113.50 M | 1.38 | 【実測単発】`benchmarks/run-handoff.mjs`（本調査） |
| regex の命令数（1 サンプル） | 40.96 M | 31.48 M | 1.30 | 同上 |
| dijkstra の命令数（1 サンプル） | 131.18 M | 78.56 M | 1.67 | 同上 |
| deflate の命令数（`--lto full`） | 153.89 M | 116.74 M | 1.32 | 同上 |
| regex の命令数（`--lto full`） | 40.95 M | 31.65 M | 1.29 | 同上 |
| dijkstra の命令数（`--lto full`） | 123.83 M | 76.74 M | 1.61 | 同上 |
| 所有値の受け渡し（`benchmarks/handoff`、1 呼び出しあたりの命令数） | 86.8 | 37.8 | 2.30 | 同上 |

アプリケーション規模での差が 1.2〜1.7 倍に収まっているのは、実行時間の大部分を両実装に共通するコア処理（ビット演算、テーブル参照、二分ヒープ操作）が占めるためである。残存する差の関数別内訳は未計測である（FP-N11）。現時点で判明している要因は、大型所有値の分解と再構築に伴うメモリコピー（FP-F04）、`PriorityQueue` の所有型 API における要素交換（FP-K18）、およびヒープ確保回数（関数型 deflate は 1 サンプルあたり約 244 回、手続き型は 1 回未満【公開値】）である。

---

## 3. 差が生じる原因

### 3.1 関数型コードを手続き型と同等のコードへ変換する最適化パス

関数型の書き方が手続き型と同等の機械語にコンパイルされるのは、フロントエンドの次の 5 つの最適化が適用された場合である【コード確認】。

| 最適化パス・機構 | 実装ファイル | 役割 |
| --- | --- | --- |
| 型付き IR の簡約 | `src/llvm_simplify.rs` | 関数値の呼び出し先を静的に解決し、ラムダ式・部分適用・関数合成・標準ライブラリの高階関数をインライン展開する |
| コールバックの特殊化 | `src/call_specialization.rs` | 利用者定義の高階関数を渡されたコールバックごとに複製し、間接呼び出しを直接呼び出しへ置換する |
| ループ融合則 | `src/fusion_law.rs` | コレクションを生成する式（プロデューサ）と先頭から順に走査する式（コンシューマ）を単一のループへ融合する |
| 自己末尾再帰のループ化 | `src/self_tail.rs` | アキュムレータ引数を持つ自己末尾再帰をループへ変換する |
| インプレース更新規約 | `src/llvm_inplace.rs`、`src/llvm_forward.rs` | 64 バイトを超える所有値をメモリコピーなしで呼び出し先と受け渡す |

簡約パスとループ融合は `-O1`〜`-O3` でのみ実行され、`-g`・`--coverage`・`--overflow-report` 指定時には無効になる。また `--trap-info` 指定時には、トラップ位置を呼び出し元から引き継ぐ標準ライブラリ関数がインライン展開されない（§4.B）。

### 3.2 原因の分類

上記の最適化が適用されない場合に残る実行時オーバーヘッドを原因別に分類した。時間比は `build -O3` での計測値である【実測】。

| # | 原因 | 残存するオーバーヘッド | 代表的なバリアント（時間比） | 改善案 |
| ---: | --- | --- | --- | --- |
| 1 | 累積ステップごとの全体コピー | 1 回の要素追加や関数呼び出しが累積長やキャプチャサイズに比例し、全体で $O(N^2)$ 時間または $O(N \cdot M)$ 時間になる | `push-append/append-fold`（1,907〜2,137）、`format-fold/format-fold`（114〜119）、`table/read-capture`（13,173〜14,470） | 4.A |
| 2 | 一部しか参照しない中間結果の全要素生成 | 実際に参照する要素数ではなく、入力全体の要素数に比例する計算と確保が発生する | `fuse-pick/map-index`（8,317〜8,874）、`fuse-prefix/map-take`（3,043〜3,160） | FP-A06、4.D |
| 3 | 再帰呼び出しの非ループ化 | 関数呼び出し・復帰とスタックフレーム確保が残り、再帰の深さに比例してスタックを消費して上限超過時にトラップする | `lists-owned/map-rec`（要素数 1,000,000 でトラップ）、`sum-recursion/divide-conquer`（8.59〜8.91） | FP-A04、FP-A05、4.E |
| 4 | 関数値の呼び出し先未解決 | 引数 1 個ごとのアダプタ間接呼び出し、クロージャ環境のヒープ確保・解放、キャプチャ値の複製が発生し、SIMD ベクトル化も阻害される | `callback/param-direct`（13.00〜13.31。88.97〜89.08 命令/要素、基準 5.95〜5.97）、`hof-cps/cps`（10.99〜11.08） | 4.C |
| 5 | ループ融合の不成立 | 中間コレクションのヒープ確保、全要素の書き込み、再読み込み、解放が発生する | `flat/collect`（37.05〜39.74）、`fuse-len/filter-len`（8.40〜9.04）、`fuse-table/map-fold-table`（3.25〜3.31） | 4.D、4.I、4.K |
| 6 | `Seq` と `List` のデータ表現・実装 | `Seq` はパイプライン段数×要素数の間接呼び出しを伴う。`List` の多くの標準ライブラリ関数は配列への往復変換を経由する | `seq/seq-map-filter`（9.89〜10.24）、`lists/fold-back`（19.99〜20.34）、`lists/zip`（13.13〜15.65） | 4.G、4.H |
| 7 | 状態の値渡しに伴う複合型コピー | `fold` のコールバック、`Result` 等に格納した状態、条件分岐を伴うレコード更新で複合型（アグリゲート）のロードとストアが残る | `state-result/result-fold`（2.93〜2.99）、`stats/record-with`（2.66〜2.95）、`state/fold`（1.88〜1.90） | 4.F |
| 8 | 連想コレクションの API と内部構造 | キー探索が 2 回発生するほか、永続順序付き集合（`Set`）ではチャンク再構築とポインタ追跡によるキャッシュミスが増える | `distinct/set-fold`（5.09〜5.37）、`count/hash-fold`（1.33〜1.34） | 4.J |
| 9 | ヒープ確保・解放の単価と `noalias` 情報の消失 | 小サイズ解放時の関数呼び出し、数 MiB 領域の再確保に伴うページフォルト、および確保高速パスのインライン展開による `noalias` 消失（ベクトル化不成立） | `bst-sum/insert-sum`（2.14〜2.39、解放 200,000 回/反復）、`build/mapi`（1.31〜1.32） | 4.L |
| 10 | ビルド条件によるフロントエンド最適化の無効化 | §3.1 の最適化パス自体が実行されない | `reduce/pipeline-fold` の命令数比: 既定 0.86、`--trap-info` 2.20〜2.21、`-O0` 6.39 | 4.B |

原因 1・2 は入力サイズに比例して性能差を拡大させ、原因 3 は入力サイズ（再帰深さ）によってスタックオーバーフローを引き起こす。原因 4〜9 は 1 要素あたりの定数倍の差であり、本調査の範囲では 40 倍未満に収まっている。原因 10 は原因 4〜7 を解消している最適化パスを無効化するため、`-O3` で手続き型と同等だったコードにも大きな速度差を生じさせる。

### 3.3 手続き型コードも同時に高速化される改善案

次の改善案は関数型と手続き型の双方を高速化する（両者の速度比自体は大きく変わらない）。

| 改善案 | 手続き型コードへの効果 |
| --- | --- |
| FP-A02、FP-L06 | 可変文字列へ連結を繰り返すループが、1 MiB 超過後も線形時間のまま動作する |
| FP-B01 | `--trap-info` 指定時に標準ライブラリ関数を呼び出すループが高速化される（現状 `state/imp-ref-mut` は `--trap-info` なしの 1.31〜1.33 倍の命令数） |
| FP-I15 | `Vec.sort` と `Array.sort_mut` の比較・移動回数が削減される |
| FP-J01〜J05 | `HashMap`・`HashSet` をインプレース更新するループの探索回数と要素移動が削減される |
| FP-K17 | `IO.puts` 等の標準出力処理における一時文字列確保が削減される |
| FP-L01、FP-L02、FP-L04、FP-L07、FP-L10 | ヒープ確保・解放の高速化と、新規配列へ書き込むループの SIMD ベクトル化が有効になる |
| FP-M02 | 全コード生成単位（CGU）への `target datalayout` 明示により、32 ビットターゲット（`wasm32`）でのポインタアラインメント不正が解消され、全ターゲットで本来のアラインメント情報が LLVM に伝わる |

---

## 4. 改善案の一覧

### 4.0 一覧の読み方

- ID は `FP-<分類><番号>` の形式とする。分類は A〜N の 14 種類であり、分類別の件数は §0.2 にまとめた。
- 「見込み」欄には、対応するプローブの実測値がある場合は現状の時間比（かっこ内は命令数比）を記載した。オーバーヘッドが完全に解消されればその倍率分だけ高速化される。個別プローブがない項目は、該当パターンを含むコードでの改善見込みを次の 4 段階で記載した【推定】。

  | 区分 | 該当コードでの改善見込み |
  | --- | --- |
  | 大 | 2 倍超 |
  | 中 | 1.1〜2 倍 |
  | 小 | 1〜10% |
  | 微 | 1% 未満 |
- ソースコードの行番号は `main` `cc81dddd` 時点のものである。
- すべての改善案には次の共通制約が適用される（各項目には追加の制約のみを記載する）。
  1. 言語の意味論を変更しない。評価順序、トラップの有無・種類・報告位置、整数の折り返し、浮動小数点の丸め・NaN・符号付きゼロ、`sum` の左結合の加算順、`min`／`max` の同値要素の扱い、デストラクタおよびメモリ解放の回数と順序を維持する（PR71 の仕様、PR55 D1、PR70 の解放順序制約）。
  2. 既存の正常動作するプログラムの実行命令数・メモリ使用量・ヒープ確保回数・コードサイズを悪化させない（`_features/GUIDE.md` の D-75、D-76）。トレードオフが避けられない案は増加量を実測値で示し、事前の承認を条件とする。
  3. 型付き AST と LLVM IR の間に新たな中間表現（IR）を追加しない（B-05、PW07 D6、PR62 D5、PR69 D3、PR70 D1）。
  4. 標準ライブラリの公開 API を追加・変更する案は、引数順序（D-59）と簡潔命名（D-70）の規約に従い、`tsuzuri-docs` を同一 PR で更新する。

### 4.A 計算量が悪化する書き方と完走しない書き方

本分類の 7 件は、性能差が要素数やキャプチャ対象のサイズに比例して拡大するか、スタックオーバーフローで完走しないケースである。100 倍以上の改善が見込めるのは本分類のみである。

#### FP-A01 `Array.append` で 1 要素ずつ連結する `fold` が 2 乗時間になる

- **現状**: `Array.fold (\acc v -> Array.append (ref acc) (ref [f v])) [] xs` は、`Vec.push` のループに対して時間比 1,907〜2,137（命令数比 698〜959、解放 10,000 回/反復、N = 20,000）となる【実測】。要素数を 2,000／20,000／200,000 に増やすと 1 要素あたりの命令数は 820／12,268／96,689 と線形に増加し、全体で $O(N^2)$ 時間になっている【実測単発】。
- **原因**: `Array.append` は呼び出しのたびに新規配列を確保し、左右両方の配列を全要素コピーする【コード確認】。配列のランタイム表現 `{ptr, len}` は容量（capacity）フィールドを持たないため、インプレースで末尾を拡張するパスが存在しない。
- **改善案**:
  1. ループ・`fold`・自己末尾再帰を周回する単一所有アキュムレータを単一のフロントエンドパスで検出し、ループ内部のみ容量付きの `Vec` 表現へ昇格させて `Vec.push`（複数要素の右辺は `Vec.extend_slice`）へ変換し、ループ出口の `Vec.__into_array`（`src/check.rs:2572`。`len < cap` の場合は `@tz.realloc` で縮小）で現在と同一サイズの配列として確定する。同じパスで文字列累積（FP-A02）および `List.cons` 累積後の `List.rev`（FP-H04）も一括変換する。（なお `Array.update_at` の最終使用インプレース更新は PR77、2 引数転送関数経由のソートバッファ再利用は `resolve_sort_builtin`（`src/llvm/emitter_expr.rs:6694-6890`）で実装済みであり、1 引数の `Array.sort` は FP-D17 で扱う。）
  2. 上記 1 が適用できない記述（借用配列や複数回参照される変数に対する `Array.append` をループや `fold` 内で反復するパターン）を `tsuzuri check` の警告として検出し、`Vec` または `Array.collect` への書き換えを案内する（FP-N08）。
- **見込み**: 時間計算量が $O(N^2)$ から償却 $O(N)$ に改善される。同じ処理を `List.cons` と `List.rev` で記述した `push/cons-rev` が時間比 1.67〜1.72、`Vec.push_owned` の `fold` が同等であるため、同水準まで短縮される【推定】。
- **条件**: アキュムレータ変数が追加操作の左辺に 1 回のみ現れ、右辺や他式に現れない形に限定する（自己連結 `Array.append (ref xs) (ref xs)` や部分スライス参照での解放後使用を防止するため）。上限付きヒープの WebAssembly（`wasm32` 既定）は初期対象外とする。なお未変換時はコピー中に旧配列と新配列が同時に生存して一時的に 2 倍のメモリを消費するため、1.5〜2 倍成長の `Vec` 昇格（出口で等倍に縮小）によってピーク生存メモリが悪化することはないが、D-76 に従いピーク RSS の実測値を記録する。

#### FP-A02 文字列連結を繰り返す `fold` とループが 2 乗時間になる

- **現状**:
  - 文字列補間で連結を繰り返す `Array.fold (\acc v -> $"{acc},{v}") "" xs` は、`out = out + ...` のループに対して時間比 114〜119（命令数比 27.36〜27.47、解放 19,997 回/反復、N = 20,000）となる【実測】。1 要素あたりの命令数は N = 2,000／20,000／200,000 で 1,753／28,464／224,043 に増加する【実測単発】。
  - `out = out + w` のループおよび `Array.fold (\acc w -> acc + w) "" words` は、累積文字列が 1 MiB に達するまでは 1 要素あたり 481〜690 命令で一定だが、1 MiB を超えると $O(N^2)$ 時間になる。N = 300,000／400,000／600,000／800,000 でそれぞれ 11.2 秒／27.0 秒／70.4 秒／129.5 秒を要した【実測単発】。この現象は手続き型のループでも同様に発生する。
  - 数値を文字列化して `out = out + str v` で連結するループ（`format` グループの基準実装）は、N = 100,000（結果長約 0.6 MiB）では 1,037 命令/要素だが、N = 200,000（約 1.1 MiB）では 106,464〜106,488 命令/要素へ急増し、解放回数も 1 反復あたり 40,317 回に増える【実測】。
  - 同じ結果を `String.concat` で生成すると時間比 0.21、`Array.map` と `String.join` で生成すると時間比 0.09〜0.10 となり、手続き型の追記ループより高速である【実測】。`String.join` は N = 200,000 でも 89.6〜89.8 命令/要素と一定に保たれる【実測】。
- **原因**:
  - 文字列補間は評価ごとに新規バッファを確保し、累積済みの文字列全体を毎回コピーする【コード確認】。
  - `@tz.string.append`（`src/runtime/string_compact.ll`）は連結後の正確なバイト数で `@tz.realloc` を呼び出す。Mach-O ターゲットでは、元サイズが 1 MiB 以上の再確保が「新規確保・コピー・解放」へ置換される（GA28、`src/llvm.rs:2227-2255`）ため、1 MiB 超過後は追記のたびに文字列全体のコピーが発生する【コード確認】。GA28 は macOS のシステムアロケータがインプレース拡張した巨大領域を解放後も OS へ返却しない問題への対策であり、容量を 2 倍ずつ拡張する `Vec` ではコピー回数が $O(\log N)$ 回に抑えられるが、要求長ぴったりで再確保する文字列追記では毎回コピーが発生する。
- **改善案**:
  1. FP-A01 と同一のループアキュムレータ昇格パスで、`fold`・自己末尾再帰の単一所有文字列アキュムレータ、および手続き型の `let mut out = ""; for/while { out = out + ... }` のローカル可変文字列を、ループ内部のみ `{ptr, len, cap}` を持つ容量付き文字列ビルダへ変換する。ビルダ内部で容量を 1.5〜2 倍ずつ拡張して追記（`+` および先頭プレースホルダが当該アキュムレータである文字列補間）を行い、ループ出口で余剰領域を縮小して現行のコンパクト文字列 `{ptr, word}` へ確定する。これにより `@tz.realloc` の呼び出し自体が $O(\log N)$ 回になるため、ランタイムアロケータを変更せず GA28 を維持したまま、関数型・手続き型の双方で Mach-O における 1 MiB 超過後の 2 乗時間化も同時に解消される。
  2. 上記 1 の対象外となる文字列累積パターン（複数箇所で参照される文字列や関数境界をまたぐ反復連結）を検出し、`String.concat` または `String.join` を案内する警告を追加する（FP-N08）。
- **見込み**: 時間計算量が $O(N^2)$ から償却 $O(N)$ に改善され、1 MiB を超える連結でも線形時間が維持される【推定】。Linux および Windows における 1 MiB 超の再確保挙動は【未計測】である。
- **条件**: アキュムレータ変数が連結または補間の先頭左辺に 1 回のみ現れ、右辺や後続のプレースホルダ（例: `$"{acc},{acc.length}"`）に現れない形に限定する。上限付きヒープの WebAssembly は初期対象外とし、GA28 の 1 MiB 以上の移動経路（新規確保・コピー・解放）はそのまま維持して RSS 保持リークの再発を防ぐ（D-76 に従いピーク RSS の実測値を示す）。

#### FP-A03 `own` なしのコールバック引数に配列をキャプチャしたラムダ式を渡すと、呼び出しごとに配列全体が複製される

- **現状**: 次の `fold_read` のように `own` 修飾子のないコールバック引数を持つ再帰関数へ、4,096 要素の配列 `table` をキャプチャしたラムダ式を渡すと、手続き型ループに対して時間比 13,173〜14,470（命令数比 4,079〜4,178、解放 100,000 回/反復）となる【実測】。この性能差はキャプチャした配列の要素数に比例する。

  ```text
  def rec fold_read :: (i64 -> i64 -> i64) -> own i64 -> own i64 -> ref [i64] -> i64 = \f acc i xs ->
      if i >= xs.length then acc else fold_read f (f acc xs[i]) (i + 1) xs

  fold_read (\acc v -> acc + table[v & 4095]) 0 0 xs
  ```

  同じラムダ式を、コールバック引数に `own` を付けた `fold_own` へ渡すと同等、`Array.fold` へ渡すと同等となる。キャプチャ対象が `i64` 1 個のみであれば `own` なしでも同等である【実測】。
- **原因**:
  1. 修飾子なしの関数型引数は既定の読み取り専用引数となり、呼び出し側では `BorrowOperand` が渡される。コールバック特殊化パスは `BorrowOperand` を対象外としている（`src/llvm/emitter_expr.rs:7962-7964`）ため、`fold_read` は特殊化されない【コード確認】。また `tsuzuri check --report specialization` にもこの適用除外は出力されない。
  2. 特殊化されない 2 引数クロージャの呼び出しは、引数 1 個ごとにカリー化アダプタを 1 回ずつ呼び出す。借用モードの 1 段目のアダプタは、部分適用の中間環境を構築する際にすべてのキャプチャ変数をディープコピーする（`src/llvm.rs:7573-7587` の `clone_value`）【コード確認】。キャプチャ変数が配列の場合、1 回のコールバック呼び出しごとに配列全体のヒープ確保とコピーが発生する。
- **改善案**: FP-C01（複数引数を一括受け渡しするアダプタエントリ）、FP-C02（借用モードの中間環境におけるキャプチャ複製の廃止）、FP-C03（`BorrowOperand` 経由のコールバック特殊化対応）の 3 件を実施する。本プローブの差は FP-C03 単独でも解消されるが、特殊化上限に達した場合やデータ構造経由で関数値を呼び出す場合には FP-C01・FP-C02 が不可欠である。
- **見込み**: キャプチャ配列のサイズに比例する複製コストが消滅し、`own` 修飾付きの `table/own-capture`（時間比: 同等）と同水準になる【推定】。

#### FP-A04 リストや木構造を再構築する非末尾再帰が深さに比例してスタックを消費しトラップする

- **現状**: 次の 3 パターンは要素数が多い場合にスタックオーバーフローでトラップする【実測】（表の数値は時間比）。

  | 書き方 | `-O3` | `-O0` |
  | --- | --- | --- |
  | `v :: rest -> List.cons (f v) (map_rec f rest)`（`lists-owned/map-rec`） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） |
  | `v :: rest -> f v + sum_rec rest`（`lists-owned/sum-rec`） | 1.37〜1.38 | トラップ（スタックオーバーフロー） |
  | 配列添字による非末尾再帰（`sum-recursion/nontail`） | 同等 | トラップ（スタックオーバーフロー） |

  要素数は `-O3` が 1,000,000、`lists-owned` の `-O0` が 250,000 である。`sum-recursion/nontail` の `-O0` は要素数 1,000,000（命令数計測）でトラップし、要素数 250,000（実行時間計測）では完走する（時間比 3.10〜3.13）。`lists-owned/map-rec` は `-O3` でも要素数 100,000 なら完走し、入力複製なしの基準に対する命令数比は 11.31 であった【実測単発】。
- **原因**: フロントエンドが末尾位置として認識するのはブロック末尾式、`if`・`match` の各分岐、`&&`・`||` の右辺のみであり、コンストラクタ引数内の自己再帰呼び出しをループへ変換する機構（Tail Recursion Modulo Cons: TRMC）を持たない（`src/self_tail.rs:190-216`）【コード確認】。`f v + sum_rec rest` のアキュムレータ導入ループ化は LLVM の最適化パスが行っているため、`-O0` では再帰呼び出しのまま残る。メインスレッドのスタック上限は OS 既定値（macOS では 8 MiB）、再帰関数を含む `tzroutine` のスタックは既定で 1 MiB である（`src/llvm_tzroutine_stack.rs:14-17`）。
- **改善案**:
  1. 戻り値がデータコンストラクタ（再利用セルまたは新規確保セル）または `List.cons` であり、その引数のうち 1 個のみが自己再帰呼び出しである場合、他フィールドを先に評価・格納し、再帰結果を書き込む先頭ポインタ（書き込み先スロット）を持ち回るループ（TRMC）へ変換する。リスト生成で要素数が事前に判明する場合はチャンクビルダへの直接追記に変換する。
  2. `op (f v) (rec rest)` の形で `op` が結合律を満たす整数演算（`+`・`*`・`&`・`|`・`^`・`min`・`max`）である場合、フロントエンドでアキュムレータ変数を持つループへ変換し、`-O0` でもスタックを消費しないようにする（浮動小数点演算は丸め順序が変わるため対象外とする）。
  3. メインスレッドの予約スタックサイズを拡大する（リンカオプション指定、または拡張スタックを持つワーカースレッドでのエントリ実行）。予約領域は仮想アドレス空間のみを占め、実際にアクセスしたページのみが物理メモリを消費する。上限値はマニフェストおよび CLI オプションから設定可能にする。
- **見込み**: スタックオーバーフローを起こしていた再帰が完走するようになる。1・2 が適用されるパターンは `lists-owned/map-acc-rev`（3.23〜3.32）より高速な単一パス走査になる【推定】。
- **条件**: 1 は式の評価順序を変更しないこと（再帰呼び出しより左側のフィールド式が先に評価される形のみを対象とする）。3 は深い再帰で一度アクセスされたスタックページがスレッド終了まで解放されない点をドキュメントに明記する。

#### FP-A05 `ref [|T|]` を `v :: rest` で分解する再帰がループに変換されない

- **現状**: `benchmarks/styles/list-scaling` の `ref-pattern` は、要素数 1,000,000 において `-O3`・`-O0` の双方でスタックオーバーフローによりトラップする【実測】。要素数 8,000／16,000／32,000 では完走するものの、1 要素あたりの命令数は 25.98〜37.38／41.70〜47.14／39.58〜41.91 を要する（基準実装は要素数 1,000,000 で 1.13〜1.15）【実測】。
- **原因**: 借用を含む引数が更新される自己末尾呼び出しは、配列スライスの切り直し（規則 6）を除いてフロントエンドでループ化されない（`src/self_tail.rs:417-475`）【コード確認】。`ref [|T|]` は 16 バイトのリスト記述子へのポインタとして渡されるため、残りリスト `rest` のビューが現在のスタックフレーム上の `alloca` 一時領域に確保され、それを次段へ参照渡しするため LLVM バックエンドも末尾呼び出し除去（TCE）を適用できない【IR 確認】。加えて 1 段ごとにチャンク位置の検索処理も実行される。
- **改善案**: 関数境界での `ref [|T|]` のポインタ表現（8 バイト、および `Maybe<ref [|T|]>` の null ニッチによる 8 バイト表現）は変更せず、`src/self_tail.rs` の自己末尾ループ変換（PR69 規則 6 の配列スライス切り直し）を `match` による残りリストビュー `rest` へ拡張し、エントリフレーム上の単一の `%tz.list` スロットをループ反復ごとにインプレースで更新する。
- **見込み**: スタック消費が定数となってスタックオーバーフローが解消され、再帰呼び出しとフレーム確保の命令数が削減される【推定】（要素ごとのチャンク境界判定は残るため、チャンク単位の 2 段ループで走査する `List.fold` よりは命令数が多くなる）。
- **条件**: 関数境界の ABI、`Maybe<ref [|T|]>` のレイアウトサイズ、および借用チェッカの診断結果（`E1013` 等の既存エラー判定）を変更しないこと。

#### FP-A06 配列生成関数の直後に先頭や特定位置の要素のみを参照しても全要素が計算される

- **現状**: 要素数 10,000 の配列において次の性能差が生じる【実測】（差は入力要素数 N に比例する）。

  | 書き方 | 手続き型の基準 | 時間比 | 命令数比 |
  | --- | --- | ---: | ---: |
  | `xs \|> Array.map f \|> Array.take k \|> Array.sum`（`fuse-prefix/map-take`） | 先頭 `k` 要素のみのループ | 3,043〜3,160 | 1,823〜1,883 |
  | `(Array.map f xs)[i]`（`fuse-pick/map-index`） | `f xs[i]` | 8,317〜8,874 | 11,087〜15,075 |
  | `xs \|> Array.take k \|> Array.map f \|> Array.sum`（`fuse-prefix/take-map`） | 先頭 `k` 要素のみのループ | 2.99〜3.06 | 2.26〜2.31 |
  | `Iter.slice xs \|> Iter.take k \|> Iter.fold ...`（`fuse-prefix/iter-take`） | 同上 | 0.82 | 0.86 |

  条件一致時に早期終了する検索でも同様の差が生じる。`Array.map f xs |> Array.find_index p`（`find/map-find`）は時間比 5.82〜5.96 となり、`map` の結果配列を全要素分生成してから検索する。一方、`Array.exists`（0.80〜0.82）や `Iter.any`（0.72〜0.73）は単一ループに融合されて基準より高速に終了する【実測】。
- **原因**: 現行のループ融合則でコンシューマ（消費側）として認識されるのは、先頭から順に全要素を `for` 等で走査する形式に限られる。添字アクセスや部分範囲切り出しを行う関数（`take`・`skip`・`sub`・`last`・`[k]`・`rev`・`find_index` など）はコンシューマ対象外であるため、プロデューサ（生成側）の中間配列が全要素分確保・計算される（PR71 の対象外項目、`_perfs/_completed/PR71-...md:398`）【コード確認】。
- **改善案**: FP-D09（副作用・トラップ・ヒープ確保を伴わないプロデューサを「添字から要素値を計算する遅延ビュー」として扱い、`take`・`skip`・`sub`・`rev`・`last`・`[k]` を添字変換として融合する）、FP-D05（早期終了後にプロデューサのトラップ条件のみを残りの要素に対して検証するループを補う）、FP-I04（`std/Array.tz` 内の `while index < values.length` ループを `for` 形式へ統一して既存の融合則に適合させる）を組み合わせる。
- **見込み**: プロデューサがトラップしない場合、参照要素数のみに比例する計算量となり、`fuse-prefix/iter-take` と同水準になる【推定】。プロデューサがトラップし得る場合（0 除算や境界外添字を含む場合）は言語仕様上全要素のトラップ評価が必要だが、中間配列のヒープ確保と 2 回目のメモリ走査は削減される。

#### FP-A07 所有配列の rest パターン `[v, ..rest]` による再帰が 2 乗時間になる

- **現状**: PR68 の記録によれば、要素数を 2 倍にするごとに実行命令数が 72.2 M → 230.3 M → 834.3 M と約 4 倍に増加し、$O(N^2)$ 時間となっている【公開値】（PR68 の対象外節。本調査では未再計測）。
- **原因**: PR68 で所有リストの `h :: t` に導入された「残り要素をコピーせずスライスビューとして引き渡す最適化」が、所有配列の rest パターンには実装されていないため、再帰 1 段ごとに残り全要素の配列コピーが発生する。
- **改善案**: 所有配列が最後の使用である場合の rest パターン分解において、残り部分 `rest` を「元バッファの所有ポインタと開始オフセット」の組として引き渡し、要素コピーを省略する（最後の使用でない場合は現行のコピーを維持する）。
- **見込み**: 時間計算量が $O(N^2)$ から $O(N)$ に改善される【推定】。

### 4.B ビルド条件によって最適化が無効になるケース

`tsuzuri build -O3` で手続き型と同等の速度になる書き方であっても、ビルドオプションが変わると大きな速度差が生じる。関数型コードを手続き型と同等のループへ変換している 3 つのフロントエンド機構（型付き IR の簡約パス、ループ融合則、インプレース更新規約）および LLVM のモジュール間インライン展開が、特定のフラグ下で無効化または制限されるためである。下表にビルド条件別の命令数比（同一条件でビルドした手続き型基準に対する比）の代表例を示す【実測】（全バリアントの数値は付録 B.3・B.4 を参照）。

| バリアント | 既定（`-O3`） | `--trap-info` | `-g` | `--lto full` | `--lto thin` | `-O0` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `reduce/pipeline-fold`（`filter \|> map \|> fold`） | 0.86 | 2.20〜2.21 | 2.21 | 0.86 | 0.86 | 6.39 |
| `weighted/filter-map-sum`（レコード配列） | 同等 | 7.04 | 6.81〜6.98 | 同等 | 同等 | 5.49〜5.50 |
| `find/map-exists`（`map \|> exists`） | 0.86 | 3.95〜3.96 | 3.95〜3.96 | 0.85〜0.86 | 0.85〜0.87 | 4.12 |
| `dot/zip-fold` | 同等 | 3.28〜3.29 | 3.29〜3.31 | 0.99〜1.00 | 同等 | 2.58〜2.63 |
| `stats/record-literal`（レコードをアキュムレータにする `fold`） | 1.03〜1.05 | 2.74〜2.75 | 1.03 | 1.03〜1.04 | 1.03〜1.04 | 1.73〜1.74 |
| `hof/compose5`（5 個のラムダ式の合成） | 1.00〜1.01 | 同等 | 11.96〜11.97 | 同等 | 同等 | 17.03〜17.05 |
| `state-builder/state-ce`（利用者定義のビルダ） | 1.14 | 1.14 | 16.32〜16.36 | 1.14〜1.15 | 1.14 | 26.26〜26.31 |
| `state/rec`（104 バイトの状態の自己末尾再帰） | 同等 | 同等 | 3.88〜3.91 | 同等 | 同等 | 0.85〜0.86 |
| `callback/param-wrapped`（コールバックをラップするラムダ式） | 9.38〜9.41 | 11.25〜11.26 | 0.83 | 0.83 | 9.32〜9.34 | 10.98〜11.05 |
| `lists/fold-back`（`List.fold_back`） | 14.29〜14.54 | 16.36〜16.77 | 4.27〜4.43 | 4.25〜4.42 | 14.22〜14.54 | 19.96〜20.07 |
| `list-map/map-fold`（`List.map \|> List.fold`） | 2.19 | 4.40〜4.46 | 2.19 | 2.19〜2.24 | 3.58〜3.61 | 5.05〜5.07 |
| `table/let-capture`（配列をキャプチャした `let` 束縛のクロージャ） | 1.02〜1.04 | 1.02〜1.06 | 3.57〜3.73 | 3.64〜3.66 | 1.02〜1.04 | 4.79〜4.93 |
| `reduce/iter-chain`（`Iter` の連鎖） | 0.86 | 0.85〜0.86 | 0.86 | 0.86 | 0.86 | 17.64〜17.65 |

#### FP-B01 `tsuzuri run` の既定フラグ（`--trap-info`）で標準ライブラリ関数のインライン展開とループ融合が無効になる

- **現状**: `tsuzuri run` は既定で `--trap-info` を有効にする（`src/main.rs:2112-2115`）。この条件下では、呼び出し元のトラップ位置を引き継ぐ標準ライブラリ関数（`inherits_trap_span`）が簡約パスでインライン展開されず（`src/llvm_simplify.rs:445-447`）、ループ融合でも展開されない（`src/fusion_law.rs:406-408`）【コード確認】。その結果、`xs |> Array.filter p |> Array.map f |> Array.sum` は 3 回の関数呼び出しと 2 個の中間配列確保にコンパイルされる【IR 確認】。標準ライブラリ関数を呼ぶ手続き型コードも命令数が増加する（`state/imp-ref-mut` は `--trap-info` なしの 1.31〜1.33 倍、`count/imp-hash` は 1.21 倍）が、関数型は中間配列の確保・走査が加わる分だけ悪化幅が大きい【実測】。
- **原因**: インライン展開後の AST ノードのトラップ位置を呼び出し元の位置へ書き換える案は PR70 D8 で採用を見送られた。最終使用解析（`LastUses`）がソース位置（`Span`）をキーとしているため、位置を上書きすると複数ノードのキーが衝突し、ムーブがディープコピーへ退化するためである。
- **改善案**:
  1. `LastUses` のキーを「ソース位置とインライン展開インスタンス ID」の組に拡張する（FP-C25 と共通の改修）。キー衝突が発生しなくなるため、展開後のノードに呼び出し元のトラップ位置を保持したまま簡約と融合を適用できる。トラップ発生時に報告される位置は現行と同一になる。
  2. 上記 1 の実装が完了するまでの間、`tsuzuri run --help` と `tsuzuri-docs` に「実行性能を計測する際は `tsuzuri build -O3` を使用する」旨を明記する（FP-N15）。
- **見込み**: `--trap-info` 指定時の命令数比が既定の `-O3` ビルドと同水準まで低下する（`reduce/pipeline-fold` で 2.20〜2.21 → 0.86、`weighted/filter-map-sum` で 7.04 → 同等）。
- **条件**: トラップメッセージに出力されるファイル名・行・列番号が現行から変化しないこと。

#### FP-B02 `-g` 指定時に簡約パス・ループ融合・インプレース更新規約が無効になる

- **現状**: デバッグ情報生成フラグ `-g` を指定すると、簡約パスとループ融合が実行されず（`src/driver.rs:5261-5280`）、大型所有値のインプレース更新規約も適用されない（PR64）【コード確認】。命令数比は `hof/compose5` で 1.00〜1.01 → 11.96〜11.97、`state-builder/state-ce` で 1.14 → 16.32〜16.36、`state/rec` で同等 → 3.88〜3.91 に悪化する【実測】。プロファイラで行単位のサンプルを取得するために `-g` を付与すると、関数型コードのみが実態より遅く計測される。
- **改善案**: 簡約パスとループ融合で展開した AST ノードにインライン展開元のデバッグロケーション（DWARF `inlinedAt` 相当）を付与し、`-g` 指定時も両パスを有効にする。インプレース更新規約では引数ポインタ領域を参照する `dbg.declare` を出力する。
- **見込み**: `-g -O3` の命令数比が既定の `-O3` と同水準まで改善される。
- **条件**: デバッガ上でのローカル変数表示と行番号の対応精度を現行の `-g -O3` より低下させないこと。

#### FP-B03 `-O0`（`test`・`repl`・`script`・`--backend fast` の既定）で簡約パスとループ融合が実行されない

- **現状**: `-O0` では簡約パスもループ融合も実行されず、クロージャの間接呼び出し、アダプタ、`Iter` の `next` 呼び出しがすべて残る。実行時間比は `reduce/iter-chain` で 47.00〜49.79、`take/iter-enum-take` で 60.90〜61.53、`seq/seq-map-filter` で 61.24〜61.59、`option-chain/user-map-bind` で 28.10〜28.36、`state-builder/state-ce` で 11.69〜13.29 に達する【実測】。`tsuzuri test` で実行されるテストスイートを関数型スタイルで記述すると、手続き型の数倍〜数十倍の実行時間を要する。
- **過去の判断**: PR70 Phase 4 では、簡約パス全体を `-O0` で有効化する案がビルド時間 1.208 倍（`tool.clang` は 1.578 倍）の増加を招くとして見送られた。一方、ラムダリテラルの即時適用（`$lambda`）と既知関数呼び出し解決（規則 F）のみに限定した軽量版は未計測である。また `Iter` アダプタに `-O0` でも LLVM の `alwaysinline` を付与する案（PR70 D11）は承認未取得のまま保留されており、PR71 の受け入れ条件（`iter-chain` の `-O0` 比 3.0 以下）は未達となっている。
- **改善案**:
  1. 軽量版の簡約パス（ラムダリテラルの即時適用、既知関数値の直接呼び出し化、`Iter` アダプタの `next` 展開のみ）を `-O0` で実行し、ビルド時間と実行時間のトレードオフを計測する。
  2. `-O0` においても、プロデューサとコンシューマが直結した標準ライブラリの基本パイプラインを単一ループへ直接コード生成する。
  3. `tsuzuri test` は `-O0` に加えて既定で整数オーバーフロー報告（`--overflow-report`）を有効にするため（`src/test_runner.rs:993-996`）、FP-B01（ソース位置と展開インスタンス ID の組による `LastUses` キー拡張）→ FP-B04（`--overflow-report` での簡約・融合の有効化）の順に実装した上で、`tsuzuri test` の既定モードとしてフロントエンドの軽量簡約・融合を有効にし LLVM バックエンドは `-O0` に保つ構成を計測・検討する。
- **見込み**: `-O0` の時間比の幾何平均（§2.1）が大幅に低下する（各バリアントの改善上限は `-O0` での現状の時間比）。
- **条件**: `-O0` ビルド時間の増加率を実測値で提示して承認を得ること（PW07 の基準上限は +5%）。

#### FP-B04 `--coverage` と `--overflow-report` 指定時に簡約パスとループ融合が無効になる

- **現状**: カバレッジ計測（`--coverage`）および `tsuzuri test` が既定で有効化する整数オーバーフロー報告（`--overflow-report`）では、簡約パスとループ融合が無効化される（`src/llvm.rs:3239-3247`、`src/test_runner.rs:993-996`）。C ヘッダや GPU カーネルを出力するビルドでも同様である（`src/driver.rs:5261-5280`）【コード確認】（速度差は【未計測】）。
- **改善案**: カバレッジカウンタとオーバーフロー報告用のソース位置情報を、FP-B01 の「ソース位置と展開インスタンス ID」機構を用いてインライン展開後のノードへ引き継ぐ。
- **見込み**: FP-B01 と同種のパイプラインで中間配列と間接呼び出しのオーバーヘッドが解消される【推定】。

#### FP-B05 `-Os`・`-Oz` 指定時の簡約パスとループ融合の有効化

- **現状**: 簡約パスとループ融合が有効になるのは `-O1`〜`-O3` のみであり、サイズ最適化オプション `-Os`・`-Oz` では無効になっている（`src/driver.rs:5261-5280`）【コード確認】（実行時間とバイナリサイズは【未計測】）。
- **改善案**: `-Os`・`-Oz` で簡約パス（サイズ増加上限を縮小した設定）とループ融合を有効化し、バイナリサイズと実行時間を計測する。ループ融合は中間コレクションの確保・解放コードとクロージャ記述子を消去するため、バイナリサイズも縮小する可能性がある【推定】。
- **見込み**: 【未計測】。

#### FP-B06 WebAssembly の上限付きヒープ構成で可変長ビルダのループ融合が無効になる

- **現状**: ヒープ上限が設定された WebAssembly ビルドでは、可変長ビルダ（`filter`・`choose`）を含むパイプラインのループ融合が無効化され（`src/fusion_law.rs:2479-2483`）、純粋バッファの早期解放（PM34）も適用されない【コード確認】（速度差は【未計測】）。
- **改善案**: FP-D15 の「1 パス目で要素数を数えて正確なサイズで 1 回だけ確保する」方式であれば、ピークメモリ使用量が融合前以下になるため、上限付きヒープ環境でもメモリ不足の成否を変えずに融合を適用できる。
- **見込み**: 【未計測】。

#### FP-B07 自動選択される ThinLTO のコード生成単位（CGU）境界でクロージャ間接呼び出しが残る

- **現状**: 最適化前の LLVM IR が 192 KiB 以上、かつ `-O2` または `-O3`（`-g` なし）で CGU 分割が可能な場合、自動的に ThinLTO が選択されてプログラムが複数の CGU に分割される（`src/driver.rs:6486-6506`）【コード確認】。フロントエンドが出力する IR 自体は `--lto full` と同一だが、CGU 境界をまたぐ LLVM のインライン展開が不成立となった箇所でクロージャの間接呼び出しが残存する。同じ `-O3` でもプログラム全体の IR サイズによって ThinLTO の有無が切り替わる（既定ビルドの数値が `--lto full` と `--lto thin` のどちらに一致するかで判別できる）。命令数比の比較は次のとおりである【実測】。

  | バリアント | 既定 | `--lto full` | `--lto thin` |
  | --- | ---: | ---: | ---: |
  | `callback/param-wrapped` | 9.38〜9.41 | 0.83 | 9.32〜9.34 |
  | `lists/fold-back` | 14.29〜14.54 | 4.25〜4.42 | 14.22〜14.54 |
  | `lists/map-filter-sum` | 3.80〜3.87 | 2.38〜2.42 | 3.77〜3.89 |
  | `upper/iter-chars` | 4.36〜4.39 | 3.07〜3.09 | 4.37〜4.40 |
  | `list-map/map-fold` | 2.19 | 2.19〜2.24 | 3.58〜3.61 |
  | `list-reduce/pipeline` | 3.02 | 2.52〜2.63 | 3.02 |
  | `machine/mutual-tail` | 0.83 | 0.83 | 1.12 |
  | `bsearch/rec` | 1.10 | 1.01 | 1.10 |

  一方、`--lto full` のほうが遅くなるバリアントも存在する（`table/let-capture` は既定 1.02〜1.04、`--lto full` 3.64〜3.66）。また手続き型の基準実装自体も変動する（`count/imp-hash` は `--lto full` で既定の 1.21 倍、`distinct/imp-hashset` は 1.32 倍の命令数）【実測】。小規模な単体プローブで「同等」と計測されたパターンが、192 KiB を超える実アプリケーション内でも同等になるとは限らない。アプリケーション規模では、`--lto full` により関数型 dijkstra の命令数が 5.6%、関数型 deflate が 1.9% 減少した【実測単発】（§2.8）。
- **改善案**:
  1. CGU 分割時に、コールバック特殊化で生成した関数（`tz.specialized.N`）、ラムダ本体、および呼び出しアダプタを、唯一の呼び出し元関数と同一の CGU に配置する。
  2. 呼び出し先が一意に定まるクロージャ呼び出しは、LLVM バックエンドのパスに依存せずフロントエンドで直接呼び出しへ変換する（FP-C04、FP-C06）。これにより CGU 分割の有無で結果が変化しなくなる。
  3. `--lto full` で命令数が増加するケース（`table/let-capture` および `HashMap`／`HashSet` の手続き型基準）の IR・機械語差分を調査し、原因を特定する。
- **見込み**: 上表の「既定（自動 ThinLTO）」や「`--lto thin`」での悪化分が `--lto full` の水準まで改善される（`callback/param-wrapped` で約 11 倍、`lists/fold-back` で約 3 倍）。
- **条件**: CGU 総数を維持し、並列ビルド時間を悪化させないこと。

### 4.C 関数値とクロージャ

コンパイル時に呼び出し先が静的に解決される関数値は直接呼び出しへ変換され、LLVM によってインライン展開される。本分類には、呼び出し先が未解決になるパターンを減らす改善案（C01〜C12、C21〜C25）と、動的な間接呼び出しが残った場合の 1 回あたりの呼び出しコストを下げる改善案（C13〜C20）を収録する。ソース位置の略号は EX = `src/llvm/emitter_expr.rs`、LL = `src/llvm.rs`、CS = `src/call_specialization.rs`、SI = `src/llvm_simplify.rs`、ES = `src/llvm_escape.rs`、FR = `src/llvm_frame.rs`、CK = `src/check.rs` である。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-C01 | 呼び出し先が未解決の $n$ 引数呼び出し `f acc v` | 引数 1 個ごとにカリー化アダプタ `@tz.apply.<fn>.<bound>(arg, env, i1 borrow)` を呼び出す（EX:7917-7937）。途中段は新規クロージャを返し、スカラ 1 個以外の環境はヒープに確保される（LL:7597-7619、LL:7157-7174）【IR 確認】。特殊化対象外の呼び出しは 91.1〜91.7 命令/要素（基準の 17 倍）を要する【公開値】（PR73） | クロージャ記述子に、全引数を一括で受け取るエントリポイント（2〜4 引数用の借用版・所有版）を追加する。アリティが一致すれば本体を直接呼び出し、不一致の場合のみ現行の 1 引数ずつのカリー化パスへフォールバックする（増加するのは静的記述子テーブルとアダプタコードのみ） | `callback/param-direct` の時間比 13.00〜13.31、`hof-cps/cps` の 10.99〜11.08 が低下。大 |
| FP-C02 | 借用モード呼び出しの中間段におけるキャプチャ複製 | 途中段のアダプタは次段の環境を構築する際に全キャプチャ値をディープコピーする（LL:7573-7587）。最終段でも借用渡しできない場合は環境全体を複製する（`@tz.env.clone`、LL:7588-7595）。デストラクタ（解放処理）を要するキャプチャを借用する関数は特殊化リクエストとして生成される（LL:7519-7538）ため、特殊化予算の上限超過後にもこの複製が発生する【IR 確認】【コード確認】 | FP-C01 の一括呼び出し用エントリポイントでは中間環境自体を生成しないため複製が不要になる。1 引数ずつの経路に残る呼び出しでも、呼び出し完了まで元の環境が生存している場合は中間環境からキャプチャを参照で保持する | FP-A03 の 13,173〜14,470（キャプチャサイズに比例） |
| FP-C03 | `own` 修飾なしのコールバック引数（既定の読み取り引数） | 引数が `BorrowOperand` となり、`collect_specialized_callbacks` で特殊化の対象外になる（EX:7962-7964、レコードフィールドは EX:8012-8014）。簡約パスは `BorrowOperand` を透過して解決する（SI:533-576）が再帰関数は展開しない（SI:422-464）ため、再帰で記述された高階関数は特殊化もインライン展開も行われない【IR 確認】。`std/` と `benchmarks/styles` は `own` を付与しているため既存ベンチマークでは検出されていなかった（PR73 でも原因未調査として残存） | 簡約パスと同様に `BorrowOperand` を透過してコールバックの呼び出し先を解決し、特殊化の対象に含める。キャプチャは参照で渡し、呼び出し完了後に呼び出し元で解放する（`comparison_call`、EX:7310-7396 と同方式）。特殊化対象外となった場合は `--report specialization` に出力する | `table/read-capture` 13,173〜14,470、キャプチャなしの `callback/read-nocapture` は命令数比 1.17。`-O0` では `callback/read-callback` の時間比 3.53〜3.60 |
| FP-C04 | 内側のラムダ式でラップされたコールバック、ローカル `let rec` へ渡したコールバック | `non_escaping_slot`（CS:1542-1927）が許可するのは、引数の全引数呼び出し、対象スロットへの直接転送、配列・リスト初期化関数への受け渡しのみであり、内側ラムダによるキャプチャや `Borrow(Local f)` があると特殊化スロットから除外される【IR 確認】。コールバックを 5 か所で呼ぶ `my_fold` は 5.24〜5.30 命令/要素（基準 2.94）となる【公開値】（PR73） | 特殊化対象スロットへしか流れない内側ラムダのキャプチャ、および関数リフティングされたローカル再帰関数への借用渡しを非エスケープとして許可し、レコードフィールドと同様に特殊化キーで追跡する | `callback/param-wrapped` 12.46〜12.57（9.38〜9.41） |
| FP-C05 | `if`・`match` で動的に選択した関数値 `let f = if c then g else h` | 呼び出し先解決 `target()`（CS:472-501）はローカル変数・トップレベル関数・クロージャ・部分適用のみを追跡し、簡約パスも分岐合流後の関数値情報を保持しない（SI:1118-1160）。結果として要素ごとに `select` と間接呼び出しが残り、SIMD ベクトル化も阻害される【IR 確認】（PR70 では未計測として不採用） | 全分岐が既知関数の場合、関数適用を分岐内へ押し下げる（`(if c then g else h) x` → `if c then g x else h x`）。ループ外で `let` 束縛された選択に対しては、小規模なコンシューマループを分岐ごとに複製（ループアンローリング／アンスイッチング）するか、候補集合で特殊化する | `callback/chosen` 2.03〜2.04（2.17〜2.18） |
| FP-C06 | ラムダリテラル以外の関数値を標準ライブラリの高階関数へ渡す `Array.fold f 0 xs` | 2027 エディションでは借用コールバック版（`Array.foldr` 等）へリダイレクトされる（CK:6149-6169）。関数値 `f` はヒープ確保された変換用ラッパラムダでラップされ、汎用版 `Array.foldr` が呼び出される。要素ごとに `f` の環境複製の間接呼び出し、ラッパラムダのアダプタ呼び出し 2 回と確保・解放、`f` の呼び出し 2 回が実行される【IR 確認】 | 要素がヒープ所有権を持たない `Copy` 型の場合はラッパを介さず値渡し版を呼び出す（ヒープ所有権を持つ `Copy` 型は GA29 D8 に従い対象外とする）。それ以外の場合も、`f` を借用するスタック配置の既知クロージャとしてラップする（型推論上のコールバック型自体は変更しない。GA29 D2 参照） | `callback/param-direct` 13.00〜13.31、解放 1,000,000 回/反復 |
| FP-C07 | 関数をフィールドに持つレコード（Strategy パターン、辞書渡し） | 特殊化スロットが生成されるのはレコードのフィールドのみであり（CS:138-171。ネスト深さ 8 未満、利用者定義 `Drop` なし）、タプル・共用体ペイロード・配列には対応していない。また簡約パスのインライン展開トリガは関数型引数のみであり、既知関数を格納したレコード引数を対象としていない（SI:3101-3162）。要素ごとにフィールドロード 4 回、関数ポインタロード 2 回、間接呼び出し 2 回が残る【IR 確認】 | 既知関数をフィールドに持つレコード引数を簡約パスのインライン展開およびコールバック特殊化のトリガに追加し、タプル要素にも特殊化スロットを拡張する | `callback/strategy` 3.36〜3.40（3.34〜3.35） |
| FP-C08 | 後続の処理でも参照される所有値をキャプチャした `let` 束縛クロージャ | 簡約パスが既知関数のキャプチャとしてインライン置換するのは、リテラルおよび解放不要なイミュータブル変数のみである（SI:466-481、657-679。PR70 D4）。所有配列等をキャプチャして `let` 束縛すると、クロージャ生成時に配列全体のディープコピーとヒープ環境の確保が発生する【IR 確認】（呼び出し箇所へラムダ式を直接記述した場合は発生しない） | クロージャが外部へエスケープせず、キャプチャされた所有変数がクロージャの生存期間中にムーブも変更もされない場合、ディープコピーではなく共有参照でキャプチャする | `table/let-capture` 1.10〜1.13（解放 1 回/反復）。ループ内で生成する場合は要素数に比例 |
| FP-C09 | 継続渡しスタイル（CPS）の再帰 `go xs (i + 1) (\r -> k (r + v))` | 再帰 1 段ごとに 24 バイトの継続クロージャ環境をヒープ確保し、巻き戻し時に環境解放と間接呼び出しを実行する【IR 確認】 | FP-L02（サイズクラス別フリーリストのインライン解放）と FP-C01 で 1 段あたりの確保・呼び出しコストを削減する。継続の生成箇所が閉じている場合の非関数化（タグ付きデータ構造とループへの変換）は設計規模が大きいため別チケットで検討する | `hof-cps/cps` 10.99〜11.08、解放 100,000 回/反復 |
| FP-C10 | 非エスケープ環境のスタック配置条件の制限 | クロージャが直接呼び出し先・`\|>` の右辺・特殊化対象スロット以外の位置に現れるとエスケープ扱いでヒープ配置になる。非エスケープの別クロージャにキャプチャされた場合もエスケープ扱いとなる（ES:68-175）。さらに再帰関数内（上限超過懸念）や Windows ターゲット（EX:258-266）では常にヒープ配置となる（スタック環境の上限は 1 環境 1,024 バイト、1 関数 4,096 バイト。FR:15-19、379-391、498-513）【IR 確認】 | 再帰関数内でも末尾呼び出し引数に渡されないクロージャはスタック配置を許可し、非エスケープ判定をキャプチャ先のクロージャへ推移的に伝播させる。Windows ターゲットでも固定サイズフレーム内でのスタック配置を有効化する | 小〜中（LLVM がインライン展開できない関数で有効）【推定】 |
| FP-C11 | `own` コールバック引数を取る汎用再帰関数（未特殊化時） | 呼び出し先が動的で特殊化できない場合や特殊化予算を超過した場合、再帰呼び出し（木構造の各ノード等）ごとに `@tz.closure.clone` 2 回と解放 1 回が実行される【IR 確認】 | ラッパのエントリ関数でコールバックの所有権を保持し、内部の再帰ループでは共有借用でコールバックを引き回す | 中 |
| FP-C12 | コールバック特殊化と簡約インライン展開の予算上限 | 特殊化上限は 1 関数本体あたり 256 個・プログラム全体で 16,384 個と関数サイズに無関係な個数制限になっている（CS:3-4、304-391）。簡約インライン展開は本体 256 ノード以下・深さ 32・増加量 $\max(\text{元の } 4\text{ 倍}, 1024)$ ノードである（SI:93-98、292-309）。また簡約パスで変化が生じても、直後のループ融合パスで変化がなければ次イテレーションの簡約が実行されない（LL:3256-3279）【コード確認】 | AST ノード数で重み付けした特殊化予算へ変更し（PR73 の先送り事項）、簡約パス単体で変化があった場合も不動点に達するまで再実行する。上限到達時は `--report specialization` に出力する | 上限到達する大規模コードで大【推定】 |
| FP-C13 | 環境ポインタ枠へ即値格納できる複数小サイズキャプチャ | ヒープ確保なしに環境ワード（8 バイト）へ即値パックされるのは「スカラ変数 1 個のみ」に限定されている（LL:7157-7174）【コード確認】 | 合計 8 バイト以下に収まる複数個のプリミティブ値（`i32` 2 個、`bool` と `i32` など）を 1 ワードへビットパックしてヒープ確保を省略する | 微〜小 |
| FP-C14 | レコードの単一フィールドのみを参照するラムダ式 | 参照されるフィールド単体ではなくレコード変数全体がキャプチャされるため、`i64` フィールド 1 個を読むだけのラムダ式でも 48 バイトの環境になる【IR 確認】 | 読み取り専用のフィールド射影のみを行うキャプチャをフィールド単位に分解する。8 バイト以下になれば即値キャプチャ化され、簡約パスの既知関数条件も満たしやすくなる | 小 |
| FP-C15 | 借用クロージャ引数の受け渡し規約 | スタックスロットへのポインタ渡しになっており、属性は `noundef nonnull align 4 dereferenceable(8)` のみである（`src/llvm_facts.rs:555-640`）。ループ反復ごとに `{記述子, 環境}` ペアと関数ポインタの再ロードが発生する【IR 確認】 | レジスタ 2 個（`{ptr, ptr}`）による値渡しへ変更し、静的記述子からの関数ポインタロードに `!invariant.load` を付与する（PM02 ではメタデータ単独で効果がなく取り下げられたため、値渡し化と組み合わせて再計測する） | 微 |
| FP-C16 | カリー化アダプタの呼び出し規約と借用分岐 | C 呼び出し規約（`ccc`）を使用し、`%env` に属性がなく、実行時に `i1 %borrow` フラグを検査して分岐している（LL:7314-7320、7628-7635）【IR 確認】 | 内部呼び出し規約 `fastcc` と `nonnull` 属性を付与し、借用版と所有版を記述子の別エントリポイントに分離して実行時分岐を除去する | 微（Win64 ABI では 2 ポインタ戻り値のメモリ退避が解消され小）【推定】 |
| FP-C17 | アダプタからクロージャ本体へのキャプチャ展開渡し | アダプタが全キャプチャを個別引数に展開して本体関数へ渡すため、大型の複合型キャプチャでは呼び出しごとに全フィールドのロードが発生する【推定】 | インライン展開されない本体関数に対しては、環境構造体へのポインタをそのまま受け取るエントリポイントを使用する | 微〜小 |
| FP-C18 | 環境を持たないクロージャやスタック環境に対する不要な解放コード出力 | `@tz.closure.drop({@tz.desc..., null})` や、スタック環境に対するアドレス範囲検査付きの解放コードが出力される（`-O3` では LLVM が除去する）【IR 確認】 | 環境が null であることが静的に判明しているクロージャおよびスタック配置クロージャに対しては解放呼び出し自体を生成しない | 微（`-O0` 実行速度およびコンパイル時間） |
| FP-C19 | スタック配置クロージャ環境のアラインメント切り上げ | キャプチャ変数ごとに 16 バイト境界へ切り上げてスタック環境予算を消費し、`align 16` で配置している（FR:384-387）【コード確認】 | 各キャプチャ型の自然アラインメントでパッキングし、4,096 バイト予算内に収まるスタック環境数を増やす | 微 |
| FP-C20 | 借用コールバック版の高階関数におけるスカラ要素の参照渡し | インライン展開されないコールバックに対して `i64` 等のスカラ要素も `ref`（ポインタ）で渡されるため、1 要素あたりメモリアクセスが 1 回増える【推定】 | 要素がヒープを持たないスカラ `Copy` 型の場合は値渡しエントリを使用する | 微 |
| FP-C21 | 利用者定義コンビネータの組み合わせ（`my_map` と再帰版 `my_fold`） | 再帰関数はループ融合則のコンシューマ対象外である（`src/fusion_law.rs:384-416`）ため、2 個の中間配列が確保・走査される【実測】 | FP-D14（添字を `0` から `xs.length` まで 1 ずつ進める自己末尾再帰を前方順次走査コンシューマとして認識させる） | `hof/user-combinators` 4.24〜4.49（2.40〜2.55）、解放 2 回/反復 |
| FP-C22 | 部分適用のまま返却・格納されるクロージャや関数を返すパイプライン右辺（`x \|> make_adder`） | ヒープ確保されたクロージャが残る（PR55 の対象外）。`@tz.alloc` の静的呼び出し箇所数は関数型の deflate／dijkstra／regex で 153／109／360 か所（手続き型は deflate 34／regex 59 か所）となっている【公開値】 | 部分適用を返す関数の戻り値サマリを関数間で伝播させ、呼び出し元で残りの引数が揃う箇所を直接呼び出しへ変換する | 中【推定】 |
| FP-C23 | ループ外で定義したクロージャのループ内反復呼び出し、および `Rc`・`Arc`・`Drop` 存在時の消費呼び出し無効化 | 最終使用以外の呼び出しでは環境複製が発生する（PR65 D2）。また `Rc`・`Arc`・利用者定義 `Drop`・ObjC・COM 型を扱う関数がモジュール内に 1 つでも存在すると、プログラム全体でクロージャの消費呼び出し最適化と `IO.run` 直接実行が無効化される（`io_direct::watches`、PW06 D10）【公開値】 | 環境を消費しない読み取りクロージャ呼び出しでは最終使用でなくても環境複製を行わない。また `io_direct::watches` の無効化判定をプログラム全体ではなく関数単位・型単位に局所化する | 中【推定】 |
| FP-C24 | `Iter.unfold` のクロージャ環境と状態タプル受け渡し | `Iter.map` と比較して環境構造体の扱いが 1 段多く（PR83）、本調査の `range/iter-unfold` では時間比 3.77〜3.81（命令数比 4.28〜4.29）となっている【実測】 | 初期状態とステップ関数を単一のイテレータ構造体内にフラットに保持し、`Maybe` のタグ判定を 1 回に削減する | 3.77〜3.81 |
| FP-C25 | 同一関数本体を複数箇所へインライン展開した際の `LastUses` 情報の退化 | `LastUses` がソース位置（`Span`）のみをキーとしているため、2 か所に展開されると両箇所の最終使用判定の論理積（安全側）に丸められ、ムーブ可能な箇所がディープコピーに退化する場合がある（PR70 仕様節）【公開値】 | `LastUses` のキーを「ソース位置と展開インスタンス ID」の組に変更する（FP-B01 と共通の基盤） | 小【推定】 |

### 4.D コレクションパイプラインのループ融合

ループ融合則（`src/fusion_law.rs`、以下 FL）は、「配列・リスト・`Vec` を生成する式（生成側／プロデューサ）」と「先頭から順に全要素を走査する式（消費側／コンシューマ）」の組を単一のループへ融合する。融合が成立すれば手続き型のループと同一の IR が生成される（§2.7）。本分類では、融合の対象外となる条件を緩和する改善案と、融合後のループに残るオーバーヘッドを削減する改善案を扱う（`Seq`・`Iter`・`List` 固有の項目は 4.G・4.H に記載する）。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-D01 | コンシューマのコールバックが配列の添字参照や変数除算などトラップし得る演算を含むパイプライン `Array.map f xs \|> Array.fold (\acc v -> acc + t[v & 7]) 0` | プロデューサが副作用・トラップ・ヒープ確保・非停止を伴わない式（`p_is_silent`）であっても、コンシューマ本体に確保・トラップ・非停止・I/O が一切ないことを融合条件としている（FL:2900-2907、`src/effects.rs:5475-5480`）。定数除算のみ融合される【IR 確認】 | 現行コードで `p_is_silent`（副作用・トラップ・確保・非停止なし）と判定済みであり、かつ出力要素数がループ開始前に確定するプロデューサに限り、コンシューマ本体 `K` の禁止エフェクトから `Trap` のみを除外する専用定数を導入する（`p_is_silent` 自体と多段融合の判定に使う `FUSION_FORBIDDEN_FOLD`、可変参照経由の書き込み検査、コンシューマの `Alloc`・`Diverge`・`Io` 禁止、およびループ前の静的上界検査 `WasmHeapFits` は維持する。省略された中間配列で実行時のヒープ残量不足 OOM が起きなくなる点は `docs/language/03-types-and-memory.md` および現行融合と同じ保証水準である） | `fuse-table/map-fold-table` 3.25〜3.31（2.26） |
| FP-D02 | アキュムレータ変数を `let ys = ...` より前に宣言した形、および `for y in Array.map f xs do ...` | 検査対象ブロックの外側で宣言されたローカル変数への代入および `ref mut` 借用を外部副作用として判定し融合を拒否する（`src/effects.rs:6077-6103`）。また `for` の走査対象に直接関数呼び出しを書いた形は融合パターンとして認識されない（FL:766-768）。`let ys` を先に宣言すると融合される【IR 確認】 | 外部へエスケープせずプロデューサからも参照されないローカル変数への書き込みを融合阻害エフェクトから除外する。また `for` の走査対象式がコレクション生成呼び出しである場合は内部で一時 `let` 束縛へ正規化してから融合パスを適用する | `fuse-for/for-call` 3.10〜3.20、`fuse-for/acc-first` 3.16〜3.25（`let-first` は同等） |
| FP-D03 | 配列を返すパイプラインの末尾が `filter`・`choose` である形、および `Array.map` 3 段以上の連鎖 | 下流ペアを先に融合すると変換後のループ内に `Vec.with_cap`・`Vec.push_mut` が現れるため、FP-D01 のエフェクト条件によって上流との追加融合が停止する。例外許可されているのは「可変長ビルダの直後に `map` が続く形」のみである（FL:3249、3286-3291）。`map \|> map \|> map` は後ろ 2 段のみが融合され、配列確保が 2 回発生する【IR 確認】【コード確認】 | コンシューマ自身が結果構築のために使用する内部ビルダ操作をエフェクト判定から除外するか、上流ペアから順（トップダウン）に融合を適用する | `fuse-array/map-filter` 1.82〜1.84、`fuse-three/three-maps` 1.73〜1.83（`filter \|> map` は同等） |
| FP-D04 | 要素数のみを参照する `xs \|> Array.filter p \|> Array.len` | `.length`／`Array.len` のみの参照を融合対象として許可しているのは、出力長が事前に確定するプロデューサ（`map` 等）に限られる（FL:1781）。`filter` では `Vec` を動的拡張しながら全要素を書き込んだ後に要素数だけを読み取っている【IR 確認】 | 可変長ビルダの結果に対する唯一の使用が `.length`／`Array.len` である場合、要素バッファを確保・格納せず条件一致数のみをカウントする（`Array.count p xs` と同一のループへ変換する） | `fuse-len/filter-len` 8.40〜9.04（`Array.count` は同等） |
| FP-D05 | 早期終了するコンシューマの手前にトラップし得るプロデューサがある形 `Array.map (\v -> 100 / v) xs \|> Array.exists p`、`String.chars s \|> Array.exists p` | 早期終了によって後続要素のトラップ評価が省略されるのを防ぐため融合対象外となり、全要素の中間配列を構築してから走査する（FL:2838-2848）。また `String.chars` は範囲内判定（FL:2704）が `TypedExprKind::Length` のみを見て `StringLength` を扱っていないため非トラップと判定されない【IR 確認】【コード確認】 | コンシューマ本体がトラップ・非停止を含まない場合に限り、`break` 分岐および早期 `return` の直前を含むすべての早期終了経路に「残りの要素に対してプロデューサのトラップ条件のみを検証する軽量ループ」を配置して中間配列確保をなくす。また範囲内判定に `StringLength` を追加し、関数名の特別扱いなしで `String.chars` を非トラッププロデューサとして融合させる | 中【推定】 |
| FP-D06 | `Array.init n f \|> コンシューマ` | 簡約パスはコード生成が名前で特別扱いする `Array.init` をインライン展開しない（SI:448-450、3844-3854）。その際、ローカル変数に束縛されたクロージャ引数を `instantiate_index_fn` が解決できないため融合されない（FL:1333-1347、1769）。`List.init` や配列初期化式 `new [T](n, f)` は融合される【IR 確認】 | `instantiate_index_fn` で既知クロージャに束縛されたローカル変数を解決できるようにする | `fuse-init/init-sum` 2.42〜2.64（`new [i64](n, f)` は 0.98〜0.99） |
| FP-D07 | 中間要素型が解放処理を要するパイプライン（`[string]`、ネスト配列、ヒープ所有レコード、`Result<_, string>`） | 中間要素が `Drop`（メモリ解放）を要する型は一律で融合対象外となっている（FL:844-846、991-993）【IR 確認】 | 利用者定義のカスタム `Drop`（副作用を伴うデストラクタ）を持たない標準ヒープ所有型を融合対象に許可し、各反復で生成要素をコンシューマへ渡して反復末尾で解放する（カスタム `Drop` がないため解放タイミングを要素単位にしても観測可能な意味論は変わらない） | `result/array` 1.17〜1.19（1.22）。文字列配列を経由するパイプライン全般で中〜大【推定】 |
| FP-D08 | 同一配列または同一プロデューサを複数の集計関数で走査する形（`Array.min xs`・`Array.max xs`・`Array.sum xs`、3 回の `Array.fold`） | 集計関数ごとに配列全体を再走査する。プロデューサの結果変数を 2 つ以上のコンシューマが参照する場合は単一使用条件を満たさず中間配列も生成される（FL:1773-1941）【IR 確認】 | 同一入力を読み取り、間に書き込みを含まない複数の独立した集計ループを 1 パスのループへ水平融合（horizontal fusion）する。空配列でトラップする `Array.min`・`max` を含む場合は融合ループの直前に非空検査を 1 回置いて元の位置で報告する。単独呼び出しの専用 SIMD カーネルより遅くならないよう FP-D19 を前提とし、逆アセンブルで SIMD ベクトル化を確認できた型（まず整数型）のみを対象にする | `stats3/three-passes` 2.67〜2.68、`stats3/three-folds` 2.09〜2.13 |
| FP-D09 | 添字アクセスや部分切り出しを行うコンシューマ（`take`・`skip`・`sub`・`truncate`・`rev`・`last`・`[k]`、`reduce`・`fold_back`・`min_by`・`try_find_index`・`contains`・`iteri`・`fold2`・`average`、`map2`／`zip` の入力） | 現行融合則の対象外である（PR71 の対象外節）。`Array.map f xs \|> Array.take 5 \|> Array.sum` は入力全要素を計算し、配列確保 2 回とコピー 1 回を実行する【IR 確認】 | 副作用・トラップ・確保を伴わないプロデューサを「添字 $i$ から要素値を返すランダムアクセスビュー」として扱い、`take`・`skip`・`sub`・`rev`・`last`・`[k]` および `map2`／`zip` の入力を添字変換で直接融合する。順次走査系の残りの関数は FP-I04 で `for` ループへ書き換えて既存融合則の対象にする | `fuse-prefix/map-take` 3,043〜3,160、`fuse-pick/map-index` 8,317〜8,874、`take/array-take` 2.63〜2.70、`find/map-find` 5.82〜5.96 |
| FP-D10 | `if`・`match` の分岐結果として選択されるプロデューサ | 条件式の合流結果をプロデューサとして認識しない【IR 確認】 | コンシューマ側の AST サイズが小さい場合、コンシューマを各分岐の末尾へ押し下げて分岐ごとに融合させる | 小〜中 |
| FP-D11 | `Array.collect`、`Array.append xs ys \|> コンシューマ`、`Array.partition`、`Array.unzip` | `collect` は要素ごとに内側配列を生成して `Vec.push_owned` で集めた後に `Array.concat` で再結合する（`std/Array.tz:542-548`）。`append` は新規確保 1 回とコピー 2 回、`partition` は容量未指定の `Vec` 2 個、`map` 後の `unzip` は配列確保 4 回を伴う【IR 確認】 | `collect` を単一出力バッファへのネスト走査で記述し、内側プロデューサがバッファ追記ループへ融合されるようにする。`append` を 2 区間の連接プロデューサとして融合可能にする。`partition` は純粋な条件関数の場合に事前カウントで正確なサイズを確保し、`unzip` は 1 パス走査にする | `flat/collect` 37.05〜39.74（解放 1,000,006 回/反復）、`partition/partition` 15.83〜16.51、`rev-append/rev-append` 10.48〜11.63 |
| FP-D12 | `Array.pairwise`、`Array.windowed` | `pairwise` はプロデューサとして認識されない（`std/Array.tz:1463`）。`windowed` はウィンドウ（部分列）ごとに長さ $k$ の新規配列をヒープ確保するため $O(N \cdot k)$ の時間と $N$ 回の確保を要する（`std/Array.tz:1473`）【IR 確認】【コード確認】 | `pairwise` を `new [('a * 'a)](n - 1, \i -> (xs[i], xs[i + 1]))` で実装して既存融合則の対象にする。またヒープ確保を行わずにスライスビューを順次返す `Iter` アダプタ（ウィンドウ走査）を追加する | `pairwise/pairwise` 12.62〜16.71、`pairwise/windowed` 23.31〜23.60（解放 1,000,000 回/反復） |
| FP-D13 | その他の融合除外条件 | プロデューサまたはコンシューマが再帰・`@inline(never)`・`@cold`・コントラクト付き・`return`／`try` を含む関数である場合（FL:384-416、5199-5209）、プロデューサが `let mut` 変数に束縛されている場合（FL:838）、プロデューサが複数箇所で要素追加しコンシューマ本体が 64 ノードを超える場合（FL:2486-2492）、結果要素が借用を含む場合（FL:2246-2248）、ラッパ関数が 3 段を超える場合（FL:34）、カスタム `Drop` の解放順制約にかかる場合（FL:2537-2546）【コード確認】 | 条件ごとに制限を緩和する。`return` を含む標準ライブラリ関数は FP-I05 で書き換える。64 ノード上限はコンシューマ本体をローカル関数化してコード複製を回避する。再代入のない `let mut` はイミュータブル束縛と同等に扱う。事前条件コントラクトはループ開始前に 1 回検証できる形を許可する | 条件ごとに中【推定】 |
| FP-D14 | 添字を `0` から配列長まで進める自己末尾再帰コンシューマ（利用者定義の `fold`） | 再帰関数は融合則のコンシューマ対象外となっており、自己末尾再帰のループ変換パスは融合パスの後段で実行される【コード確認】 | `src/self_tail.rs` の解析で「添字が `0` から 1 ずつ増加し、`xs[i]` のみを読み取り、`i >= xs.length` で終了する」と判定できる自己末尾再帰を前方順次走査コンシューマとして融合パスに連携する | FP-C21 の 4.24〜4.49 |
| FP-D15 | `filter`・`choose`・`find_all` の出力を構築する可変長ビルダ | 容量が `0 → 4 → 2 倍` と段階的に拡張され、条件一致要素ごとに容量検査が入るほか、最終配列に最大 2 倍の未使用領域が残る。Mach-O では 1 MiB 以上の再確保が新規確保＋コピーになる（LL:2227-2255）【IR 確認】。なお PR71 D5 では、入力長で一括確保する案（6.99 → 6.04 命令/要素）がピークメモリ増加を理由に見送られている | 条件関数が副作用・トラップを持たない場合は、1 パス目で条件一致数を SIMD でカウントして正確なサイズで 1 回だけ確保し、2 パス目で書き込む。それが適用できない場合も初期容量を $\min(N, 16)$ とし、分岐レス書き込み（`out[len] = v; len += keep`）を用いる（ピークメモリは現行以下を維持する） | `filter-build/filter-map` 1.33〜1.37、`filter-build/choose` 1.28〜1.38（解放 3 回/反復） |
| FP-D16 | 長さ 0 の空配列生成における 1 バイト確保 | 長さ 0 の `NewArray` と `Vec.__into_array` が 1 バイトのヒープ確保を行う（`Vec.to_array` は `{null, 0}` を返す）【IR 確認】 | 空配列ではヒープ確保を行わず `{null, 0}` または静的な空バッファアドレスを返すよう統一する | 微 |
| FP-D17 | 所有一時配列に対する非融合ステージ `Array.map f xs \|> Array.sort` | 標準ライブラリの配列コンビネータはいずれも `ref ['a]` を受け取って新規配列を確保する（`std/Array.tz:429-459`、1906）。また `Array.sort`・`rsort` は入力を複製するモードで呼ばれ、インプレース再利用モードは 2 引数の転送関数（`sort_with` 等）経由でのみ選択される（`resolve_sort_builtin`、EX:6694-6890）【IR 確認】【コード確認】 | 実引数が所有一時値または最後の使用となる所有ローカル変数である場合、既存バッファをインプレースで上書きするパス（同一要素サイズの `map`、複製なしの `sort`／`rsort`）を選択する | `move/owned` 1.66〜1.71（最大 RSS 70.1 MiB、基準 47.2 MiB） |
| FP-D18 | 配列とリスト間の境界変換 `Array.map f xs \|> Array.to_list`、`xs \|> Array.to_list \|> List.filter p` | 配列バッファとリストチャンクの双方を確保してコピーする。また `List.filter`・`List.scan` は末尾で `Array.to_list (Vec.to_array v)` を呼ぶため、確保・コピー・解放が 1 回ずつ余分に発生する（`std/List.tz:286-299`）【IR 確認】 | プロデューサ直後の `Array.to_list` を単一チャンク構築 `new [\|T\|](n, f)` へ融合する。リストを返す可変長ビルダでは先頭にチャンクヘッダ（24 バイト）分の領域を空けたバッファへ直接要素を書き込み、再コピーなしで単一チャンクのリストとして完結させる | 小〜中 |
| FP-D19 | `Array.map` 直後の `Array.max`・`Array.min` | ループ融合自体は成立するが、`Array.max` 内部の `match best: Maybe<'a>`（`std/Array.tz:1170-1203`）がループ内に残り、`Maybe` のタグが反復間の `phi` になるため SIMD ベクトル化が不成立となる（単独の `Array.max` はランタイムの SIMD カーネルを呼び出す）【IR 確認】 | ループ前に空配列検査を 1 回行い、先頭要素 `xs[0]` でアキュムレータを初期化して添字 `1` から走査する構造に書き換える | `max/map-max` 3.79〜3.84（2.67。`map \|> fold` で記述した最大値は同等） |
| FP-D20 | 早期終了を伴う検索ループ（`exists`・`forall`・`contains`・`try_find`・`find_index`） | 1 要素ずつ条件分岐するスカラループが生成される【IR 確認】 | プロデューサと条件関数が副作用・トラップを持たないスカラ演算である場合、64 要素程度のチャンク単位で SIMD 比較マスクの論理和を計算し、チャンク境界でのみ早期終了判定を行う | 条件一致位置が後半にある長い走査で中〜大【推定】 |
| FP-D21 | 融合済みループ冒頭の `heap_fits` オーバーフロー検査 | ネイティブターゲットでも融合パイプラインごとに要素サイズ乗算の上限比較とトラップ分岐が 1 つ残る（FL:2989-2993）【IR 確認】 | 既存の入力配列長から上界が保証される場合は `assume(len >= 0)` と併せて `assume(len <= MAX / elem_size)` を付与して冗長な検査を除去する | 微 |
| FP-D22 | 短配列に対する整数版 `Array.sum`・`min`・`max` | 要素数にかかわらず常にランタイムの SIMD カーネル関数を呼び出す（EX:761-790）【コード確認】 | 要素数が少ない場合（32 要素以下など）または定数長で小さい場合は関数呼び出しを行わずインラインループを展開する | 微〜小 |
| FP-D23 | 同一関数内で生成した単一チャンクリストの直後走査 | 単一チャンクであることが静的に自明なリストに対しても、チャンクヘッダの再ロードと次チャンク追跡用の外側ループが出力される【IR 確認】 | 単一チャンク生成式（`new [\|T\|]` 等）から直接渡されたリスト走査では外側ループを省略し、内側スライスループのみを出力する | 微 |
| FP-D24 | プロデューサ結果に対する `Iter.slice (ref (Array.map f xs))` | `Iter.slice` がコンシューマとして認識されないため中間配列が生成される（PR71 の対象外）【公開値】 | プロデューサに対する `Iter.slice` を前方順次走査またはランダムアクセスビューへ融合する | 中【推定】 |
| FP-D25 | インライン展開されない関数境界をまたぐ生成と走査 | 配列を生成して返す関数とそれを消費する関数が分離しており、インライン展開上限を超える場合は融合されない（PR71 の対象外）【公開値】 | 単一ビルダの結果を返す関数に対し、「要素ごとの出力シンク関数」を受け取るコンシューマ融合用の特殊化バリアントを生成する | 中【推定】 |
| FP-D26 | 中間要素がタプルとなる融合パイプライン（タプルへ射影してから `fold`） | 中間配列は消去されるが、元のレコードを直接読むループより命令数・実行時間ともに増加する【実測】（IR の詳細原因は未確認） | 融合時に生成された一時タプル（複合型）をフィールド単位のスカラ SSA 値へ分解してコンシューマ本体へ渡す（FP-M01 と同機構） | `weighted/tuples` 1.60〜1.65（1.80〜1.81） |
| FP-D27 | 文間に `Drop` 型の解放が挟まるパイプライン（GC35）、およびループ条件内追記プロデューサと `break` コンシューマの組（GD68） | 解放順序保証のため融合対象外となる【公開値】 | 既存の解放タイミングを維持したまま単一ループへ融合できる配置条件を追加する | 小【推定】 |

### 4.E 再帰・パターンマッチ・代数的データ型

アキュムレータ引数を持つ自己末尾再帰および `let rec` ループは、フロントエンドで直接ループへ変換され、SIMD ベクトル化も適用される（§2.7）。本分類では、それ以外の再帰構造、再帰的共用体（二分木・リスト等）のセル再利用、および `match` 式のコード生成に関する改善案を扱う。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-E01 | 木構造やリストを再構築する再帰 `Node (insert k l, v, r)`、`Cons (h + 1, lmap t)` | FP-A04 と同様、コンストラクタ引数内の自己再帰呼び出しはループ化されない（`src/self_tail.rs:190-216`）。セル再利用が成立していても、ノードごとに再帰呼び出し・復帰・スタックフレーム確保が残る【IR 確認】 | FP-A04 の改善案 1（結果の書き込み先アドレスを持ち回る TRMC ループへの変換）を適用する | `bst-sum/insert-sum` 2.14〜2.39、`bst-map/insert-map-sum` 2.20〜2.26、`bst-height/insert-height` 1.83〜2.15 の一部（残りは FP-L01〜L05 の確保・解放コスト） |
| FP-E02 | 分割統治による再帰 `f lo mid + f mid hi` | フロントエンドでのループ化はなく、LLVM が 2 つの再帰呼び出しのうち片方のみを末尾ループ化する（PW07 の記録）。葉の個数に比例する再帰呼び出しが残る【実測】 | 自己再帰呼び出しを 1〜2 段インライン展開して葉付近の呼び出し回数を削減する。さらに基底条件が区間長しきい値以下である単純な集約は、小区間を手続き型ループへ切り替える | `sum-recursion/divide-conquer` 8.59〜8.91（11.49〜11.76） |
| FP-E03 | セル再利用が適用されない記述パターン | 次のパターンではセル再利用が無効になり、ノードごとに新規確保と解放が発生する【IR 確認】【コード確認】。(1) `match` 対象をそのまま返すガード付き分岐が 1 つでも存在すると全分岐で再利用が無効になる（`src/llvm_recursive.rs:2167`）。(2) 構築用ヘルパ関数 `mk l v r` を経由してノードを生成する。(3) ノードの確保サイズとアラインメントが一致する別の共用体型へ変換する（:2187、:2215）。(4) いずれかの分岐に読み取りビュー束縛がある（:2127-2133）。(5) `match` 対象が可変ローカル変数である（:2174-2178） | 再利用可否を `match` 全体ではなく各分岐（実行パス）単位で判定する。小規模な構築ヘルパは型付き IR でインライン展開するか再利用セルを引数で受け渡す。別の共用体型への変換は、`system`・`counting`・`host` アロケータや ASan でも境界外書き込みにならないよう「確保サイズとアラインメントの一致」（またはメモリ保持量の膨張を抑える範囲での「新型のサイズとアラインメントが元セル以下」）を条件に再利用を許可する | `reuse/guard` 1.40〜1.72（3.04）、`reuse/helper` 1.38〜1.55（2.61）。解放回数は 4,141,858 回/反復（直接構築は 200,000 回/反復） |
| FP-E04 | 再利用セルに対する冗長なフィールド書き込み | ムーブ済みの子フィールドへ一度 null を書き込み、タグや変更のないフィールドも再ストアしている。所有ノードのポインタ引数にエイリアス属性がない（`src/llvm_facts.rs:595-597`）ため、再帰呼び出しをまたぐ冗長なストアを LLVM が除去できない（`insert` では 1 ノードあたり必要なストアが 1 回であるのに対し 5 回出力される）【IR 確認】 | クロージャキャプチャや借用変換ワーカーを除き、最終的な受け渡しがムーブになる所有共用体ポインタ引数にのみ `noalias noundef` を付与する（空バリアントが null 表現になる型には `nonnull` を付けない）。ムーブ済み子フィールドの null クリアは事前に省略を決めず、行数上限到達や早期脱出で汎用デストラクタを呼ぶフォールバック経路の直前にのみ出力し、ホットパスでは同一バリアントのタグおよび未変更フィールドの再書き込みと併せて省略する | 中 |
| FP-E05 | ネストパターン一致後の一部ムーブ済みノードの解放 `\| Add (Num 0, x) -> simp x` | 汎用デストラクタ関数が呼び出され、タグの `switch`、子ポインタの再ロード、null 検査、3 か所の解放呼び出しが分岐ごとに実行される。専用解放コードが出力されるのは全所有子をムーブした単一セルのみである（`src/llvm_recursive.rs:2369-2413`）【IR 確認】 | パターンマッチで確定した構造情報に基づき、未ムーブ部分のみを直接解放する命令列（例: `free(left); free(e)`）を生成する | 構文木簡約などの代数的データ型操作で中 |
| FP-E06 | `ref` 共用体・ネストパターン・ガード付き `match` の分岐コード生成 | フロントエンドで `switch` 命令や決定木を生成せず（`switch_plan` が `None` を返す、`src/llvm_control.rs:524-536`。PR67 D8）、各分岐で対象・親タグ・子タグを再ロードして `llvm.assume` を出力する。ネストパターンとガード付き `match` にはトラップ用の失敗ブロックも残る【IR 確認】（網羅性フラグを `TypedMatch` に保持する試作では 21.30 → 20.02 命令に減少【公開値】PR67） | パターンマッチ決定木を構築してタグのロードを共有し、型検査で網羅性が証明済みの `match` では失敗ブロックを `unreachable` にする | `-O3` で小、`-O0` とコンパイル時間で中 |
| FP-E07 | パイプ演算子で記述した多引数の自己末尾呼び出し `(acc + xs[i]) \|> go xs (i + 1)` | パイプ形式を自己末尾呼び出しとして認識するのは 1 引数関数のみである（`src/self_tail.rs:309-314`）。2 引数以上では通常の `call` と `ret` が出力され、ループ化は `-O1` 以上の LLVM に委ねられている【IR 確認】 | 左辺を先に評価するパイプ演算子の評価順序を維持したまま、多引数のパイプ末尾呼び出しを `src/self_tail.rs` のループ変換対象に追加する（AST 上で単純に `f a b x` へ書き換えると評価順序が逆転するため行わない。PR55 参照） | `-O3` は同等。`-O0` の時間比は `pipe/pipe-tail` 2.86〜2.88（直接呼び出しは 0.24〜0.25） |
| FP-E08 | 借用引数やクロージャ引数を差し替える自己末尾呼び出し（`member (ref l) k`、継続渡し） | フロントエンドでは `call` と `ret` で出力され、`-O1` 以上でのみ LLVM がループ化する。`-O0` では再帰深さ分のスタックフレームを消費する【IR 確認】 | ヒープ上の子ノードへの再借用（`ref l`・`ref r`）を自己末尾ループの更新引数として許可する。またカリー化アダプタ `@tz.apply.*` 末尾の転送呼び出しに `musttail` を付与する | `-O3` で小、`-O0` で大 |
| FP-E09 | 相互末尾再帰における `musttail` 適用条件と範囲情報の消失 | `musttail` が付与されるのは、同一強連結成分（SCC）・同一 LLVM 引数シグネチャ・借用引数なし・64 ビット以下のスカラ戻り値のすべてを満たす場合に限られる（EX:2380-2397、`src/llvm_escape.rs:618-627`）。また相互再帰サイクル内で更新される引数はエントリ範囲情報を失う（`src/ranges_entry.rs:855-881`）ため、`xs[i]` の境界検査が残る【IR 確認】【コード確認】 | 相互再帰 SCC 全体で範囲情報の不動点解析を行って非負添字の保証を維持し、不変の共有借用引数やレジスタ返却される複合型戻り値でも `musttail`（または単一関数へのトランポリン／ステートマシン融合）を適用する | `machine/mutual-tail` は既定で 0.69、`--trap-info` の命令数比は 1.12 |
| FP-E10 | 所有リストの `c :: rest` 分解における非 `Copy` 先頭要素の取り出し | `match` が先頭要素をムーブしてゼロクリアした直後に、`list_pop_front` がその先頭スロットを再ロードして解放判定を行う（`src/llvm_list.rs:648-657`）。要素ごとに 16 バイトのゼロストア、ヘッダロード 2 回、条件検査と解放分岐が発生する【IR 確認】 | 先頭要素をムーブ済みの分解では解放を行わない専用ポップ処理を使用し、スロットへのゼロ書き込みも省略する | 小 |
| FP-E11 | 末尾位置の他関数呼び出し直後に残るローカル変数の解放 | `call` → `tz.free` → `ret` の順に出力されるため、呼び出し先が解放対象を参照しない純粋関数であることを LLVM が証明できない限り末尾呼び出し最適化が阻害されフレームが残る【IR 確認】 | カスタム `Drop` を持たず、かつ末尾呼び出しの実引数から借用されていない所有ローカル変数は、末尾呼び出しの直前に解放する（自己末尾ジャンプ時と同様の順序） | 小 |
| FP-E12 | フロントエンドでループ化されない残りの自己末尾パターン | 明示的な `return f x`（PR69 D9）、`mut` 引数、`IO` アクションの再帰、借用を含む型を引数に取る関数値（`'s -> ref 'a -> 's`）を伴う自己末尾再帰は通常の関数呼び出しのまま出力される【公開値】 | 各パターンを `src/self_tail.rs` のループ変換計画に追加し、`return f x` も末尾位置として認識させる | 該当コードで中【推定】 |
| FP-E13 | 再帰引数における添字範囲情報の上限欠落と別名追跡 | 関数エントリ範囲情報は `p >= 0`（下限）のみを伝播するため、`go xs start 0` のような開始位置引数では上限側の境界検査が残る。またレコードフィールド・共用体ペイロード・タプル要素・相互再帰・標準ライブラリ関数には範囲情報が伝播しない（PR72 D4）。`@inline(never)` ヘルパ越しでは 11.96 命令（基準 1.00）となる【公開値】 | `i < xs.length` 等の配列長との相対上限関係もエントリ範囲解析で伝播させ、簡約パスが `let read = \arr j -> arr[j]` を展開した後に生じるローカル別名（`arr = xs`）も範囲解析で透過追跡する | 小〜中 |
| FP-E14 | `match` 分岐内でペイロードを 1 か所だけ所有使用する際のディープコピー | 分岐先頭でペイロード全体をディープコピーしている（PR56 Phase 2 の先送り事項）。読み取りビューは `own` 引数渡し・関数返却・クロージャキャプチャ・`ref mut` 借用があると無効化され、ビューを持つ分岐は FP-E03 のセル再利用も無効化される【公開値】 | 所有使用が対象変数の最後の使用である場合はディープコピーではなくムーブにする。また共用体ペイロードからの部分ムーブ（`Some (items, _)` 等での非コピー取り出し。PR95 の対象外）を許可する | 該当コードで中〜大【推定】 |
| FP-E15 | 所有リストの `h :: t` 分解で残り部分のコピーが発生するケース | `match` 後に対象変数を参照する、対象が借用中である、対象がフィールドや配列要素の内部にある、`(v :: rest) as all` と束縛する、のいずれかに該当すると残り要素全体の $O(N)$ コピーが発生する。また引き渡し分岐での先頭要素束縛も複製を伴う（PR68 D3）【公開値】 | 後続の参照がリスト長や先頭要素の読み取りのみであればコピーなし引き渡しを維持し、フィールド内部の所有リストもフィールドムーブと組み合わせて引き渡し可能にする | 該当コードで大（1 段あたり $O(N)$ の解消） |
| FP-E16 | セル再利用の関数サイズ上限（4,000 IR 行）と関数境界制約 | カスタム `Drop`、`try`、別関数で生成されたノード、および生成 IR が 4,000 行を超える関数（`MAX_REUSE_IR_LINES`、`src/llvm_recursive.rs:1949`）ではセル再利用が無効になる（`tree_transform` では 397,202 回の確保が残存）【公開値】（PM21） | 行数上限を関数全体ではなく対象の `match` 式単位のサイズで判定する。別関数をまたぐノード再構築は FP-E03 の再利用セル受け渡しで対応する | 中【推定】 |
| FP-E17 | 共用体値の構築時におけるスタック退避 | `insertvalue %T zeroinitializer, tag, 0` から開始して一度スタックへストアし、ペイロードを書き込んでから再ロードしている（`src/llvm_layout.rs:2032-2048`）【IR 確認】 | 未使用ペイロードの `undef` 化は複合型 `noundef`（FP-M03）と競合して未定義動作を招くため行わず、`zeroinitializer` を基点にスタック経由のストア・リロードを省いて SSA 値上で直接組み立てる部分のみを実施する | 微 |
| FP-E18 | 汎用レイアウト共用体のペイロード内に格納されるポインタの整数変換 | ポインタを `i64` ワードへ `ptrtoint` で変換して格納し、取り出し時に `inttoptr` で戻しているため、LLVM のポインタ由来（provenance）解析が途切れる【IR 確認】（速度への影響は【推定】） | ポインタを含む共用体スロットでは `i64` ではなく `ptr` 型フィールドを保持するレイアウトを使用する | 微 |
| FP-E19 | `Maybe<Vec<T>>` 等のニッチ最適化（タグ圧縮）の未適用 | `{ i8, %tz.vec }` として 4 ワード（32 バイト）を占めており、非 null ポインタや負数を取らない容量フィールドの未使用ビットパターンを `None` タグに利用していない【推定】 | 非 null 不変条件または負の容量ビットパターンをニッチ（niche）として利用し、`Maybe` ラップ時のサイズ増加をなくす | 微 |
| FP-E20 | 所有ヒープノードの引数および戻り値に対する LLVM 属性の欠落 | `ref Tree` には `align 4 dereferenceable(4)` が付く一方、所有ノード（`own Tree` や戻り値 `Tree`）のポインタには属性が付与されない。空バリアントを持たないヒープ共用体では `nonnull` も成立する（`src/llvm_facts.rs:604`）【IR 確認】 | ヒープ配置される所有共用体ポインタにターゲットのアラインメントに応じた `align`・`dereferenceable`（および空バリアントがない場合は `nonnull`）を付与する | 微 |
| FP-E21 | 配列長ロードごとの重複 `llvm.assume` と末尾呼び出しの `tail` 属性欠落 | `.length` を読むたびに `icmp sge i64 %len, 0` と `call void @llvm.assume` が出力され、また末尾位置の通常呼び出しに LLVM の `tail` マーカーが付与されていない【IR 確認】 | 同一 SSA 値に対する非負 `assume` を重複出力せず 1 回に集約し、スタックフレームを参照しない末尾位置の呼び出しに `tail` 属性を付与する | 微（コンパイル時間と `-O0`） |
| FP-E22 | リストの先頭要素（添字 `0`）参照時の汎用チャンク走査 | 定数添字 `0` の参照でも汎用ヘルパ `list_locate` のチャンク検索ループを経由している（`src/llvm_list.rs:511`）【IR 確認】 | 定数添字 `0`（非空検査後）は先頭チャンクの開始オフセットから直接ロードする | 微 |
| FP-E23 | 再帰で記述した二分探索の基本ブロック配置差 | 最適化後の LLVM IR 命令列自体は手続き型ループ版と同一であり、基本ブロックの配置順のみが異なる【IR 確認】が、実行時間比は 1.20〜1.21（命令数比 1.10、`-g` 付与時は命令数比 1.01）となる【実測】 | 分岐確率メタデータ（`!prof`）の有無および FP-B07 の CGU 分割によるコードレイアウト差を特定する（原因確定までは継続監視項目とする） | 1.20〜1.21 |

### 4.F 所有権と状態の受け渡し

関数型スタイルでは状態を値として受け取り、更新後の新しい値を返す。64 バイトを超える所有レコードを `own S -> S` の関数で更新するパターンは、`for` ループ内での変数再代入や自己末尾再帰ではインプレース（in-place）で更新され、構造体全体のコピーは発生しない（§2.7）。本分類では、インプレース更新規約が適用されず複合型のコピーが残るパターンへの改善案を扱う。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-F01 | 64 バイトを超える所有アキュムレータを持つ `Array.fold (\s v -> bump v s) s0 xs` | `Array.fold` は `let mut state = initial; for value in values do state = folder state value` として定義されている（`std/Array.tz:575-578`）。簡約パスでラムダ式が展開されると、ラムダ仮引数が `let s = state` という一時束縛になる。しかし `assign_back_slot`（`src/llvm_forward.rs:330-362`）は引数連鎖が直接代入先ローカル変数で終わる規約付き呼び出しのみをインプレース対象と判定するため、反復ごとに 104 バイトのロードとストアが残り、`-O3` 後も 13 回のロードと 26 回のストアが残存する【IR 確認】 | β 簡約時にラムダ仮引数を最終使用のローカル変数へ直接置換するか、`assign_back_slot` が単なる変数エイリアスの `let` 束縛を透過してインプレース更新対象と判定できるようにする | `state/fold` 1.88〜1.90（2.56〜2.57）。`for` 再代入は同等、自己末尾再帰は同等 |
| FP-F02 | `Result<S, E>`・`Maybe<S>` に格納して返す大型状態 `step :: own i64 -> own S -> Result<S, string>` | 引数と戻り値のスロットを共有（ペアリング）するインプレース更新規約は、戻り値型が引数型と同一であるかタプルである場合のみを対象としている（`src/llvm_inplace.rs:102-111`）。共用体戻り値は `sret` ポインタ経由で返却されるため、1 ステップごとに 104 バイトの構造体が 2 回コピーされ、`Error` や `None` の返却時にもペイロード領域の 11 ワード（88 バイト）にゼロ埋めが発生する【IR 確認】 | PR64 のインプレース規約を「成功側バリアントのペイロード型が所有引数型と一致する共用体戻り値」へ拡張し、正常系の状態は入力引数領域をそのまま更新してタグ（および失敗時のエラー値）のみをレジスタで返す | `state-result/result-rec` 3.03〜3.12、`result-fold` 2.93〜2.99、`maybe-rec` 2.24〜2.34 |
| FP-F03 | 条件分岐を伴うレコード更新 `if c then { s with f = v } else s` | `If` 式のコード生成が複合型全体の単一 `phi` 命令を出力する（EX:4567-4580）。LLVM はこれをレコード全体の `select` に変換したままフィールド単位へ分解（SROA／スカラー化）しないため、`smin`／`smax` 命令への変換や SIMD ベクトル化が不成立となる（全フィールドを明示したレコードリテラルやタプルではベクトル化される）【IR 確認】（PW07 D7 で原因未特定とされていた 2.5 倍差の原因） | レジスタ上の SSA 値として保持される複合型（32 バイト以下かつ 4 フィールド以下）については、`If` および `Match` の合流点で複合型 `phi` ではなくフィールドごとのスカラ `phi` に分解して出力する | `stats/record-with` 2.66〜2.95（2.50〜2.52）。レコードリテラルは同等 |
| FP-F04 | ヘルパ関数でフィールドを分解して再構築する受け渡し `let (fwd, ...) = take_fwd cache` → `Cache { fwd: Seeded fwd1, ... }` | 関数先頭で 176 バイトを `memcpy` し、終了時に逆方向へコピーする。所有フィールド移動後も残りの `Copy` フィールドの読み出しが合法であるため、一部フィールドのみをムーブした元スロットは「空き領域」と判定されない（`src/llvm_drop_plan.rs:329-342`、PR64 F2）【IR 確認】【コード確認】 | 小規模なフィールド分解ヘルパをスロット転送パスの手前でインライン展開し、「元のローカル変数が再構築以降のどの実行経路でも一切読み取られない（`Copy` フィールドの読み出しを含む）」ことが証明された場合に元スロットへのインプレース再構築書き込みを許可する | `benchmarks/handoff` で関数型 86.8 命令 vs 手続き型 37.8 命令/呼び出し（2.30 倍）【実測単発】（PW06 完了時は 93.0 vs 38.0【公開値】） |
| FP-F05 | インライン展開されない関数をまたぐ 32 バイト超の `Copy` レコード更新 `step :: own Wide -> own i64 -> Wide` | インプレース更新規約は解放処理を要する 64 バイト超の型のみを対象としている（`src/llvm_inplace.rs:68-70`）。解放不要な 56 バイトの `Copy` レコードでは 2 フィールドを更新するだけで呼び出しごとに 7 ワード（56 バイト）の全ロードと全ストアが発生する【IR 確認】 | 解放不要な 32 バイト超の `Copy` 複合型についても最終使用でのインプレース更新対象に含める。なお PR64 で全型のしきい値を 32 バイトへ下げた際は性能悪化（deflate +2.9%、dijkstra +2.5%）が生じたため、`Copy` 型限定で A/B 計測を行う | 中 |
| FP-F06 | x86-64 ABI における 3 ワード（24 バイト）超の複合型戻り値 | x86-64 System V / Win64 ABI では 32 バイトの複合型戻り値がメモリ（`sret`）経由となり、`movq %r8, 24(%rdi)` 等のストア・リロードが発生する（現行の 32 バイト／64 バイトしきい値は汎用レジスタ `x0`〜`x7` で返却可能な `arm64` を基準に設定されている）【IR 確認】（x86-64 アセンブリ出力で確認） | インプレース更新およびレジスタ返却のサイズしきい値をターゲット ABI ごとに設定する | x86-64 で小〜中【未計測】 |
| FP-F07 | インプレース更新規約の対象外となっている残りのケース | 64 バイト以下の非 `Copy` 複合型、再帰的共用体、借用を含む型、非 `own` 引数、ネストしたタプル、同型の `own` 引数が 2 個ある場合の右側引数、クロージャアダプタおよび `dyn` ディスパッチ（一時退避・再構築が入る）、`export`／`extern` 関数、`try` ブロック内、`-g` 付きビルドでは適用されない【公開値】（PR64） | 出現頻度の高いケースから段階的に対象を広げる。クロージャアダプタは FP-C01 の一括呼び出しエントリでインプレース規約を透過させ、`-g` は FP-B02 で対応する | ケースごとに小〜中【推定】 |
| FP-F08 | 大型所有値をそのまま別関数へ転送するラッパ関数 `forward_big s = same_big s` | 640 バイトの構造体であっても全フィールドを一度ロードして呼び出し先スロットへ再ストアする（PR64）【公開値】 | 所有引数を変更せずそのまま他関数のインプレース対象引数へ転送する呼び出しでは、受け取ったスロットポインタを直接引き渡す | 小 |
| FP-F09 | スロット転送（`llvm_forward`）の対象外ケース | 動的サイズのローカル領域、借用値、PR56 の読み取りビュー、条件分岐の合流スロット（PR63 D11）、共用体全体（PR63 D12）、およびレコードの分解・再構築ではスロット転送が行われない（関数型 regex ではスタックポインタ相対のロード・ストアが全命令の 33.8% を占め、手続き型の 13.4% を大きく上回る）【公開値】（PR63） | 共用体に対するタグとペイロード分離型のスロット転送（単純 `memcpy` 案は PR63 D12 で見送り済み）および条件分岐合流スロットへの転送を追加する | 中【推定】 |
| FP-F10 | `{ s with ... }` および `Array.update_at` のインプレース更新条件の制限 | 単一ローカル変数またはムーブ受け取り引数の最終使用時のみインプレースになる（PR57 D4）。`s.a = Array.update_at i 1 s.a` のようなレコードフィールド再代入や、左辺が先に借用されるパイプライン `xs \|> Array.update_at i (xs[i] + 1)`、および関数値引数を同時に受け取る呼び出し（PR77 の対象外）では配列全体のコピーが発生する【公開値】 | レコードフィールドからの一時ムーブと再格納パターンをインプレース対象として認識させる。またパイプライン形式でも、先行引数の評価完了後に左辺が最終使用となる場合は評価順序を変えずにインプレース更新を適用する | 該当コードで大（配列長に比例するコピーの解消） |
| FP-F11 | 実行時ドロップフラグ検査が残る条件付きムーブ経路 | ループ先頭で生存状態が一致する経路は静的解放計画で既に処理されている（`src/llvm_drop_plan.rs:1358-1388`、`Planner::repeat`）が、一部の分岐でのみムーブされる変数、反復間で生存状態が変化するループ（PR62 D3）、`try`、カスタム `Drop` の生存フラグ、共用体ペイロードやコレクション要素からのムーブ、一時値、早期 `return` 経路では実行時の解放判定が残る【コード確認】【公開値】（PR62） | 一時値および早期 `return` 経路の解放状態を静的解放計画に追加して実行時フラグ検査を削減する | 小（`--lto full` では 0.07% 以下） |
| FP-F12 | 所有配列に対する `Array.map` 等のバッファ再利用パス不在 | `Array.map` が常に `ref ['a]` を取って新規配列を確保するため、不要になった入力配列のバッファを再利用できない（`std/Array.tz:429`）【コード確認】 | FP-D17 で対応する | FP-D17 と同じ |
| FP-F13 | 関数型 regex `find_at` のスタックフレームサイズ超過 | フレームサイズが 1,264 バイトとなっており、PR64 の受け入れ目安（1,024 バイト未満）を超過している【公開値】 | FP-F04 および FP-F09 適用後のフレーム削減量を計測し、残存する一時スロットを統合する | 小 |

### 4.G `Seq` と `Iter`

`Iter` の各アダプタは型ごとに単相化され、コールバックを受け取るコンシューマ（`fold`・`each`・`any`・`all`・`find`）または `for` ループで消費される連鎖は、`-O3` で手書きの手続き型ループと同一の機械語になる（§2.7）。一方、`Seq` は内部状態の型を型消去（type erasure）した遅延シーケンスであり、パイプラインの段ごとに間接呼び出しとヒープ確保を伴う。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-G01 | `Seq` の遅延パイプライン `Array.to_seq xs \|> Seq.filter p \|> Seq.map f` | パイプライン 1 段ごとに 56〜64 バイトの状態ボックスをヒープに確保する。さらに 1 要素・1 段ごとに `Seq.next` → 型消去ブリッジ `tz.seq.apply` の間接呼び出し → ステップ関数の間接呼び出し → ユーザーコールバックの間接呼び出しが実行され、5〜6 ワードの複合型がメモリ経由で受け渡される（3 段パイプラインでは 1 要素あたり約 9 回の間接呼び出しが発生。`std/Seq.tz:35-82`）【IR 確認】（PR71 D13 では実装方式決定前のバリアント比較が未実施） | 関数外へエスケープしない既知の `Seq.__state` に対する `Seq.next` 呼び出しを、スタック上の状態に対するステップ関数の直接呼び出しへ簡約パスで脱仮想化（devirtualize）し、`Iter` と同様に LLVM でインライン展開させる。または分岐を含まない直線の `Seq` パイプラインを `Iter` アダプタ連鎖へ変換する | `seq/seq-map-filter` 9.89〜10.24（22.14）、`range/seq-unfold` 10.65〜10.70（20.39〜20.44）。`-O0` は 61.24〜61.59 |
| FP-G02 | エスケープするため脱仮想化できない `Seq`（戻り値返却やデータ構造格納） | `Seq.next` の呼び出しごとに内部状態が `Maybe<(状態 * 値)>` の値としてムーブ返却される。また `Seq.defer` は要素ごとにクロージャ環境を保持する【公開値】（PR71） | 状態を `Seq` ボックス内でインプレース更新する呼び出し規約に変更して出力要素のみを呼び出し元スロットへ書き込み、`tz.seq.apply` ブリッジとステップ関数の二重間接呼び出しを 1 段に統合する | 中（約 2 倍）【推定】 |
| FP-G03 | `Seq.unfold` における要素ごとのタプル順序入れ替え | `Maybe.Some (value, remaining) -> Maybe.Some (remaining, value)` と、1 要素ごとにタプルの要素順を組み直している（`std/Seq.tz:35`）【コード確認】 | `Seq` 内部のステップ結果タプルの順序を `unfold` のコールバック戻り値 `(要素値, 次状態)` に統一し、再構築をなくす | 微〜小 |
| FP-G04 | `Seq.to_array` の初期容量未指定 | 容量 0 の空 `Vec` から段階的に再確保して配列化し、末尾に未使用容量を残す（`std/Seq.tz:103-106`）【コード確認】 | 要素数が静的に確定するソース（`Array.to_seq` に `Seq.map` のみを重ねた形など）では事前確保サイズを引き継ぐ | 小 |
| FP-G05 | `Seq` モジュールの終端・変換 API の不足 | 現在の公開関数は `empty`・`once`・`defer`・`unfold`・`map`・`filter`・`of_iter`・`to_array` のみであり、終端集計や部分取得（`fold`・`each`・`take`・`any`・`find`）が存在しないため、一度 `to_array` で全要素を実体化させる必要がある（`List.of_seq` や `Vec.add_range_seq` も手書きループで実装されている）【コード確認】 | 引数順序規約（D-59）と簡潔命名規約（D-70、他コレクションの `Iter` 変換 `iter` と衝突させず `Seq.each` とする）に従い、`Seq` に終端集計関数および `take` を追加する | 該当コードで中〜大（中間配列実体化の回避） |
| FP-G06 | `List.to_seq`・`List.to_seqr`・`Array.to_seq`・`Array.to_seqr` の初期構築コスト | `List.to_seq` 系は最初の要素を取り出す前に全 $N$ 要素分の参照を格納した `Vec` を一括構築するため（`std/List.tz:1442`、1459）、先頭 $k$ 個だけ読む場合でも $O(N)$ の時間とメモリを要する。`Array.to_seq` 系はステップごとに `(items, index)` タプル全体をムーブする（`std/Array.tz:1726`、1744）【コード確認】 | `List.to_seq` は現在のチャンクとオフセットのみを状態として保持し遅延走査する。`Array.to_seq` は配列参照を環境に固定し、添字のみを更新する | 先頭の一部のみを消費する場合に大（$O(N) \to O(k)$） |
| FP-G07 | コールバック引数を持たない `Iter` 終端関数（`Iter.count`・`Iter.to_array`・`Iter.to_vec`・`last`・`nth`） | 既定の `-O3` ビルドでは、`Iter.map` や `Iter.filter` 内のコールバックが間接呼び出しのまま残り、ベクトル化もされない【IR 確認】。一方、簡約パスが標準ライブラリ関数を展開しない `--trap-info` や `-g` では基準と同等の速度になる（`fuse-len/iter-count` の命令数比は既定 12.54〜12.56 に対し、`--trap-info` で同等、`-g` で同等）【実測】。簡約パスがアダプタ構築側のみを展開してコールバックなし終端関数を展開しない中間形が LLVM の最適化を阻害しているとみられる【推定】 | コールバック引数を持たない `Iter` 終端関数も簡約パスでインライン展開し、全フィールド初期化済み複合型引数への `noundef` 付与（FP-M03）およびイテレータ構造体のスカラ引数分解を組み合わせる | `fuse-len/iter-count` 13.87〜14.11、`upper/iter-chars` 2.57〜2.59（4.36〜4.39、`-g` は同等） |
| FP-G08 | `Iter.to_array`・`Iter.to_vec` の容量未指定による再確保 | 常に空の `Vec` から追記を開始するため（`std/Iter.tz:896-912`）、要素数が確定しているイテレータ（スライス・範囲・`repeat_n`、およびそれらに `map`・`enumerate`・`take`・`zip` を重ねた連鎖）でも再確保が繰り返される（PR71 D11 では公開 `Iterator` プロトコル変更を避けるため `size_hint` 追加を Phase 4 の承認事項として保留） | 公開トレイトを変更せず、要素数が確定する標準アダプタに対して内部用の要素数取得パスを追加し、初期容量を一括予約する | `fuse-build/iter-to-array` 2.46〜2.64（解放 4 回/反復） |
| FP-G09 | `Iter.zip`・`Iter.chain` のループ構造 | `Iter.zip` は左右それぞれの終了判定を毎反復で行うため SIMD ベクトル化されない（`Array.zip \|> Array.fold` はベクトル化される）。`Iter.chain` も単一ループ内の状態分岐として実行される【IR 確認】 | アダプタごとに特殊化できる内部折りたたみ（`__fold`）を導入し、`chain` を前後 2 つの連続ループへ分解するとともに、要素数が確定する `zip` を `min(len_a, len_b)` 回の単一カウントループにする | `take/iter-zip` 1.10〜1.12（1.54）、`take/iter-enum-take` 1.10〜1.12（1.54） |
| FP-G10 | `Iter.skip`・`step_by`・`nth`・`count`・`last` の 1 要素ずつの空送り | スライスや数値範囲のようなランダムアクセス可能なソース上でも、`next` を 1 要素ずつ呼び出して進めている（`std/Iter.tz:409`、424、740、840、865）【コード確認】 | 内部用のランダムアクセス進行メソッド（`advance_by` 相当）と残り要素数取得を追加し、スライスや範囲での `skip`・`nth`・`count`・`last` を $O(1)$ にする | `range/iter-step` 1.24〜1.26。`skip`・`nth`・`count`・`last` は $O(k) \to O(1)$ |
| FP-G11 | `SliceIter.next` の冗長な境界検査 | `if i >= 0 && i < self.items.length then ... ref self.items[i]` と記述されており、単調増加する非負添字に対する `i >= 0` 検査と配列添字参照時の境界再検査が重複している（`std/Iter.tz:180`）【コード確認】 | 符号なし比較 1 回と内部用の境界検査省略参照に簡略化する | 微 |
| FP-G12 | `for x in <Iter 連鎖>` における `next` 展開 | `for` ループが `__step` ではなく `next` 呼び出しへ脱糖されるため、`Iter.filter` の内側検索ループが二重ループのまま残る。また利用者定義イテレータは `__step` を実装できず（`E1022`）、`Zip` の第 2 入力も `next` 経由となる【公開値】（PR71） | `for` ループの `Iter` 脱糖でも `__step` ベースの単一ループ展開を使用する（`__step` の一般公開自体は PR71 D2 の承認事項とする） | 小〜中【推定】 |
| FP-G13 | `-O0` ビルドにおける `Iter` アダプタの多重呼び出し | `-O0` では各アダプタの `next` とクロージャが一切インライン展開されず、要素ごとに段数分の関数呼び出しが発生する【実測】 | FP-B03（`-O0` での軽量簡約パスによる `Iter` アダプタとラムダ適用のインライン展開）で対応する | `-O0` 時間比: `reduce/iter-chain` 47.00〜49.79、`take/iter-enum-take` 60.90〜61.53、`range/iter-range` 36.84〜38.01 |
| FP-G14 | 中間コレクション生成を回避するための遅延・集計 API の不足 | `Iter` に `take_while`・`skip_while`・`flat_map`・`scan`・`sum`・`min`・`max`・`reduce` がなく、`List.count` や `Map`・`Set` の `map`・`filter`・`exists` 等も未提供であるため、一度配列へ変換する記述になりやすい【コード確認】 | D-59（引数順）・D-70（既存命名との統一。`Vec` には既存の `convert_all`／`find_all` があるため重複追加せず、双方向走査トレイトを要する汎用 `Iter.rev` も対象外とする）に従って不足関数を追加し、数値向け `Iter.sum`・`min`・`max` は SIMD ベクトル化可能なループで実装する | 小（中間配列変換を置き換えた利用者コードで中〜大） |

### 4.H `List`（`[|T|]`）

Tsuzuri の `[|T|]` は連続メモリチャンクを連結したリスト構造である。`for`・`List.fold`・`List.sum`・`List.exists` はチャンク内の連続領域を走査する内側ループへ展開されるため配列と同等の速度で動作し、`List.init`・`List.filter`・`List.scan` と集計関数の組み合わせも単一ループへ融合される（§2.7）。本分類では、融合対象外の組み込み関数、配列への往復変換を経由している標準ライブラリ関数、およびパターンマッチ分解に関する改善案を扱う（行番号は特記がない限り `std/List.tz`）。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-H01 | コンパイラ組み込みの `List.map`・`mapr`・`rev`・`foldr` | ループ融合パスから認識されない。2027 エディションでは利用者コードの `List.map`・`List.fold` がこれらの組み込みへリダイレクトされる（`src/check.rs:6149-6167`、`src/llvm_bulk.rs:2448-2550`）ため、`List.map f \|> List.fold` は中間チャンクを確保して 2 回走査し、`map \|> filter \|> sum` も `map` の結果リストを生成する【IR 確認】（PR71 手順 13 では標準ライブラリ置換を試作したが、非 `Copy` 出力型で `List.of_vec` 経路が 26.68 命令/要素と組み込みの 7.29 命令/要素より遅かったため組み込み維持と判定された【公開値】） | 組み込み関数自体は維持したまま（A31 の所有権検査規則および PR71 D9 の非融合時速度を維持）、先に FP-H02（非 `Copy` 対応の単一チャンク一括移動組み込み）を実装した上で、これらの組み込みを融合パスのプロデューサ・コンシューマとして登録し、融合成立時のみ単一ループへ変換する | `list-reduce/pipeline` 3.07〜3.27、`list-map/map-fold` 3.08〜3.52、`lists/map-filter-sum` 4.12〜4.31、`lists/rev-fold` 3.15〜3.25 |
| FP-H02 | `List.of_vec` で結果を構築する関数群（`mapi`・`mapir`・`map2`・`mapi2`・`map3`・`map_fold`・`choose`・`partition_with`・`unfold`・`of_seq`） | `of_vec` が `Vec.pop` と `List.cons` を 1 要素ずつ繰り返してリストを構築するため（:42-53）、100 万要素で約 260 個のチャンク（上限 32 KiB）に分割されるうえ、ループ融合パスが認識するビルダ終端形式にも一致しない（`Array.to_list` は `Copy<'a>` 制約を要求するため非 `Copy` 出力型に使えない）【IR 確認】【コード確認】 | `Copy` 制約なしで `Vec` のバッファから単一チャンクリストへ 1 回でブロック移動する内部組み込みを導入して `List.of_vec` を置き換え、ループ融合パスのビルダ終端形式にも登録する | `list-map/mapi-fold` 8.78〜9.00（解放 262 回/反復）、`lists/choose-sum` 10.89〜11.26（解放 265 回/反復） |
| FP-H03 | 所有リストを `x :: rest` で分解する再帰および `List.tail` 走査 | ループには変換されるものの、1 要素ごとにチャンクヘッダのロード 3 回・算術演算約 6 回・条件分岐 3 回・チャンク解放判定が実行され、SIMD ベクトル化も適用されない【IR 確認】（PX08 でも担当チケット未割当） | 所有リストを先頭から分解する自己末尾再帰を、`for` と同様の「外側チャンク走査ループ＋内側連続要素ループ」の 2 段構造へ変換し、チャンク末尾到達時にのみチャンク解放を実行する | 100 万要素 `list-scaling/tail` の命令数比 14.81〜14.99（16.95〜17.02 命令/要素、基準 1.13〜1.15）。`lists-owned/sum-rec` 1.37〜1.38 |
| FP-H04 | `List.cons` で逆順に先頭追加してから `List.rev` で反転するパターン | `List.cons` は先頭空き領域への下向き書き込みと 1.5 倍拡張を実装済み（`src/llvm_list.rs:597-644`）だがチャンク上限（32 KiB）により 100 万要素で約 260 チャンクに分かれ、続く `List.rev` がさらに新規チャンクを確保して全要素を逆順コピーする（複数チャンクの単純ポインタ反転は「2 番目以降の全チャンクがスロット 0 から満杯」という不変条件 I4 に反する）【実測】【コード確認】 | FP-A01 のループアキュムレータ昇格パスで「`List.cons` 累積＋出口の `List.rev`」を `Vec.push` と FP-H02 の単一チャンク化へ変換し、単独の `List.rev \|> List.fold` 等はチャンク配列の逆順走査へ融合する | `lists-owned/map-acc-rev` 3.23〜3.32（解放 263 回/反復）、`push/cons-rev` 1.67〜1.72（解放 141 回/反復） |
| FP-H05 | 配列へ往復変換して処理する約 45 個の標準ライブラリ関数（`zip`・`zip3`・`unzip`・`unzip3`・`all_pairs`・`indexed`・`pairwise`・`permute`・`insert_at`・`insert_many_at`・`remove_at`・`remove_many_at`・`update_at`・`distinct`・`distinct_by`・`except`・`count_by`・`sort` 系・`random_*`） | `リスト → 配列 → 配列操作 → 配列 → リスト` の変換を経由するため、ヒープ確保 2 回と全要素走査 2 回が余分に発生する（:1211-1719）。`update_at` では 1 要素の更新のためにリスト全体が 3 回コピーされる【コード確認】 | 線形時間の順次変換・更新関数については入力チャンクを直接走査し、1 回の確保で出力チャンクへ直接書き込む（$O(N \log N)$ のソート系は比較コストが支配的なため配列経由を維持してよい） | `lists/zip` 13.13〜15.65、`lists/indexed` 13.03〜13.30 |
| FP-H06 | 逆順走査関数群（`fold_back`・`foldr_back`・`reduce_back`・`scan_back`・`map_fold_back`・`try_find_index_back`・`find_index_back`・`try_find_back`・`find_back`） | 末尾から走査するためだけに全要素の配列コピーまたは容量未指定 `Vec` への全要素参照収集（`references`）を行っている（:602-883）【コード確認】 | チャンクポインタ配列（チャンク数分のみ）を取得し、末尾チャンクから先頭チャンクへ向かって各チャンク内を逆順走査する実装へ置き換える | `lists/fold-back` 19.99〜20.34（14.29〜14.54） |
| FP-H07 | `List.item i xs` および添字アクセスによる反復参照 | 呼び出しごとに先頭チャンクから対象オフセットまでチャンク連結をたどり、境界検査を行う【実測】 | 単一チャンクリストに対する添字参照を高速パスで直接ロードするほか、連続添字アクセスのループではチャンクカーソル（または `List.fold`／`for` への書き換え警告）を活用する | `lists/item` 2.20〜2.27（3.75〜3.81） |
| FP-H08 | `List.to_array` と内部ヘルパ `array_of` | `array_of` は要素ごとに境界・容量検査付きの `Vec.push_mut` を呼び出している（:63）。組み込みの `List.to_array` も常に新規配列へコピーする【コード確認】 | `array_of` をチャンク単位のブロックコピーを行う組み込み `List.to_array` へ統一する | `lists/to-array` 2.88〜2.91 |
| FP-H09 | 先頭切り出し `prefix`（`take`・`truncate`・`take_while`） | 要素ごとに `Vec.push_mut` を呼び出した後、`Array.to_list (Vec.to_array taken)` で再コピーしており、確保 2 回と走査 2 回が発生する（:200-268）【コード確認】 | 先頭 `count` 個を単一の新規リストチャンクへチャンク単位でブロックコピーする | 中 |
| FP-H10 | 先頭読み飛ばし `skip`・`skip_while` | `Array.to_list (Array.skip count (List.to_array values))` と記述されており、ヒープ確保 3 回とコピー 3 回が発生する（:227、:277。なお `[\|T\|]` は参照カウントを持たない単一所有構造のため借用入力と後続チャンクを共有することはできない）【コード確認】 | 借用入力では後半部分のみを単一チャンクへブロックコピーする（確保 3 → 1 回、コピー 3 → 1 回）。最終使用となる所有リストに対しては、先頭側の不要チャンクを解放して残りのチャンクをそのまま引き継ぐ所有版パス（コピー 0 回、`Copy` 制約不要）を追加する | 大 |
| FP-H11 | `split_at`、および `take_while`／`skip_while` の事前カウント走査 | `split_at` が `(prefix index values, skip index values)` を個別に呼ぶため 2 回走査・5 回確保になっている（:248）。`take_while`・`skip_while` も事前に `leading` で走査してから再走査している【コード確認】 | 1 パスのチャンク走査と後半各 1 回（計 2 回）の確保に統合する | 中〜大 |
| FP-H12 | `where`・`filter`・`partition`・`collect`・`map_fold` の出力構築 | 容量未指定の `Vec` を段階的に拡張した後、最後にリストチャンクへ全要素を再コピーしている（:286、:299、:502、:539、:950）【コード確認】 | 上限長が分かる箇所では `Vec.with_cap` と `Vec.__push_within` を使用し、FP-D18 のチャンクヘッダ予約バッファを用いて最終コピーを省略する | 中 |
| FP-H13 | 2 リストを同時に走査する関数群（`iter2`・`iteri2`・`map2`・`mapi2`・`map3`・`fold2`・`exists2`・`forall2`・`compare_with`） | ループ開始前に左右両方のリストを `List.to_array` で全要素コピーしている（:372-1151）。`exists2`・`forall2`・`compare_with` は先頭要素で不一致が確定する場合でも $O(N)$ の配列変換コストがかかる【コード確認】 | 2 つのリストのチャンクカーソルを並行して進める内部走査ヘルパを実装し、配列変換を廃止する | 中（早期終了するケースでは $O(N) \to O(1)$ で大） |
| FP-H14 | `List.append`・`List.concat` | `append` が `Array.to_list (Array.append (List.to_array left) (List.to_array right))` で実装されており、確保 4 回・走査 4 回を要する（:1190）。`concat` も各要素を 3 回コピーする（:1199）【コード確認】 | 合計要素数から出力チャンクを 1 回だけ確保し、入力リストの各チャンクから直接ブロックコピーする | 大 |
| FP-H15 | `reduce`・`min_by`・`max_by`・`min`・`max`・`minr`・`maxr` の初回要素分岐 | `reduce`・`min_by`・`max_by` が毎要素で `first` フラグを検査し、`min`・`max` は先頭要素を自身と比較し、`minr`・`maxr` は `Maybe<ref>` を毎要素アンラップしている（:641-1129）【コード確認】 | 非空検査後に先頭要素でアキュムレータを初期化し、2 要素目からループを実行する | 微〜小 |
| FP-H16 | `List.scan` の終端リスト変換 | `Array.to_list (Vec.__into_array states)` によって全要素の追加コピーが 1 回発生する（:667）【コード確認】 | FP-D18 のチャンクヘッダ付きバッファへ直接出力する | 小〜中 |
| FP-H17 | `try_find`・`find`・`try_findr`・`findr`・`pick` の二重走査 | `position` で一致添字を検索した後に `values[found]` で再度先頭からチャンクをたどっている（:850-910）。`pick` も事前検査と `Maybe.get` で二重検査している（:938）【コード確認】 | 1 回のチャンク走査ループ内で一致要素を直接返却する | 微〜小 |
| FP-H18 | `List.transpose` | 出力サイズが既知であるにもかかわらず容量未指定の `Vec` を使用し、行ごとの `List.to_array` と `lists_of` の多重変換を行っている（:309）【コード確認】 | 各行のチャンクビューを保持し、転置先の単一チャンクへ直接書き込む | 小〜中 |
| FP-H19 | `slice_list`（`windowed`・`chunk_by_size`・`split_into` の内部ヘルパ） | `new [\|'a\|](length, \offset -> source[start + offset])` で 1 要素ずつコールバック初期化している（:1273）【コード確認】 | 連続スライスから新規リストチャンクへの一括ブロックコピーへ置き換える | 小〜中 |
| FP-H20 | `List.group_by`・`List.unfold` | `group_by` は `Array.group_by` の結果配列群をすべてリストへ再コピーしている（:1513）。`unfold` は `Maybe.is_some` と `match` で二重判定しタプルを再構築している（:1334）【コード確認】 | `group_by` はグループバッファを直接リストチャンクとして構築し、`unfold` は `match` 1 回とチャンク直接追記に簡略化する | 小〜中 |
| FP-H21 | `List.take \|> List.sum` の非融合 | `List.take` がコンシューマ・プロデューサいずれとしても融合されない【IR 確認】 | FP-D09 と同様に `List.take` を上限付き走査として融合対象に追加する | 中 |

### 4.I `Array` と `Vec`

本分類では `std/Array.tz` および `std/Vec.tz` の関数実装そのものに関する改善案を扱う（パイプライン融合則側の改善案は 4.D を参照。行番号は特記がない限り `std/Array.tz`）。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-I01 | `partition`・`partition_with`・`keep_new`、および非融合時の `where`・`filter`・`choose` | 容量未指定の `Vec` を段階的に再確保して構築し（約 $\log_2 N$ 回の再確保）、`Vec.to_array` で未使用の余剰容量を残す（:293、:306、:557、:1045、:1063、:1769）。`partition` は `values[index]` を 2 回参照している【コード確認】 | `scan`（:712）と同様に `Vec.with_cap`・`Vec.__push_within`・`Vec.__into_array`（または FP-D15 の事前カウント戦略）を活用し、要素読み取りも 1 回にする | 小〜中 |
| FP-I02 | 出力長または妥当な初期容量が既知であるにもかかわらず空 `Vec` から拡張している関数（`map_fold`・`map_fold_back`・`collect`・`random_choices_with`） | 初期容量未予約のため再確保が発生する（:502、:521、:542、:2346）。さらに `map_fold_back` と `scan_back`（:728）は先頭から詰めた後に `reverse_in_place` で全要素を再走査して反転している【コード確認】 | 出力長が確定している関数は事前確保し（ユニーク数に依存する `key_groups` は過大確保を避けて小容量から開始）、逆順走査関数は出力バッファの末尾から逆向きに直接書き込む | 小〜中 |
| FP-I03 | `Array.sub` およびそれを呼ぶ `tail`・`take`・`skip`・`truncate`・`split_at` の三重境界検査 | 呼び出し元関数の `assert`、`sub` 本体の `assert`、スライス式の境界検査の計 3 回同じ範囲条件を検査している（:202-258）【コード確認】 | 呼び出し元で検証済みの場合は内部スライス切り出しでの重複検査を 1 回に統合する | 微 |
| FP-I04 | `while index < values.length` で記述された順次走査関数（`iterr`・`iteri`・`iterir`・`fold2`・`fold_back`・`foldr_back`・`fold_back2`・`reduce`・`reduce_back`・`try_pick`） | `iter`（:343）が `for` で記述されているのに対し、これらは `while` ループで記述されているため（:355-696）、ループ融合則のコンシューマ形式に一致せず、境界検査除去も区間解析任せになっている。`try_pick`（:1018）も毎要素で `Maybe` を二重検査している【コード確認】 | 前方順次走査の関数を `for` ループ形式へ書き換えて既存のループ融合則に適合させ、`try_pick` の重複検査をなくす | FP-A06・FP-D09 の一部。各関数で小〜中 |
| FP-I05 | `Vec.exists`・`Vec.all`・`Vec.find` 内の早期 `return` | `for` ループ内で `return` を使用している（`std/Vec.tz:967-1041`）。現行の融合パスは `return` を含む関数を展開しない（FL:5199-5209）ため、`Vec.convert_all f v \|> Vec.exists p` で中間 `Vec` が生成される【IR 確認】 | `Array.exists` と同様に `break` と結果変数を用いた構造へ書き換え、ループ融合を有効化する | 小 |
| FP-I06 | `min_index`・`max_index`・`min`・`max` のループ内メモリアクセスと `Maybe` 分岐 | `min_index`・`max_index` は比較のたびに `values[best]` を配列から再ロードしている（:1145、:1154）。`min`・`max` は `let mut best: Maybe<'a> = Maybe.None` を毎要素で `match` している（:1170、:1191）【コード確認】 | 現在の最小値・最大値をローカル変数（レジスタ）に保持し、`values[0]` で初期化して添字 `1` から走査する（FP-D19 と共通） | 小〜中 |
| FP-I07 | `containsr`・`index_of`・`bsearch` | `containsr`・`index_of` は 1 要素ずつのスカラ検索ループであり（:1301、:1325）、`bsearch`（:1349）は分岐命令による実装となっている【コード確認】 | プリミティブ整数要素の線形検索には SIMD ブロック検索（`memchr` 相当）を用い、`bsearch` は条件選択（`cmov`／`csel`）になりやすい分岐レス更新形にする | 小〜中 |
| FP-I08 | `Array.rev` | `new ['a](values.length, \index -> values[values.length - 1 - index])` による 1 要素ずつのコールバック初期化となっている（:1376）【コード確認】 | プリミティブ要素に対する SIMD シャッフル反転または専用ブロック反転ループを用いる | 小 |
| FP-I09 | `Array.unzip`・`Array.unzip3` | 入力タプル配列を出力配列ごとに 2 回（`unzip3` は 3 回）別々に走査している（:1418、:1430）【コード確認】 | 出力配列を先に確保し、1 回の入力走査で全出力配列へ同時に書き込む | 小〜中 |
| FP-I10 | `Array.all_pairs` | `new [('a * 'b)](total, \index -> (left[index / right.length], right[index % right.length]))` となっており、出力 1 要素ごとに整数除算と剰余演算を実行している（:1443）【コード確認】 | 二重ループによる直接書き込みへ変更し、整数除算・剰余を除去する | 大 |
| FP-I11 | `insert_at`・`insert_many_at`・`remove_at`・`remove_many_at`・`permute` | `new` の初期化ラムダ内で全要素に対して `if position < index then ... elif position == index then ...` を分岐評価している（:1560-1600）。`permute`（:1540）も補助配列を確保して要素ごとに 2 回 `assert` している【コード確認】 | 前半・挿入部・後半の 2〜3 回の `Array.blit`（一括メモリコピー）へ置き換える | 中〜大 |
| FP-I12 | `keep_new`（`distinct`・`distinct_by`・`except` の共通ヘルパ） | `HashSet.contains_ref` で存在確認した直後に `HashSet.insert` を呼ぶため、新規要素ごとにハッシュ計算とテーブル探索が 2 回実行される（:1769）。`except`（:1811）でも不要な再挿入が混在している【コード確認】 | 既に新規追加の真偽値を返している `HashSet.insert_mut`（`std/HashSet.tz:100`）を直接使用して 1 回のテーブル探索に統合する（FP-J05 と組み合わせる） | `distinct/distinct` の時間比 1.60〜1.66（命令数比 0.89〜0.90） |
| FP-I13 | `key_groups`・`count_by`・`group_by` | `key_groups` が `HashMap.get_ref` 後に `HashMap.insert` を呼んで二重探索している（:1820。既存の `try_insert` が利用可能）。`count_by` は `owners` 配列を別途再走査して集計し（:1855）、`group_by` は 4 パスの走査と 6 個以上の一時配列を使用している（:1871）【コード確認】 | 1 回のテーブル探索でグループ番号とカウントを更新し、`group_by` を「要素数集計＋オフセット算出 → 出力配列への振り分け」の 2 パスに削減する | 小〜中（`count/count-by` の時間比は現状同等） |
| FP-I14 | `key_order_nan`・`key_order`（`sort_by`・`rsort_by`・`sort_by_mut`） | インデックス配列のみをソートし、比較のたびに `keys[deref left]` を境界検査付きで間接参照する（:1933、:1951）。さらに `sort_by_mut`（:2020）はソート後のインデックス配列でインプレース巡回置換を行うためランダムメモリアクセスが多発し、新規配列へ連続収集する `Array.sort_by` のほうが基準の `sort_by_mut` より高速（時間比 0.74〜0.78）という逆転が生じている【実測】【コード確認】 | 小型キーでは `(キー, インデックス)` ペア配列をソートして比較時のキャッシュ局所性を高め、`sort_by_mut` でも一時バッファへの連続収集＋書き戻しを選択可能にする | 要素数が多い場合に中 |
| FP-I15 | `Array.sort_mut`（およびそれを呼ぶ `Vec.sort`） | 公開コントラクトとして「ヒープ確保を行わない安定ソート」を保証するため挿入ソート＋`Array.swap_in` 回転マージ（SymMerge）で実装されており、要素移動回数が $O(N \log^2 N)$ となっている（:2038-2050）【コード確認】 | 「ヒープ確保を行わない安定ソート」のコントラクトを維持したまま、同値要素のビット表現が常に一致するため安定性が自動的に満たされるプリミティブ整数型（および `bool`・`char`。`-0.0` と `+0.0` を持つ浮動小数点型は除く）に対して、確保なしの $O(N \log N)$ インプレース・イントロソートへ切り替える | 整数配列の `sort_mut`・`Vec.sort` で中〜大【未計測】 |
| FP-I16 | 整数配列の `Array.sort`（ソート＋ランレングスによる `distinct` 等） | プリミティブ整数に対しても比較ソート（$O(N \log N)$）を実行するため、`HashSet` 基準に対して時間比 1.51〜1.56 となる【実測】 | 要素数がしきい値以上のプリミティブ整数配列に対する `Array.sort` に基数ソート（Radix Sort）パスを導入する | 1.51〜1.56 |
| FP-I17 | `Array.sum_pairwise` | `let mut buffer = deref values` で入力配列全体をヒープへコピーし、`Array.__set` で上書きしながらペアワイズ加算を行っている（:2130）【コード確認】 | 現行の加算木と浮動小数点丸め結果が全要素数で厳密に一致する「$n$ 未満で最大の 2 のべき乗位置での再帰分割」または「スタック上の固定長部分和配列（2 進カウンタ方式）」に変更し、入力長全体のヒープコピーを廃止する（単純な `len / 2` 分割は $n = 3$ から加算木が変わるため採用しない） | 中 |
| FP-I18 | `random_sample_by`・`random_sample_with` | 抽出数 $k$ が入力要素数 $N$ よりはるかに小さい場合でも、入力配列全体のコピーを作成して先頭 $k$ 要素をフィッシャー・イェーツ法でシャッフルしている（:2270、:2367）【コード確認】 | $k \ll N$ の場合は選択済みインデックスの小規模ハッシュ集合（または Floyd のサンプリング法）を用いて $O(k)$ 時間・$O(k)$ メモリにする | $k \ll N$ の場合に大（$O(N) \to O(k)$） |
| FP-I19 | `create`・`replicate`・`zero_create` | `new ['a](count, \_index -> ...)` の汎用要素初期化ループで生成している（:56、:65、:75）【コード確認】 | `zero_create`（全ビット 0 表現の型）では OS のゼロ初期化ページ（`calloc` 相当）または `memset` を利用する | 微〜小 |
| FP-I20 | `chunk_by_size`・`split_into`・`transpose` | チャンク分割が部分配列ごとにヒープ確保を行い（:1488、:1505）、`transpose`（:315）はキャッシュ効率の悪い列方向ストライドで読み取りながら毎要素 2 回境界検査を行う【コード確認】 | `transpose` をタイル（ブロック）単位のキャッシュ局所的な走査に変更し、読み取り専用のチャンク走査にはスライスビューを返す `Iter` アダプタを提供する | 小〜中 |
| FP-I21 | `Vec.resize`・`Vec.push_n` | 容量予約後に 1 要素ずつ容量検査付きの `Vec.push_mut` をループ呼び出ししている（`std/Vec.tz:206`、:328）【コード確認】 | 容量予約済みの連続領域に対する一括書き込み（`Copy` 型は `Array.fill` 相当）へ置き換える | 小〜中 |
| FP-I22 | `Vec.compact_values`（`remove_all`）等の `Copy` 要素詰め処理 | 保持要素を詰める際に `if kept != index then Array.swap_in kept index view` で要素交換している（`std/Vec.tz:450-498`）。`Copy` 制約を持つ関数では片方向の書き込み 1 回で足りる【コード確認】 | `Copy` 制約のある関数（`compact_values` 等）に限りスワップではなく片方向の単純書き込みにする（非 `Copy` 対応の `compact` は所有権維持のためスワップを残す） | 小 |
| FP-I23 | `Vec.get_range`（`slice`）・`copy_to_range` | `get_range` が 1 要素ずつ `Vec` の境界検査付き添字アクセスを実行し（`std/Vec.tz:1302`）、`copy_to_range`（:1324）も `Array.write` の要素ループになっている【コード確認】 | `Vec.as_slice` で範囲を 1 回検証した上でスライスコピーおよび `Array.blit` を呼び出す | 中〜大 |
| FP-I24 | `Vec.search`・`bsearch_withr`・`bsearch_range`・`first_index`・`last_index`・`find_index_range`・`find_all` | `search` が継続フラグ変数とクロージャ比較で回り、`bsearch_withr`・`bsearch_range` がさらにクロージャでラップしている（`std/Vec.tz:1084-1183`）。また添字検索群は毎回 `Vec` 添字検査を通し、`find_all`（:1076）は初期容量を指定しない【コード確認】 | 先に `Vec.as_slice` でスライスを取得して `Array` 側の高速探索を共有し、不要なクロージャラップ段数を削減する | 微〜小 |
| FP-I25 | 所有 `Vec` を先頭からムーブ消費するイテレータおよび `Vec.fold` の不足 | 所有 `Vec` を先頭からムーブ走査する手段や `Vec.fold` がないため、`PriorityQueue.of_array` 等が末尾からの `Vec.pop` ループで代用している（なお `std/Json.tz:2319` の `reversed` は既存の無確保関数 `Vec.reverse` で直接置換可能）【コード確認】 | 所有 `Vec` を先頭から消費する `Iter` 変換および `Vec.fold` を追加する（`convert_all`／`find_all` 等の既存関数と重複する別名は追加しない、D-70） | 代用箇所ごとに中 |
| FP-I26 | `Vec`・`List`・`String` の添字アクセスに対する区間解析ベースの境界検査除去 | 現行のフロントエンド境界検査除去パスは配列（`[T]`）のみを対象としている（`docs/architecture/03-frontend-and-types.md:640-643`）【コード確認】 | ループ内で要素数が変化しない（可変借用や変更操作がない）ことが証明できる `Vec` および文字列スライスの添字参照にも区間解析による境界検査除去を拡張する | 該当ループで小〜中 |
| FP-I27 | `Array.filter` と `Array.append` で記述した関数型クイックソート | 再帰 1 段ごとに 3 回の `filter` と 2 回の `append` を実行し、解放回数は 806,182 回/反復に達する【実測】 | FP-D11（`partition` の 1 パス化）、FP-A01（ループ・累積での `append` ビルダ昇格）、FP-L01・FP-L02（小サイズ確保のベクトル化維持と解放の高速化）を組み合わせる（新規配列を確保するアルゴリズムであるためインプレース版との定数倍差は残る） | `qsort/filter-append` 2.79〜2.89（3.83） |

### 4.J `Map`・`Set`・`HashMap`・`HashSet`

関数型スタイルでは連想コレクションを `fold` のアキュムレータとして値渡しで更新する。`Map.change` を `fold` で反復処理するパターンは、1 回のキー探索で更新できるため、二重探索になっている手続き型ハッシュマップ基準よりも高速に動作する（時間比 0.89）。本分類では、二重探索を招く API の不足、チャンク管理、および一括構築関数の不足に関する改善案を扱う。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-J01 | `HashMap` における 1 回探索での値更新 API の不足 | 1 回のハッシュ探索で既存値を変換・更新する関数（`Map.change` に相当する `HashMap.change` 等）が存在せず、`get_or_insert_with_ref_mut`（`std/HashMap.tz:754`）も共有参照 `ref` を返すのみである。その結果、出現回数カウントでは `get_ref` と `insert` の二重探索に加え FP-J02 の要素入れ替えが発生する【コード確認】 | 1 回の探索で挿入・更新・削除を行える `HashMap.change`（およびインプレース更新用の `modify_mut`／`update_mut` 系 API）を追加する | `count/hash-fold` 1.33〜1.34（1.32）。`Map` の `get` + `insert` は 1.68〜1.71 |
| FP-J02 | `HashMap.insert_mut`・`insert` で既存キーの値を上書きする際のスワップ手順 | 既存エントリの値を更新するために、`Array.swap_in found last` → `Vec.pop_mut` → `Entry` 再構築 → `Vec.__push_mut` → `Array.swap_in` で元の位置へ戻す、という 5 段階の操作を実行している（`std/HashMap.tz:468`、:501）【コード確認】 | 所有版 `insert` は対象エントリの `.value` フィールドを直接代入上書きし、`insert_mut` は既存の `Array.replace_in`（C25）でエントリを入れ替えてから返却された旧エントリの `old_key` をフィールド代入で戻し `Maybe.Some old_value` を返す（新規プリミティブ不要で、非 `Copy` のキーと値でも 1 スロットの操作のみで完結する） | 既存キー更新が多い `fold` や集計ループで中 |
| FP-J03 | `HashMap` のオープンアドレス探索における間接エントリ参照 | 空でないスロットを検査するたびに、別配列である `entries`（`Vec`）を境界検査付きでランダムアクセスしてハッシュ値とキーを比較している（`std/HashMap.tz:112-150`）【コード確認】 | インデックススロット配列側にハッシュ値の下位または上位タグビット（フィンガープリント）を保持し、タグが一致した場合のみ `entries` 配列へアクセスしてキャッシュミスを削減する | 小〜中 |
| FP-J04 | `HashMap.fold`・`Iter.next` の走査と自己比較 `assert` | `fold` と `Iter.next` が `while index < len map` で毎反復 `len` 取得と境界検査付き添字アクセスを 2 回行っている（`std/HashMap.tz:955-999`。`to_array`・`keys`・`values` は `new` 式で実装済み）。また所有版 `insert`（:501）は 5 フィールド全体を再構築し、`hash_of_parts`（:86）は毎回 `assert (Eq.eq key key)` を評価している【コード確認】 | `Vec.as_slice (ref map.entries)` を 1 回取得して `for` で走査し、NaN 検出以外の型で恒真となる `Eq.eq key key` 検査を省く | 小 |
| FP-J05 | `HashSet.insert_mut` の既存キー再書き込みと `fold` のラッパ | `insert_mut`（`std/HashSet.tz:100`）は既に新規追加の真偽値を返しているが、内部の `HashMap.insert_mut` が既存キーに対しても FP-J02 の要素入れ替えを `unit` 値で実行する。また `HashSet.fold`（:235）はアダプタラムダを介している【コード確認】 | パイプライン互換性のため所有版 `HashSet.insert` の戻り値型は変更せず、既存キー存在時に `insert_mut` がエントリ書き込みを行わないようにする（FP-I12 の二重探索解消と組み合わせる） | FP-I12 の箇所で中。集合を `fold` で構築するコードで小〜中 |
| FP-J06 | 順序付き集合 `Set` を `fold` で反復構築する際のキャッシュミス | 時間比 5.09〜5.37（命令数比 2.53、解放 193 回/反復）となっており、時間比が命令数比の約 2 倍に達している【実測】。二分探索の各ステップでチャンクごとのヒープポインタを間接参照して末尾キーを読んでいるためキャッシュミスが多発する【コード確認】 | FP-J07・FP-J09・FP-J10 を組み合わせてチャンク再確保、不要なチャンク抜き出し、およびキー複製を削減する | 5.09〜5.37 |
| FP-J07 | `Map`・`Set` における新規末尾チャンクの段階的再拡張 | 末尾チャンク追加時に `Vec.push_owned (Vec.push_owned entry (Vec.empty())) map.rest` として容量 0 から開始するため、昇順キーの連続挿入でもチャンクごとに容量が `4 → 512` まで再確保される（`std/Map.tz:243`、:276、`std/Set.tz:193`、:226）【コード確認】 | 2 個目以降のチャンク追加時は最初から `Vec.with_cap MAX_CHUNK`（または段階的チャンクサイズ）で確保する | 小〜中 |
| FP-J09 | `Map.add_entry` における新規キー挿入時のチャンク抜き出し | 新規キー挿入のたびに `take_chunk`／`put_chunk` でチャンク配列要素をスワップ抜き出し・再格納している（既存キー上書き経路 `:210` はインプレース更新済みであり、`beyond_last` も末尾キーとの $O(1)$ 比較 1 回である、`std/Map.tz:263`）【コード確認】 | チャンク分割を伴わない新規キー挿入も、対象チャンクへの `Vec.at_mut` 経由の直接インプレース挿入にする | 小 |
| FP-J10 | `Map.has`・`get`・`at` および `Set.contains` のキー所有権要求 | 検索のみの関数がキーを `own 'key` で受け取っているため（`std/Map.tz:156-184`、`std/Set.tz:162`）、`string` 等のヒープ所有キーを検索するたびにキーのクローンまたはムーブが必要になる（`HashMap` には `has_ref`・`get_ref` が提供されている）【コード確認】 | `HashMap`・`HashSet` と一貫した共有参照キー受け取り版（`has_ref`・`get_ref`・`contains_ref` 等）を追加する | 文字列キー等の検索ループで中 |
| FP-J11 | `Map.fold`・`Iter.next` および `Set` の `Iter.next` におけるチャンク再取得 | 1 要素進むごとに `chunk_total`／`chunk_of` を呼び出して境界検査付き添字アクセスを実行している（`std/Map.tz:490`、:510、`std/Set.tz:532`）。また `@inline` 属性は `Map.get`・`Map.change`・`Set.insert` のみに付与されている【コード確認】 | イテレータ状態に現在チャンクのスライスを保持してチャンク境界でのみ次チャンクへ切り替え、`fold` 等をチャンクごとの二重 `for` ループにする。主要検索・更新関数の `@inline` 付与も実測して調整する | 小〜中 |
| FP-J12 | `Map`・`Set` の `to_array`・`keys`・`values` の出力構築 | `while` ループ内で補助関数を呼び、容量予約済みの `Vec` に対しても検査付き追記と二重添字検査を行っている（`std/Map.tz:413-480`、`std/Set.tz:325`）。その結果、`Map.values m \|> Array.sum` が融合されず確保 3 回と再確保 1 回が発生する【IR 確認】 | チャンクごとの連続スライス走査と容量確定済みビルダ（`Vec.with_cap`・`Vec.__push_within`・`Vec.__into_array`）による標準形式に書き換え、ループ融合のプロデューサとしても認識させる | 小〜中 |
| FP-J13 | `Set.union` の末尾逆順マージと不要な再構築 | 1 要素ごとに 2 つの `Vec` ヘッダをムーブしながら `Vec.pop`・`Maybe.get`・キー比較・`assert (Eq.eq (ref key) (ref key))` を実行し、末尾から構築した後にチャンク単位と全体の二重反転を行っている。キー範囲が重複しないチャンクもすべて解体・再構築する（`std/Set.tz:401`）【コード確認】 | 先頭からのスライス 2-way マージに変更し、キー範囲が重ならないチャンクはそのまま結果へムーブ引き渡しする。要素数が大きく偏る場合（$M \ll N$）は小集合側の反復挿入に切り替える | 中〜大（サイズ偏り時は $O(N + M) \to O(M \log N)$） |
| FP-J14 | `Set.select`（`intersect`・`difference`）の線形マージ固定 | 要素ごとに `chunk_of`／`key_at` を呼び出し、両集合のサイズ差にかかわらず常に $O(N + M)$ 走査を行う（`std/Set.tz:458`）【コード確認】 | チャンクスライスの直接走査に改めるとともに、サイズ差が大きい場合は小集合の各要素で大集合を二分探索（またはギャロッピング探索）する $O(M \log N)$ パスへ切り替える | 中 |
| FP-J15 | 配列からの一括構築（`of_array`）および `Map` 変換関数の不足 | `Map`・`Set`・`HashMap`・`HashSet` に `of_array` がないため、配列から構築する際に 1 要素ずつの `fold` 挿入を記述する必要がある。また `Map.map`・`filter`・`union` も未提供である【コード確認】 | `Map`・`Set` にソート＋重複除去から直接チャンク配列を一括構築する `of_array` を追加し、`HashMap`・`HashSet` の `of_array` では要素数から初期バケット容量を一括予約する。`Map` の変換・集合演算関数も追加する | 一括構築箇所で中〜大 |
| FP-J16 | エラー時に早期終了できる `try_fold` の不足 | `Map`・`HashMap`・`Set`・`HashSet` に早期終了付きの `try_fold` がないため、`std/Json.tz` のデコード処理（:2484、:2583、:2689、:2743）ではエラー発生後も残り全エントリに対して `Result.Error` を引き回している【コード確認】 | `Result`／`Maybe` で早期終了する `try_fold`（または `Iter` 経由の短絡走査）を追加する | エラー発生経路で $O(N) \to O(k)$ |

### 4.K 文字列・`Maybe`／`Result`・`IO`・その他の標準ライブラリ

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-K01 | `String.chars s \|> Array.count p` | ループ融合により中間配列は除去されるが、手書きの `for c in s` ループより遅い【実測】（IR は未確認だが、コンパクト文字列の 1 バイト Latin-1／2 バイト UTF-16 エンコーディング判定が要素ごとに実行されている可能性がある【推定】） | 文字列の内部エンコーディング判定をループ外へホイストし、1 バイト版と 2 バイト版の専用ループに分岐させる | `upper/chars-count` 2.04〜2.07（3.05〜3.07） |
| FP-K02 | `String.chars s \|> Array.filter p \|> Array.len` | 条件に一致した文字の `Vec` を実際に確保・格納してから要素数のみを参照している（解放 2 回/反復）【実測】 | FP-D04（`.length`／`Array.len` 消費時のカウントループ化）で対応する | `upper/chars-filter` 6.95〜7.00 |
| FP-K03 | `String.split` の結果を配列パイプラインへ渡す形 | `String.split` が部分文字列を確保せずゼロコピー走査に変換されるのは `for` ループの走査対象に直接記述した場合のみである（PW07 D8）。`String.split \|> Array.mapr ... \|> Array.filter ... \|> Array.sum` では分割結果の全部分文字列配列が生成される【実測】 | `String.split` をスライス範囲または部分文字列ビューを順次生成するプロデューサとしてループ融合パスに登録する | `split/split` 1.70〜1.71（1.19） |
| FP-K04 | `Iter.split_ranges` の区切り文字検索速度 | ヒープ確保はゼロだが、手書きの文字走査ループより遅い【実測】（IR は未確認） | 区切り文字列が単一文字（ASCII／BMP）である場合に `Bytes.find` 相当の SIMD／SWAR ブロック検索を使用する | `split/split-ranges` 2.48〜2.49（1.63〜1.64） |
| FP-K05 | `String.append_range`（`replace_multi`・`replace` の内部ヘルパ） | `output = Vec.push_owned text[index] output` によって UTF-16 コード単位を 1 文字ずつ `Vec` に追加している（`std/String.tz:10`）【コード確認】 | 部分範囲の一括ブロック追記へ置き換える | 中〜大 |
| FP-K06 | `String.lower`・`String.upper` | `String.of_u16 (new [i16u](text.length, \index -> ...))` として中間の UTF-16 配列を確保・構築した後に、再度走査してコンパクト文字列へ変換している（`std/String.tz:227`、:236）【コード確認】 | 出力文字列バッファへ直接書き込み、1 バイト表現（ASCII／Latin-1）の文字列は 1 バイト表現のまま高速変換する | 中〜大 |
| FP-K07 | `String.repeat` | `text[index % text.length]` によって出力コード単位ごとに剰余演算を実行している（`std/String.tz:245`）。`Format.pad`（`std/Format.tz:101`、確保 4 回）もこれを呼び出している【コード確認】 | 先頭に 1 回コピーした後、コピー済み領域を倍々（exponential doubling）に `memcpy` して埋める | 大 |
| FP-K08 | `String.matches_at`（`has_pfx`・`has_sfx`）・空区切り `split` | `matches_at` がコード単位ごとのスカラループで比較しており（`std/String.tz:19`）、空文字列区切りの `split`（:172）も 1 文字ずつスライス切り出しを行っている【コード確認】 | `matches_at` を連続メモリブロック比較（`memcmp` 相当）へ置き換える | 小〜中 |
| FP-K09 | `Utf8String.count_chars` | 1 コードポイントごとに `Utf8String.decode_at` を呼び出してデコードしながら文字数を数えている（`std/Utf8String.tz:385`）【コード確認】 | UTF-8 継続バイト（`(byte & 0xC0) != 0x80`）以外を SIMD／SWAR で一括カウントする | 大 |
| FP-K10 | `Utf8String.matches_at`・`repeat`・`chars`・`lower`・`upper` | `matches_at` がバイト単位ループ（:298）、`repeat` が反復ごとの `Vec.extend_slice` 呼び出し（:535。既存の `Bytes.extend_repeat_within` が未使用）、`chars`（:398）が 2 パス走査、`lower`（:521）・`upper`（:528）が `text[index]` の 3 回参照になっている【コード確認】 | それぞれバイトスライスの `==` 比較、`Bytes.extend_repeat_within`、1 パス構築、単一ローカル変数読み取りへ改善する | 小〜大 |
| FP-K11 | `String.join`・`String.concat` のプロデューサ融合対象の拡大 | `String.join` の直接バッファ書き込み融合（PM30）が対応しているのは単一使用の `[string]` プロデューサのみであり、`Vec`・`List`・`Seq`・`Iter` のプロデューサおよび `String.concat` は対象外となっている【公開値】 | `Vec`・`List`・`Iter` プロデューサおよび `String.concat` にも単一バッファへの直接フォーマット融合を拡張する | 該当コードで大（要素ごとの一時文字列確保の解消） |
| FP-K12 | `Maybe`／`Result` コンピュテーション式の `--trap-info`・`-g`・`-O0` におけるラッパ段数 | `BindReturn`・`Bind`・`Bind2` が `let!` 1 段ごとに転送関数を挟むため（`std/Maybe.tc:11`、:13、:180、`std/Result.tc:11`、:13、:198）【コード確認】、`-O3` では手書きの入れ子 `match`（`option-chain/maybe-match`）と同一命令数になる一方、`--trap-info`・`-g`・`-O0` では `match` より命令数が増加する【実測】 | PM29 の `match` 直接変換（脱糖）を `Bind2` および定型的な利用者定義ビルダにも拡張する | `option-chain/maybe-ce` vs `maybe-match` の命令数比: `-O3` で 1.12〜1.13 vs 1.12、`--trap-info` で 1.63 vs 同等、`-g` で 1.75 vs 1.12〜1.13、`-O0` で 7.74〜7.75 vs 5.46〜5.47 |
| FP-K13 | `Maybe`／`Result` コンピュテーション式の `For`・`Delay`・`Run`・`Combine`・`While` | `For` が `own ['a]` を要求するため入力列を配列として実体化する必要があり、ループも `while index < values.length && is_some (ref result)` で反復する（`std/Maybe.tc:193`、`std/Result.tc:211`）。また `Delay`・`Run`・`Combine`・`While` はブロックごとにクロージャを生成する（`std/Maybe.tc:184-201`）【コード確認】 | `Maybe.For`・`Result.For` の公開シグネチャ（配列引数）は変更せず、標準ビルダに対するコンピュテーション式の `for .. in` 脱糖側で `Iter`／範囲を直接走査できるように拡張し、ブロッククロージャは FP-B03・FP-C10 でインライン展開・スタック配置する | 微〜小 |
| FP-K14 | 利用者定義コンピュテーション式ビルダ（`State` モナド等）の `-g`・`-O0` 速度と特殊化消費数 | 既定の `-O3` では基準と同水準だが、`-g` と `-O0` では簡約パスが無効になるためクロージャ呼び出しが残る【実測】。またビルダは `let!` 2 段で 5 個、6 段で 13 個の特殊化枠を消費する（PR73）【公開値】 | FP-B02・FP-B03 で `-g`・`-O0` 時の簡約を有効化し、特殊化予算は FP-C12 のサイズ重み付けで管理する | `state-builder/state-ce`: 既定 1.14、`-g` 16.32〜16.36、`-O0` 時間比 11.69〜13.29 |
| FP-K15 | `Array.fold_monoid` の事前配列ラップコスト | `Array.fold_monoid`（`std/Array.tz:591`）は事前に全要素をモノイド型へラップした配列を要求するため中間配列確保が必要になる（なお `Monoids.MaxOf`・`MinOf` の公開フィールド `value: Maybe<'a>` は空入力・`NaN`・`-0.0` の意味論維持のため変更しない）【コード確認】 | 要素をモノイド値へ変換する射影関数を受け取って 1 パスで畳み込む `fold_map` を追加し、中間配列生成を不要にする | 中〜大 |
| FP-K16 | `IO` コンピュテーション式の未脱サンクパターン | `IO.For` が要素ごとに `IO` レコードとクロージャを生成し（`std/IO.tc:63`）、`bind`・`map`・`Bind`・`Delay`・`Combine` も各ステップでクロージャを作る（:18-58）【コード確認】。`IO.run` に変数・フィールド・部分適用を渡す形、`if` で 2 つの `IO { }` ブロックを選択する形、および相互再帰・非末尾再帰ではサンク確保と間接呼び出しが残る（PR66 の対象外）【公開値】 | `src/llvm_io_direct.rs` の直接実行変換の対象を、`if`／`match` 分岐選択および `IO.For` ループへ拡張する | 軽量な I/O ループで小〜中 |
| FP-K17 | `IO.try_output`（`IO.puts` 等の出力系）の一時文字列確保 | `Display.display` → `String.is_well_formed` → `text + "\n"` → `Utf8String.of_str` → `IO.__write` の順に変換するため、1 回の出力につきヒープ確保 3 回と文字列走査 3 回が実行される（`std/IO.tc:101`）【コード確認】（手続き型コードも共通） | UTF-8 出力バッファへ直接フォーマットし、改行も同一バッファまたは `writev` 相当で出力して中間文字列生成を省く | 標準出力の多いプログラムで中〜大 |
| FP-K18 | `PriorityQueue` の所有型 API（`pop`・`pop_push`・`push`） | 所有版の `pop`・`pop_push` は要素スワップを繰り返す `sift_down`（`std/PriorityQueue.tz:41`）を使用する一方、可変参照版（`pop_mut`・`pop_push_mut`）は `Copy` 要素限定のホール移動方式 `sift_down_hole`（:79）を使用している（PR58 D1 で非 `Copy` 要素対応を維持するため所有版への `Copy` 制約追加は不採用）。`sift_up`（:24）もスワップ方式である【コード確認】（関数型 dijkstra は実行時間の約 30% を `PriorityQueue.pop` が占める【公開値】PW06） | 公開シグネチャと新規内部プリミティブ不要のまま、2 フェーズ方式へ変更する。4 分木の `sift_down` は読み取り比較のみで葉まで降りて最終位置を確定するボトムアップ探索の後、既存の `Array.replace_in`（C25）で経路上の要素を下から順に 1 回ずつ移動する（比較中も全スロットが有効なためトラップ安全であり、1 段あたりの比較が 4 → 3 回、要素移動が 3 → 1 回に減る）。`sift_up` も読み取り比較で求めた 4 分木の子オフセット列（2 ビットずつ `i64` に格納）に沿って上から `Array.replace_in` で移動する | 関数型 dijkstra で中 |
| FP-K19 | `SmallVec` のイテレータと `extend_slice` の一括コピー | 所有版 `push`・`pop`・`set` を同一変数へ再代入する際の構造体コピーは PR80 で解消済みである【公開値】が、`Iter.next`（`std/SmallVec.tz:179`）が要素ごとに `at` を呼び、`extend_slice` のインライン分岐（:298）が `Array.blit` を使わず 1 要素ずつのループでコピーしている【コード確認】 | `fold` アキュムレータでの受け渡しは FP-F01・FP-F05 で対応し、`extend_slice` のインライン分岐を `Array.blit` によるブロックコピーへ置き換える（所有配列を受け取る `of_array` は、参照・関数要素でローカル借用エラー `E1013` が発生する GE16／GB52 の制約があるため現行の要素コピーを維持する） | 小〜中 |
| FP-K20 | `std/Json.tz` 内のコレクション変換ヘルパ | `list_of`（`std/Json.tz:2144`）が `List.of_vec` と同じ 1 要素ずつの `pop`＋`cons` 実装になっており、`reversed`（:2319）も `Vec.pop` ループで新しい `Vec` へ詰め直している【コード確認】 | `reversed` を既存の無確保インプレース関数 `Vec.reverse`（`std/Vec.tz:521`）へ即座に置換し、`list_of` と連想デコードは FP-H02・FP-J16 の一括変換および早期終了 `try_fold` へ置き換える | 小〜中 |
| FP-K21 | 標準ライブラリ関数名にハードコード依存する最適化パス | `tests/std_name_ledger.rs` の `Performance` 分類に担当チケット未割当の関数名依存フックが 8 件存在する（`is_domain_run_wrapper`・`extract_std_string_split`・`is_std_string_len_of`・`try_emit_std_len`・`promoted_array`・`find_result_get`・`std_io_name`・`is_collection_length_callee`）。利用者が同等のヘルパ関数を定義しても同じ高速パスが適用されない【公開値】（PX08） | 関数名の文字列一致ではなく、関数本体の構造パターンまたは内部属性に基づいて最適化するよう一般化する | 利用者定義の同等ヘルパで小〜中【推定】 |
| FP-K22 | 小サイズ共用体の配列におけるタグパディング | 共用体がタグとペイロードを別ワード（または別フィールド）で保持するため、関数型 regex の `[DfaTarget]` 配列は 1 要素 8 バイトとなり、手続き型の `[i32]`（1 要素 4 バイト）の 2 倍のメモリ帯域を消費する（PW06）【公開値】 | ペイロード整数範囲の空きビット（または上位タグビット）へのニッチ圧縮を検討する | 大規模な共用体配列の走査で小〜中（キャッシュ効率改善） |
| FP-K23 | 標準ライブラリにおける `@no_alloc`・`@inline` 属性の活用 | `std/` 内で `@no_alloc` は未使用であり、`@inline` も `Map.tz`・`Set.tz` の一部関数にのみ付与されている（`Tensor.tz` にあるのは `@inline(never)`）【コード確認】 | ヒープ確保を行わない標準ライブラリ関数に `@no_alloc` を付与して意図しない確保混入をコンパイル時に防止し、ホットな小関数の `@inline` 付与を実測に基づいて整備する | 微（性能デグレの防止） |

### 4.L アロケータとランタイム

関数型コードはクロージャ環境、リストや木構造のノード、および中間コレクションのために手続き型より多くのヒープ確保を行う。確保回数自体を削減する改善案は 4.C〜4.K に記載した。本分類では、残存するヒープ確保・解放 1 回あたりのコストを削減する改善案と、アロケータ由来で自動ベクトル化が阻害される問題への改善案を扱う。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-L01 | 新規確保した配列へ書き込むループ（`Array.map`・`Array.mapi`・`Array.init` の出力構築ループ） | 既定の `small` アロケータでは、確保の高速パス `@tz.alloc.fast` が呼び出し元へインライン展開される（`src/llvm.rs:2266-2306`）。インライン展開後は戻り値ポインタの `noalias`（他領域とエイリアスしない保証）が失われ、入力配列との領域重複の可能性があると判定されて出力ループの SIMD ベクトル化が不成立となる【IR 確認】（実行ファイルの逆アセンブルで確認）。`--allocator system` 指定時は同一コードが基準と同一命令数になる（`fuse-build/map` が 8.38 命令/要素、基準 8.37。`small` では 10.87）【実測単発】（PX08 で原因未調査とされていた `build/mapi`・`build/init` の差の原因） | 要求サイズが実行時に決まる動的確保は `noalias` 属性付きの関数呼び出しのまま残し（512 バイト超の確保はシステムアロケータの `malloc` へフォールバックするためインライン高速パスの恩恵がない）、インライン展開は 512 バイト以下の定数サイズ確保に限定する。または配列ビルダループのロード・ストアに `!alias.scope`／`!noalias` メタデータを付与する | `build/mapi` 1.31〜1.32（1.30）、`build/init` 1.30〜1.40、`fuse-build/map` 1.22〜1.31 |
| FP-L02 | 小サイズ領域の解放コスト | 確保側はインラインでサイズクラス別フリーリストから取り出す一方、解放側の `@tz.free` は常に C ランタイム関数 `tsuzuri_small_free` を呼び出している（`src/runtime/heap-small-native.ll:22-31`）【IR 確認】 | データ構造ノードやクロージャ環境のサイズはコンパイル時に静的に確定するため、サイズクラスを指定したフリーリスト返却の高速パスをインライン展開する（`go` を使用するバイナリでは確保側と同様に `noinline` とする） | 小サイズ確保・解放が多いコード（木構造、継続渡し、クロージャ環境）で小〜中。`bst-*` は解放 200,000 回/反復、`hof-cps/cps` は 100,000 回/反復 |
| FP-L04 | 数 MiB の中間配列の確保・解放を繰り返す際の OS ページ再取得 | 512 バイトを超える確保はシステムアロケータ（libc の `malloc`）へフォールバックする（`src/runtime/heap-small.c:248`）。8 MB の配列を確保して解放する反復 1 回につき、約 489 回のページフォルト（OS からのゼロページ再取得）が発生する【実測単発】。中間配列を生成するプローブで時間比が命令数比を大きく上回る一因となっている（`lists/zip` は時間比 13.13〜15.65 vs 命令数比 7.38〜8.18、`partition/partition` は 15.83〜16.51 vs 9.31〜10.56、`rev-append/rev-append` は 10.48〜11.63 vs 5.34〜6.00）【実測】 | 直前に解放された大サイズ領域を、スレッドローカルのキャッシュに合計サイズ上限付きで 1〜数ブロック保持して次回確保で再利用し、物理ページ割り当て済みの領域をそのまま使い回す | 中間配列が残るパイプラインで中【推定】（最大 RSS が増加しない上限値を実測で決定する） |
| FP-L05 | 木構造やリストの一括解放ループにおける関数呼び出し | 再帰的共用体のデストラクタは非再帰の反復ループへ変換されているが、各ノードの解放ごとに `tsuzuri_small_free` を関数呼び出ししている【IR 確認】 | デストラクタ内の解放ループに FP-L02 のサイズクラス指定フリーリスト返却を適用する（同一寿命のデータ構造をアリーナ領域へまとめて配置する方式は設計規模が大きいため別チケットで検討する） | 小〜中【推定】 |
| FP-L06 | Mach-O ターゲットにおける 1 MiB 以上の文字列再確保（`@tz.realloc`） | 元サイズが 1 MiB 以上の再確保が新規確保・コピー・解放へ置換される（GA28、`src/llvm.rs:2227-2255`）。容量を倍増拡張する `Vec` ではコピー回数が $O(\log N)$ 回に収まるが、要求長ぴったりで再確保する文字列連結では毎回全体コピーが発生する（FP-A02）【コード確認】 | GA28 のランタイム移動経路は RSS 保持対策のため変更せず、FP-A02 のループ内文字列ビルダ昇格（`fold`・手続き型 `for` の双方を対象）によって `@tz.realloc` 呼び出し回数を $O(\log N)$ 回に抑える | FP-A02 と同じ |
| FP-L07 | `small` アロケータの対象サイズ上限（512 バイト） | `TZ_SMALL_MAX` が 512 バイトに設定されており、`i64` で 65 要素以上の配列はすべて libc の `malloc` へフォールバックする【コード確認】 | 上限を 2〜4 KiB へ引き上げた場合の実行時間と最大 RSS の変化を確保多発プローブで計測して調整する | 小【未計測】 |
| FP-L08 | 小バッファのスタック昇格（stack promotion）の適用条件 | 定数長であること、呼び出しグラフの強連結成分（再帰サイクル）上にないこと（`src/llvm_escape.rs:593`）、および 1 回限り呼ばれるクロージャ内でないこと（PM29）を条件としている【公開値】 | 実行時サイズであっても小上限以下の非エスケープ一時バッファはスタック上の固定枠（上限超過時はヒープへフォールバック）を利用し、再帰関数内でも当該フレーム内で寿命が完結する一時バッファはスタック配置を許可する（FP-C10 と同様の寿命判定） | 小規模な一時配列を多用するコードで小〜中【推定】 |
| FP-L09 | ThinLTO・CGU 間におけるアロケータ宣言属性の不統一 | ThinLTO 用の `declare hidden void @tz.free(ptr allocptr)` には `allockind("free")` と `"alloc-family"` が欠落しており、`@tz.alloc` 側の宣言属性も出力経路間で未統一となっている（PW06。なお `@tz.alloc` には OOM トラップ意味論保持のため `willreturn` を付与していない、PM29 D4）【公開値】【コード確認】 | 全出力経路における `@tz.alloc`・`@tz.realloc`・`@tz.free` の宣言属性（`allockind`・`"alloc-family"`・`allocsize`）を統一する（未使用確保・解放ペアのフロントエンド除去は OOM 意味論との切り分けが必要なため保留とする） | 微【推定】 |
| FP-L10 | `Vec` の初回確保容量（4 要素） | 空状態から追記する際、容量が `0 → 4 → 8 → ...` と拡張される（`tz.vec.grow_one`）【IR 確認】 | 要素サイズが小さい型では初回確保をキャッシュライン（64 バイト、`i64` で 8 要素・`u8` で 64 要素）単位に揃え、`small` アロケータのサイズクラス境界を無駄なく使い切る | 微〜小 |
| FP-L11 | `tzroutine` 内での深い非末尾再帰による早期スタックオーバーフロー | 再帰関数を呼び出す可能性のある `tzroutine` のスタックサイズは既定で 1 MiB であり（`src/llvm_tzroutine_stack.rs:14-17`）、ループ化されない再帰ではメインスレッド（8 MiB）より浅い段数でトラップする【コード確認】 | 仮想アドレス予約のみを拡大して実アクセスページのみ物理メモリを割り当てる方式とし、FP-A04 の改善案 3 と同一のマニフェスト／CLI 設定で上限を制御できるようにする | 完走しない再帰タスクが完走する |

### 4.M コード生成の細部

単体での改善幅が 1% 前後または 1% 未満の細かなコード生成改善案をまとめた（4.C の FP-C13〜C20、4.E の FP-E17〜E22 にも同規模の項目が含まれる）。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-M01 | 合流点における複合型の `phi` と `select` | `If`・`Match` の合流ブロックで複合型（アグリゲート）全体の単一 `phi` を出力する（EX:4567-4580）。大型複合型の関数間値渡しは PR64 で削減されたが、32 バイト以下の小複合型に対する合流点の単一 `phi` は現在も残っており、LLVM の SROA／スカラ化が阻害されるケースがある【IR 確認】 | 32 バイト以下かつ 4 フィールド以下の複合型 SSA 値を、レコード更新以外の一般の分岐合流点でもフィールド単位のスカラ SSA 値へ分解して保持する（FP-F03 の一般化） | FP-F03 以外の箇所で小 |
| FP-M02 | 出力 LLVM IR および分割 CGU における `target datalayout` の未出力 | 先頭に `target datalayout` を出力していないため、Clang／LLVM のパーサがデフォルトレイアウト（`p:64:64:64`・`i64:32:64`）でアラインメント省略命令を解釈する。64 ビット環境では `i64` のロード・ストアが `align 4` に低下し（1 プローブで 267 か所確認）、32 ビットの `--target wasm32` ではオフセット 4 のポインタ読み書き（例: `{ i32, ptr }`）に `align 8` が付与されて未定義動作（UB）となる【IR 確認】 | `--target` との表記差で Clang の上書き警告（`-Woverride-module`）が出る `target triple` は出力せず、ターゲット別の固定表から `target datalayout` のみを単一 `.ll` および PB07 の全分割 CGU（`wasm32`・`-O0`・自動 ThinLTO）の先頭へ出力する。同梱 Clang の `clang -S -emit-llvm` 出力と固定表の一致をテストで検証する | 32 ビットターゲット（`wasm32`）の正当性修正および全ターゲットのアラインメント適正化 |
| FP-M03 | 全フィールド初期化済みの複合型引数に対する `noundef` 属性の欠落 | スカラ引数には `noundef` が付与されるが、値渡しの複合型引数には付与されない。その結果、LLVM がインライン展開した後に `freeze` 命令が挿入され、定数クロージャ記述子の伝播が阻害されるケースがある【IR 確認】（原因が `freeze` である点は【推定】） | まず共用体とパディングバイトを含まない複合型の値渡し引数（クロージャ・配列・スライス・文字列・`Vec` 記述子、およびパディングのないレコード）に限定して `noundef` を付与する（FP-E17 の `undef` 化取り下げにより安全に両立する） | FP-G07 の一部 |
| FP-M04 | `Array.scan` のループ内ストア回数 | 実行時間は基準と同等だが、命令数比は 1.29（8.30〜8.31 命令/要素、基準 6.43）となっている【実測】 | アキュムレータ状態をレジスタ上の SSA 変数で保持し、出力配列への書き込みを 1 要素あたり 1 回のストアのみにする | 小 |
| FP-M05 | 条件分岐を含む `Array.sum_by` の命令数増 | 実行時間は基準と同等だが、命令数比は 1.36〜1.37 となっている【実測】（IR は未確認） | コールバック内の副作用のない `if` 式が分岐命令ではなく条件選択（`select`）へ変換される条件を確認・調整する | 微〜小 |
| FP-M06 | レコードリテラル・タプルをアキュムレータにする `fold` の端数処理命令 | 命令数比が 1.03〜1.05（4.11〜4.18 命令/要素、基準 3.99〜4.01）とわずかに多い【実測】 | ベクトル化ループ前後のプロローグ・エピローグにおける複合型の組み立て・分解命令の差分を IR で特定して整理する | 微（3%） |
| FP-M07 | デストラクタ・クローン処理を独立関数へ切り出す重みしきい値 | `drop_weight > 8` の場合にインライン展開せずヘルパ関数へ切り出している（PR85）が、しきい値 8 は実測チューニングされた値ではない【公開値】 | 小規模な再帰型（リストチャンク、二分木ノード）を対象にインライン解放と関数切り出しの速度・コードサイズを比較計測してしきい値を決定する | 微 |
| FP-M08 | 関数本体あたり 100,000 ステップで打ち切られる最終使用解析（`last_use`） | `last_use::BUDGET`（`src/last_use.rs:20`）を超過した巨大な関数本体では、診断メッセージなしに最終使用ムーブがすべて無効化されディープコピーへフォールバックする（現行テストスイート内の最大値は 75,166 ステップ）【公開値】 | 予算超過時にコンパイラ警告／レポートを出力するとともに、独立ブロック単位への分割解析で上限超過を回避する | 超過発生時に大（現状は該当なし） |
| FP-M09 | 通知なしに最適化が打ち切られるその他の内部予算上限 | 範囲解析（モジュールあたり 8,000,000 ノード・関数あたり 1,024 か所 `src/ranges_entry.rs:23-25`、本体あたり 65,536 ノード `src/ranges.rs:22`）、自己末尾再帰走査（モジュールあたり 1,000,000 ノード）、セル再利用（4,000 IR 行）、簡約パスのラムダ生成数（4,096 個）、ループ融合（関数あたり 8 回 × 12 ラウンド）の上限到達時に通知が出ない【公開値】 | FP-N09 の診断レポートに上限到達箇所と上限名を出力し、大規模な関数型コードベースでの実測に基づいて上限値を見直す | 超過発生時に中〜大 |
| FP-M10 | 過去の最適化 PR 完了時に残存した微少な命令数・サイズ増加の原因特定 | PR64 後の `graph_bfs` +1.08%・`record_sort` +0.54%・`closure_pipeline` +0.46%、PR63 後の関数型 deflate の `__text` +1.7%・`-O3` CPU 時間 +1.9%、PR67 後の関数戻り値共用体に対するガード付き `match` の 31.99 → 33.09 命令が未解明のまま記録されている【公開値】 | 各ケースの前後 IR 差分から原因を個別に特定して解消する | 各 0.5〜3% |
| FP-M11 | `--backend fast` における `llvm.assume` 範囲情報の未活用 | 高速バックエンド（`--backend fast`）は `llvm.assume` を無視するため（PR67）、タグ絞り込みや配列添字の非負・範囲保証がコード生成に反映されない【公開値】 | 高速バックエンドでも直前の範囲事実（または `assume` パターン）を参照して冗長な境界検査・タグ検査を省略する | `--backend fast` で小【未計測】 |

### 4.N 計測基盤と診断

1% 未満の改善を確実に積み上げるためには、微小な変化を再現性よく検出・記録する計測基盤と、最適化が適用されなかった箇所を利用者およびコンパイラ開発者へ通知する診断機能が必要である。

| ID | 対象 | 現状（根拠） | 改善案 | 見込み |
| --- | --- | --- | --- | --- |
| FP-N01 | スタイル比較ベンチマーク（`benchmarks/styles`）の網羅範囲 | 既存の 26 グループには、`own` なしのコールバック引数、64 バイト超の状態、`Result` 型に格納した状態、ループ融合が適用されないパイプライン、多様な `List` 関数、連想コレクション、文字列操作、二分探索木、累積で $O(N^2)$ 時間になるパターンが含まれていない（本調査では 48 グループを追加して計測。[fp-perf-100x-improvement-plan-probes.md](fp-perf-100x-improvement-plan-probes.md) 参照） | 本調査のプローブ群を `benchmarks/styles` に統合し、$O(N^2)$ デグレを起こしやすい累積パターンや 1 要素取得（`fuse-pick`）には 2 段階の要素数 N でスケーリング（1 要素／1 反復あたりの時間・命令数）を検証する項目を設ける | 改善効果の検証と性能デグレの検出 |
| FP-N02 | 計測対象のビルド条件 | `benchmarks/run-styles.mjs` が計測するのは `-O3` と `-O0` のみである。本調査により、`--trap-info`（`tsuzuri run` の既定）、`-g`、`--lto full`、`--lto thin` で関数型のみが大きく遅くなるケースが確認された（§2.5） | `--trap-info`・`-g`・`--lto thin` をスタイル比較ベンチマークの計測プロファイルに追加する | FP-B01〜B07 の検証 |
| FP-N03 | 命令数と実行時間の併用記録 | 既存の `run-styles.mjs` は実行命令数のみを記録するが、本調査では命令数比と実行時間比が 2 倍以上乖離するバリアントが複数確認された（§2.6）。命令数のみではキャッシュミス、OS ページ取得、SIMD ベクトル化の有無による速度差を見落とす | 命令数と併せて実行時間（独立 3 試行の範囲による判定、`docs/benchmarks.md` 記録の規約 4）を記録するモードを追加する | 実時間ボトルネックの見落とし防止 |
| FP-N04 | 1% 未満の改善の検証手順 | 実行時間は同一バイナリの再計測でも中央値で 1〜3% 変動するため、記録の規約 4 の時間範囲比較だけでは 1% 未満の改善はすべて「同等」と判定される | 1% 未満の改善は実行命令数および生成 IR／逆アセンブル差分で検証する（本調査の独立 3 試行における最大・最小差の中央値は、実行時間が 1.27% であるのに対し、命令数は 242 項目中 0.11% であり 188 項目が 0.5% 以下に収まっている【実測】）。この検証基準を `docs/benchmarks.md` に明文化する | 1% 未満の改善に対する客観的な採否基準 |
| FP-N05 | `--emit llvm` の既定アロケータと実行ファイル構成の差異周知 | `--emit llvm` を単独で指定するとシステムアロケータ（`malloc`）を使用する IR が出力される一方、実行ファイルビルドは既定で `small` アロケータを使用して `@tz.alloc.fast` を展開する（`--emit llvm --allocator small` を明示指定すれば展開後 IR を出力可能、`src/driver.rs:2201-2206`）【コード確認】 | IR 調査で実行ファイルと同一のアロケータ展開を再現するには `--emit llvm --allocator small`（および ThinLTO 分割条件）を指定する必要がある旨を `docs/architecture.md` と `docs/benchmarks.md` に明記する | IR 調査時の見落とし防止 |
| FP-N06 | マルチプラットフォーム計測（Linux x86-64・Windows・WebAssembly） | 本調査の実測は macOS `arm64` のみであり、Linux・x86-64・Windows・WebAssembly は【未計測】である。FP-F06（x86-64 の複合型戻り値 ABI）、FP-C10・C16（Windows スタック環境・ABI）、FP-A02（Mach-O の 1 MiB 再確保）はターゲットごとに挙動が異なる | Linux x86-64 および Windows でもスタイル比較ベンチマークを計測・記録する（AGENTS.md の方針に従い、共有 CI ランナーでの速度合否しきい値は設けない） | ターゲット固有の性能差の把握 |
| FP-N07 | ループ融合および予算外のコールバック特殊化不成立レポート | コールバック特殊化の予算上限到達は PR73（`tsuzuri check --report specialization`・`W2001`）で報告されるが、ループ融合が適用されなかった理由を出力する機能はなく、予算外の原因（FP-C03 の `BorrowOperand` やエスケープ判定）による特殊化対象外も出力されない【実測】【コード確認】 | `--report fusion` を追加してパイプライン位置と融合不成立の理由（FP-D01〜D13 の該当条件）を出力し、`--report specialization` にも `BorrowOperand` やエスケープによる対象外理由を追加する | 利用者および開発者によるボトルネック特定 |
| FP-N08 | $O(N^2)$ 時間になる記述パターンへの静的警告 | 2 乗時間になる典型的な累積パターンに対するコンパイラ警告が存在しない | FP-A01・FP-A02 のビルダ昇格対象外となるループ内 `Array.append` や文字列累積連結、`List.item` による添字走査、所有配列の rest パターン再帰に対する静的パフォーマンス警告を追加する（FP-A01、A02、A07、H07） | 利用者コードでの計算量悪化の未然防止 |
| FP-N09 | 未通知の内部最適化予算上限到達レポート | コールバック特殊化予算（PR73）以外の内部上限（FP-M08 の `last_use`、FP-M09 の範囲解析・自己末尾走査・セル再利用 4,000 行・簡約ラムダ生成数・融合ラウンド数、FP-C12 の簡約インライン上限）は到達しても通知が出ない【コード確認】【公開値】 | `--report` オプションに、未対応だった内部予算上限へ到達した関数名・最適化パス名・上限値を一覧出力する機能を追加する | 大規模コードでの暗黙の性能低下の防止 |
| FP-N10 | 単体ベンチマークと自動 ThinLTO 適用プログラムの挙動差の可視化 | 最適化前 IR が 192 KiB 以上で CGU 分割可能なプログラムは自動的に ThinLTO モードになるため（`src/driver.rs:6486-6506`）、小規模な単体プローブ（単一モジュール）と実アプリケーションでインライン展開結果が異なる（FP-B07。PR71 で記録された「同一処理がプログラムによって 4.40 命令と 15.7 命令に分かれる」現象もこれに起因する可能性がある【推定】） | スタイル比較ベンチマークの各グループを `--lto full`（単一モジュール相当）と `--lto thin` の双方で計測できるようにする | 実アプリケーション条件下での性能把握 |
| FP-N11 | アプリケーション規模ベンチマークの残差プロファイリング | 関数型 deflate は 1 サンプルあたり約 244 回・8.5 MB のヒープ確保を行うが（手続き型は 1 回未満）呼び出し元別の内訳が未集計であり、関数型 regex の残差 11.0 M 命令（35%）も関数別内訳が取られていない（PW06）【公開値】 | 呼び出し元サイト別の確保回数・確保サイズと関数別の実行命令数をプロファイリングして記録する | アプリ規模ベンチマークの次期改善対象の特定 |
| FP-N12 | 計測ツールチェーン（Clang／LLVM バージョン）の固定と比較基準 | Wave 7 公開値（Apple M3、Clang 23.1.7）と本調査（Apple M1 Max、Apple Clang 21.0.0）で同一バリアントの命令数比に差がある（`list-reduce/pipeline` が 2.10 vs 3.02、`list-map/map-fold` が 1.46 vs 2.19 など。PR67 でも LLVM 23 のみで `maybe-bind` が 1.45 → 1.85 に変化した記録がある）【公開値】 | 配布同梱ツールチェーンでの計測値を標準基準とし、Clang バージョン更新時にはスタイル比較ベンチマークを再取得してツールチェーン差を分離記録する | バージョン間比較の再現性確保 |
| FP-N13 | 融合後ループの SIMD 自動ベクトル化成否の機械検査 | 単独の整数 `Array.sum`・`min`・`max` が専用 SIMD カーネルに到達する検査（`tests/cpu_dispatch.rs`・`tests/cpu_kernels.mjs`）はあるが、融合後のインラインループ（`Array.map \|> Array.sum`・`max` 等）で SIMD ベクトル命令が生成されているかを自動確認する仕組みがスタイル比較ベンチマークにない（PR71 の未チェック項目）【コード確認】【公開値】 | スタイル比較ベンチマークの融合対象バリアントについて、生成機械語（逆アセンブル）内のホットループに SIMD ベクトル命令が含まれるかを検査・記録するオプションを追加する | FP-D19・FP-L01 等のベクトル化阻害の早期検出 |
| FP-N14 | パイプライン経由の関数呼び出しに対する `@no_alloc` 判定の不一致 | `@no_alloc` 関数内で `\f n -> n \|> f` が `E1031` で拒否される一方、同等の直接呼び出し `\f n -> f n` は受理される不整合が残っている（PR75 関連）【コード確認】 | パイプ演算子経由の関数値呼び出しと直接呼び出しのエフェクト・確保判定を一致させる | `@no_alloc` 検査の一貫性向上 |
| FP-N15 | 利用者ドキュメント（`tsuzuri-docs`）へのパフォーマンスガイド追記 | `tsuzuri-docs` に関数型スタイルで記述する際の性能上の注意点が集約されていない | コンパイラ側の改善が完了するまでの間、(1) 高階関数のコールバック引数には `own` を付ける（FP-A03）、(2) 配列・文字列の反復構築には `Vec`・`String.concat`・`String.join` を使う（FP-A01、A02）、(3) 速度計測には `tsuzuri run` や `-g` ではなく `tsuzuri build -O3` を使う（FP-B01、B02）の 3 点を案内する | コンパイラ改修前の回避策の周知 |

## 5. 進め方

### 5.1 実装順序の考え方

1. **計測基盤と診断機能の先行整備**: 1% 未満の差分を確実に検出する手順（FP-N04）および最適化不成立の理由を可視化するレポート機能（FP-N07、FP-N09）を最初に整備し、後続フェーズの効果測定とデグレ検知を確実にする。
2. **正当性修正・計算量悪化・スタックオーバーフローの解消**: 32 ビットターゲットのアラインメント正当性修正（FP-M02）、入力サイズに比例して性能差が拡大する項目、および完走しない項目（4.A）を最優先で修正する。100 倍以上の高速化が達成されるのはこの領域である。
3. **ビルド条件による最適化無効化の解消**: `--trap-info` や `-O0` での最適化無効化（4.B）は、`tsuzuri run` や `tsuzuri test` を日常的に実行するすべての利用者に影響し、後続フェーズの検証効率にも直結するため早期に着手する。
4. **コンパイラ横断機構の優先**: 標準ライブラリの個別関数を書き換える前に、単一の改修で多数のバリアントに波及するフロントエンド機構（関数値呼び出し・特殊化、ループ融合条件の緩和、`Seq` の脱仮想化、組み込み `List.map` の融合対応）を実装する。
5. **標準ライブラリ実装の並列バッチトレイン化**: 標準ライブラリ各関数の内部改善（4.H〜4.K）はモジュール単位でファイルが独立しているため、`std/List.tz`・`std/Array.tz`・`std/Vec.tz`・`std/Map.tz`・`std/Set.tz`・`std/HashMap.tz`・`std/HashSet.tz`・`std/String.tz`・`std/Utf8String.tz`・`std/Iter.tz`・`std/Seq.tz` をファイル非重複のレーンに分割し、バッチトレイン PR（AGENTS.md の G70）で並列に進行できる。
6. **微小改善の命令数・IR 差分検証**: 見込み効果が「微」および「小」の項目は、実行時間のばらつきに影響されない実行命令数と生成 IR／逆アセンブル差分で効果を検証する（§5.4）。

### 5.2 実装フェーズ

全改善案を次の 8 フェーズ（フェーズ 0〜7）に配置する。

| フェーズ | 内容 | 対象となる改善案 | 検証対象のバリアントと指標 |
| ---: | --- | --- | --- |
| 0 | 計測基盤と診断機能 | 4.N の全件 | 本調査のプローブ群をスタイル比較ベンチマークへ統合し、命令数・実行時間・ビルド条件別の比較列を記録する |
| 1 | 正当性修正・計算量改善・完走保証 | FP-M02、4.A の全件、FP-L06、FP-L11 | `--target wasm32` の全 CGU に `target datalayout` が出力されること。`push-append`・`format-fold`・`table/read-capture`・`fuse-prefix`・`fuse-pick` で要素数を 2 段階に変えても 1 要素（`fuse-pick` は 1 反復）あたりの時間・命令数が増加しないこと。`lists-owned/map-rec` および `list-scaling` の `ref-pattern` が要素数 1,000,000 で完走すること |
| 2 | ビルド条件間の性能差解消 | 4.B の全件、FP-C25 | 付録 B.3・B.4 の `--trap-info`・`-g`・`--lto thin` 列の命令数比が既定の `-O3` 列と同水準になること。`-O0` の実行時間比の幾何平均（現状 4.13）が低下すること |
| 3 | 関数値と状態の受け渡し | 4.C（FP-C13〜C20、FP-C25 を除く）、4.F、FP-D14 | `callback/*`・`table/*`・`hof-cps`・`hof/user-combinators`・`state/fold`・`state-result/*`・`stats/record-with`（現状の時間比は最大 13.00〜13.31）、および `benchmarks/handoff` の命令数 |
| 4 | ループ融合の拡張と `Iter` | 4.D（FP-D14、FP-D16、FP-D21〜D23 を除く）、FP-G07〜G14、FP-K01〜K04、FP-K11、FP-L01 | `fuse-*`・`flat`・`partition`・`pairwise`・`max`・`stats3`・`upper`・`split`・`build`・`take`（現状の時間比は最大 37.05〜39.74） |
| 5 | 標準ライブラリ関数の実装改善 | 4.H（FP-H03、FP-H04 を除く）、4.I、4.J、4.K（FP-K01〜K04、FP-K11 を除く） | `lists/*`・`list-map`・`list-reduce`・`count`・`distinct`・`sort`・`qsort`（現状の時間比は最大 19.99〜20.34）。既存プローブがない関数は個別マイクロベンチマークの命令数 |
| 6 | データ表現・再帰・アロケータ | FP-G01〜G06、4.E（FP-E17〜E22 を除く）、FP-H03、FP-H04、FP-L02、FP-L04、FP-L05、FP-L07〜L09 | `seq`・`range/seq-unfold`・`bst-*`・`reuse`・`sum-recursion/divide-conquer`・`push/cons-rev`・`lists-owned/map-acc-rev`（現状の時間比は最大 10.65〜10.70） |
| 7 | コード生成の細部改善 | FP-C13〜C20、FP-D16、FP-D21〜D23、FP-E17〜E22、FP-L10、4.M（FP-M02 を除く） | 実行命令数および生成 IR／逆アセンブルの差分 |

フェーズ 1 とフェーズ 2 は並行して進行できる。フェーズ 3 とフェーズ 4 はともにフロントエンドの中核パス（`src/llvm_simplify.rs`、`src/fusion_law.rs`、`src/call_specialization.rs`）を変更するため、同一ファイルを編集するチケットは単一レーンで順次進める。フェーズ 5 はフェーズ 4 の完了後に実施する（融合条件の拡張範囲が確定することで、`for` ループへの書き換えのみで自動的に融合される標準ライブラリ関数の範囲（FP-I04）が定まるためである）。

### 5.3 事前承認を要する項目

次の改善案は、既存プログラムのビルド時間・メモリ使用量・公開 API・警告診断のいずれかに影響を与えるため、`_features/GUIDE.md` の D-75・D-76 に従い、影響量を実測した上で承認を得てから本実装を進める。

| 項目 | トレードオフ・変更対象 | 該当する改善案 |
| --- | --- | --- |
| `-O0` で軽量簡約パスとループ融合を実行する | `-O0` のビルド時間（PR70 で簡約パス全体を有効化した計測では 1.208 倍に増加） | FP-B03 |
| `tsuzuri test` の既定最適化構成を変更する | テスト実行時のコンパイル時間 | FP-B03 |
| メインスレッドおよび `tzroutine` の予約スタックサイズを拡大する | 仮想アドレス空間の予約量（深い再帰で一度アクセスした物理ページはスレッド終了まで保持される） | FP-A04、FP-L11 |
| 解放済みの大サイズ領域をスレッドローカルで保持して再利用する | ピーク RSS（保持上限付き） | FP-L04 |
| `small` アロケータの対象サイズ上限を引き上げる | ピーク RSS | FP-L07 |
| `Vec` の初回確保容量を引き上げる | 少数要素のみを格納する `Vec` のメモリ使用量 | FP-L10 |
| 可変長ビルダのメモリ確保戦略を変更する | ピークメモリ使用量（PR71 D5 では入力長での一括確保案が見送られている） | FP-D15 |
| 32 バイト超の `Copy` レコードをインプレース更新規約の対象に含める | 他ベンチマークへの影響（PR64 で全型のしきい値を 32 バイトにした計測では deflate が +2.9% 悪化） | FP-F05 |
| ループ内アキュムレータを容量付きビルダへ昇格させる | ループ実行中の一時的な確保容量（出口では等倍に縮小。未変換時のコピー中 2 倍生存と比較したピーク RSS 実測値を提示） | FP-A01、FP-A02 |
| 標準ライブラリの公開 API を追加する | 公開 API 面（D-59・D-70 を遵守し、`tsuzuri-docs` を同一 PR で更新する） | FP-D12、FP-G05、FP-G14、FP-I25、FP-J01、FP-J10、FP-J15、FP-J16、FP-K15 |
| パフォーマンス警告を新規追加する | 既存コードに対する新規警告の出力 | FP-A01、FP-A02、FP-N08 |
| `--report fusion` 等の診断レポート項目を追加する | CLI レポート出力仕様 | FP-N07、FP-N09 |

### 5.4 微小な改善の検証基準と累積効果

- **対象件数**: 見込み効果を「微」または「微〜小」とした項目が 31 件、「小」とした項目が 21 件あり、すべて一覧に保持している。
- **検証指標**: 実行時間は同一条件の反復計測でも中央値で 1.27% 変動するため【実測】、1% 未満の改善を壁時計時間で判定することはできない。一方、実行命令数の試行間変動は中央値 0.11% に収まるため【実測】、0.5% 程度の削減でも再現性よく判定できる。命令数に現れない改善（キャッシュ局所性、分岐予測、SIMD ベクトル化）は生成 IR または逆アセンブル差分で確認する。
- **受け入れ基準**: 微小改善は、(1) 対象バリアントの実行命令数が独立 3 試行の範囲で減少すること、(2) 他バリアントおよび `benchmarks/algorithm` の命令数が増加しないこと、(3) バイナリサイズとビルド時間が悪化しないこと、の 3 条件を満たす場合に採用する。実行時間が記録の規約 4 上で「同等」と判定されることは不採用の理由としない。
- **累積効果**: 個々のプログラムには、その実行パス上に存在する改善項目が乗算で効く。ホットパス上で 0.5% の改善が 20 件積み重なれば約 10%（$1.005^{20} \approx 1.105$）、1% の改善が 70 件積み重なれば約 2 倍（$1.01^{70} \approx 2.007$）の高速化となる。4.M および 4.C・4.E の「微」項目は、関数呼び出し・クロージャ・共用体構築といった関数型コード全般に共通する基盤処理を対象としている。
- **性能デグレの防止**: 変更の前後でスタイル比較ベンチマーク（`benchmarks/styles` および追加プローブ）の命令数を比較記録し、命令数が増加したバリアントがあれば原因を特定してからマージする。共有 CI ランナーには速度しきい値を置かず（AGENTS.md）、同一開発マシン上での A/B 計測結果を `docs/benchmarks.md` の記録の規約に従って残す。

---

## 6. 過去の判断との関係

関数型スタイルと手続き型スタイルの性能差を縮小する取り組みは、これまで Wave 4（PW04）、Wave 6（PW06）、Wave 7（PW07）、Wave 8（PW08）、Wave 32（PW32）で段階的に実施されてきた。本章では、完了済みチケット（`_perfs/_completed/` および `_features/_completed/`）の記録と本書の改善案との対応関係を整理する（本章の数値は特記がない限り【公開値】である）。

### 6.1 実装済みの最適化機構

次の機構は現行の `main` に実装済みであり、本書はその適用後に残存している差を対象としている。

| チケット | 実装済みの機構 |
| --- | --- |
| PR55 | パイプラインおよび連続クロージャ呼び出しを全引数を渡す通常の呼び出しへ変換し、非エスケープのクロージャ環境をスタックに配置する |
| PR56、PR57 | `match` で束縛した 32 バイト超の `Copy` ペイロードを読み取り専用ビューで参照し、大型所有値のポインタ受け渡しと最終使用時の `{ s with ... }` インプレース更新を行う |
| PR58 | `PriorityQueue` 所有型 API の冗長な `Vec` 操作を除去し、`HashMap.try_insert` を追加する |
| PM21、PM29 | 再帰的共用体のセル再利用、標準 `Maybe`／`Result` コンピュテーション式の `match` への直接変換、定数長小バッファのスタック昇格を行う |
| PR62〜PR66 | 静的解放計画、所有値のスロット転送、大型所有値のインプレース更新規約、最終使用時のクロージャ消費呼び出し、`IO.run` の脱サンク直接実行を行う |
| PR67〜PR73 | 共用体タグ事実の伝播（`unreachable` と `llvm.assume`）、所有リスト `h :: t` のゼロコピー引き渡し、自己末尾再帰のループ変換、型付き AST 簡約パス、単一融合則によるループ融合、ラムダ・内部関数をまたぐ範囲情報伝播、コールバック特殊化予算と診断レポートを導入する |
| PR74、PR75、PR77、PR80、PR83、PR85、PR91、PR95 | `&&`・`\|\|` を含む自己末尾再帰の解放計画、関数値を右辺に持つパイプの分類、`xs = xs \|> Array.update_at i v` のインプレース更新、同一変数再代入時のコピー除去、`Iter.unfold` 環境複製の除去、解放・複製ヘルパの関数切り出し、融合解析上限の緩和、`while let h :: t = todo` のコピー除去を行う |
| PM30、PM34 | 単一使用の `[string]` プロデューサと `String.join` の単一バッファ直接出力融合、および純粋バッファの最終使用直後での早期解放を行う |
| GA59、GD04、GE12 | 相互末尾再帰の `musttail` 保証、および要素型の型クラスインスタンスの副作用を融合安全性判定へ反映する |

### 6.2 過去に採用を見送った設計案と本書の改善案の違い

本書の改善案のうち、過去のチケットで同一箇所に対する設計案が見送られている項目を下表に示す。本書の改善案では、当時の見送り理由となった技術的制約を回避する方式へ変更するか、トレードオフの再計測と事前承認を前提条件に据えている。

| 過去の判断 | 当時の見送り理由 | 本書の改善案 | 過去の案との違い |
| --- | --- | --- | --- |
| PR70 D8: `--trap-info` 指定時に展開後ノードの位置を呼び出し元位置へ上書きする | `LastUses` のキー（位置）が衝突し、ムーブがディープコピーへ退化する | FP-B01、FP-C25 | キーを「ソース位置と展開インスタンス ID」の組に拡張してキー衝突を解消した上で位置を引き継ぐ |
| PR70 Phase 4: 簡約パス全体を `-O0` で実行する | `-O0` ビルド時間が 1.208 倍（`tool.clang` が 1.578 倍）に増加する | FP-B03 | ラムダリテラルの即時適用と `Iter` アダプタ展開のみに限定した軽量版を計測する（要承認） |
| PR70 D11: `-O0` でも `@inline(always)`（`Iter` アダプタ等）のインライン展開を有効化する | 承認未取得のまま保留 | FP-B03 | 軽量簡約パスの承認項目と統合して計測・判断する |
| PR71 D5: `filter`・`choose` の出力バッファを入力長で一括確保する（6.99 → 6.04 命令/要素） | ピークメモリが入力長サイズまで増加し、WebAssembly の上限付きヒープで確保成否が変化する | FP-D15 | 純粋な条件関数では事前に一致要素数をカウントして正確な出力サイズのみを確保するため、ピークメモリが増加しない |
| PR71 D11、D2: `Iterator` にサイズ見積もりメソッドを追加し、`__step` を公開プロトコルにする | 公開プロトコルの変更を伴うため Phase 4 の承認事項として保留 | FP-G08、FP-G12 | FP-G08 は公開プロトコルを変えず標準アダプタ内部の長さ取得のみを追加する。`__step` の一般公開（FP-G12）は引き続き承認事項とする |
| PR71 手順 13（S8、D9、A31）: 組み込みの `List.map` を標準ライブラリ実装へ置き換える | 非 `Copy` 出力型で `Array.to_list` が使えず、`List.of_vec` 経路が 26.68 命令/要素と組み込み（7.29 命令/要素）より遅かったこと、および所有権検査規則（A31）が組み込みを前提としていることから組み込みを維持 | FP-H01、FP-H02 | 組み込み自体は置き換えず、先に非 `Copy` 対応の単一チャンク一括移動組み込み（FP-H02）を導入した上で、融合パスに組み込みのプロデューサ・コンシューマ規則を登録する |
| PR73: AST サイズで重み付けしたコールバック特殊化予算 | 先送り | FP-C12 | 同一の方針を引き継ぎ、上限到達関数の診断レポート（FP-N09）を先行整備してから導入する |
| PR64 D1: インプレース更新規約の引数・戻り値ペアを関数本体の解析から決定する | CGU 分割コンパイル、クロージャアダプタ、`dyn` ディスパッチではシグネチャの型のみから定まる規約が必要になる | FP-F04 | 呼び出し規約自体は型ベースのままとし、小規模な分解ヘルパ関数をスロット転送の前段でインライン展開する |
| PR64: インプレース更新規約のサイズしきい値を 32 バイトに引き下げる | deflate で +2.9%、dijkstra で +2.5% の命令数増加が発生した | FP-F05 | 解放不要な `Copy` 型のみに限定して A/B 計測を行う（要承認） |
| PR63 D12: 共用体全体を `memcpy` でスロット転送する | 32 バイト以下の値の生成コードが変化する（実験では `handoff` が 1 バイトあたり 1.0 命令減少） | FP-F09 | タグとペイロードを分離してスロット転送する |
| PR67 D8: `ref` 共用体に対する `match` を `switch` 命令へ変換する | 見送り | FP-E06 | ネストパターンとガード条件を含めた決定木生成として統合実装する |
| PM02: クロージャ記述子からの関数ポインタ読み出しに `!invariant.load` を付与する | メタデータ単独では機械語が変化せず取り下げ | FP-C15 | 借用クロージャのレジスタ値渡し化と組み合わせて再計測する |
| PR55 D1: パイプ演算子 `x \|> f a` を AST 上で `f a x` へ単純置換する | 左辺 `x` と部分適用引数 `a` の評価順序が逆転する | FP-E07、FP-F10 | 左辺を先に評価する評価順序が維持される形のみを対象とする |
| GA29 D2: 読み取りコールバック位置の型変数を値渡し型に単一化する | `let` 束縛したラムダが関数値キャプチャ用アダプタ経由になり、`pure def` の `E1029`、`@no_alloc` の `E1031`、ヒープ確保 0 回 → 最大 1,100 回のデグレが発生 | FP-C06、FP-C20 | コールバックの型自体は変更せず、ヒープ所有権を持たない `Copy` 要素（GA29 D8 の安全条件）に限りコード生成でアダプタを省略する |
| GA28: Mach-O で 1 MiB 以上の再確保を新規確保・コピー・解放へ置換する | macOS の libc がインプレース拡張した巨大領域を解放後も保持し続けるため | FP-A02、FP-L06 | GA28 のランタイム移動経路自体は変更せず、フロントエンドでループ内の文字列累積を容量倍増の文字列ビルダへ昇格して `@tz.realloc` 呼び出し回数を $O(\log N)$ 回に抑える |
| PM29 D4: ヒープ確保関数に LLVM の `willreturn` を付与しない | メモリ不足（OOM）トラップの意味論を維持するため | FP-L09 | `willreturn` は付与せず、ThinLTO・CGU 間のアロケータ宣言属性（`allockind`・`"alloc-family"`）を統一する |
| PR58 D1: `PriorityQueue` の所有型 API に `Copy` 制約を追加しない | 非 `Copy` 要素や `Drop` を持つ要素を格納できなくなるため | FP-K18 | 公開型に `Copy` 制約も新規内部プリミティブも追加せず、読み取り比較による最終位置決定と既存の `Array.replace_in` による 2 フェーズ移動を使用する |
| PR62 D3: ループ全体の不動点解析で解放状態を追跡する | 不採用（ループ先頭で生存状態が一致する経路の静的解決のみ実装済み） | FP-F11 | 一時値と早期 `return` 経路の解放状態を静的解放計画に追加する |
| PR69 D3: 型付き AST に専用のループノードを追加する | 新たな中間表現を追加しない方針（B-05）のため | FP-A04、FP-E01、FP-H03 | 新規 IR ノードは追加せず、`src/self_tail.rs` の自己末尾ループ変換計画（`Plan`）の規則として拡張する |
| PR72 D4: 標準ライブラリ関数のエントリに呼び出し元依存の範囲情報を付与する | 標準ライブラリユニットのコンパイル結果を利用者コードから独立させ、プリコンパイル済みオブジェクトを共有するため | FP-E13 | 標準ライブラリユニット自体は独立に保ち、利用者関数のエントリ範囲解析に上限関係（`i <= xs.length`）を追加する |
| PW07 完了時: `-O0` ビルド時間が +7.9% 増加（基準上限は +5%） | 例外承認待ちとして記録 | FP-B03 | `-O0` での軽量簡約を追加する場合はビルド時間への影響がさらに加わるため、実測値を提示して一括判断を仰ぐ |

### 6.3 共通制約に加えて遵守すべき過去の設計不変条件

§4.0 の共通条件に加え、過去のチケットで確立された次の制約を維持する。

- 静的検査の合否結果を変更しない。`pure def`（`E1029`）、`@no_alloc`（`E1031`）、`@no_copy` の判定結果が最適化レベルによって変化してはならない（GA29 D2 取り下げの根拠）。
- 組み込みの `List.map`・`List.mapr`・`List.foldr` は、所有権チェッカ上でコールバックを受け取る組み込みとして特別扱いされており、`E1013` の診断境界がテストで固定されている（A31）。
- 新しい言語構文や新しい所有権規則を導入しない（PW04・PW07 のスコープ制約）。
- メモリ不足（OOM）トラップおよび WebAssembly 上限付きヒープにおける確保成否の境界を変更しない（PM29 D4、PR71 D5）。
- `benchmarks/algorithm` の関数型実装（`tsuzuri_fp`）では `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・`return` を使用せず、特定ベンチマーク名に依存するアドホックな最適化を入れない（PW04）。

### 6.4 完了済みチケットにおける未チェックの受け入れ条件

ステータスが `done` の完了済みチケットのうち、未チェック（`- [ ]`）のまま記録されている受け入れ条件と本書の改善案との対応は次のとおりである。

| チケット | 未チェックの受け入れ条件 | 現状 | 対応する改善案 |
| --- | --- | --- | --- |
| PR64 | `benchmarks/handoff` の関数型命令数が手続き型の 1.5 倍以下になる | 2.30 倍【実測単発】（PW06 D11 で理由付き完了承認済み） | FP-F04 |
| PR64 | `find_at` のスタックフレームが 1,024 バイト未満になる | 1,264 バイト（PW06 D11 で完了承認済み） | FP-F04、FP-F09、FP-F13 |
| PR63 | `find_at` の `insertvalue` 命令数が 325 個以下になる | PR63 完了時 591 個（後続の PR64 で大型複合型の関数間値渡しが削減され最適化後 IR は 4,528 → 1,820 行へ減少） | FP-F04、FP-F09（小複合型の合流 `phi` 分解は FP-M01） |
| PR71 | `-O0` で `iter-chain` が手続き型の 3.0 倍以下になる | 命令数比 17.64〜17.65、時間比 47.00〜49.79【実測】 | FP-B03、FP-G13 |
| PR71 | 手順 13（`List` パイプラインの単一走査化） | 標準ライブラリ置換案を評価のうえ組み込み維持と判定。`list-reduce/pipeline` の命令数比 3.02【実測】 | FP-H02、FP-H01 |
| PW07 | `-O0` ビルド時間の増加が +5% 以内に収まる | +7.9% | FP-B03 の承認時に併せて判断する |

### 6.5 過去の公開記録と本調査の計測値の差異

Wave 7 完了時の公開記録（`docs/benchmarks.md`、Apple M3、Clang 23.1.7）と本調査の計測値（Apple M1 Max、Apple Clang 21.0.0）では、同一バリアントの命令数比に次の差異がある。

| バリアント | Wave 7 公開記録 | 本調査【実測】 |
| --- | ---: | ---: |
| `list-reduce/pipeline` | 2.10 | 3.02 |
| `list-map/map-fold` | 1.46 | 2.19 |
| `list-map/mapi-fold` | 5.33 | 6.75 |
| `scan/scan` | 1.09 | 1.29 |
| `filter-build/filter-map` | 1.10 | 1.17 |
| `state-builder/state-ce` | 1.00 | 1.14 |

この差異自体はコードのデグレではなく、主に Clang／LLVM のバージョン差（PR67 でも LLVM 23 と Apple Clang 21 で `maybe-bind` の比が 1.45 と 1.85 に分かれた記録がある）および自動 ThinLTO の適用有無（FP-B07。本調査でも `list-map/map-fold` は既定で 2.19、`--lto thin` で 3.58〜3.61 となる）に起因すると考えられる。前後比較を行う際は、使用する Clang バージョンと LTO モードを一致させる必要がある（FP-N10、FP-N12）。

---

## 付録 A. 計測条件

`docs/benchmarks.md` の「記録の規約」1・2 で求められる計測メタデータを記録する。

### A.1 コンパイラと計測環境

| 項目 | 値 |
| --- | --- |
| コンパイラ | `main` のコミット `cc81dddd5c56664b9be37de0ddccf6d921d97346` からビルドした `target/release/tsuzuri`（`git merge-base --is-ancestor` で `origin/main` に含まれることを確認済み） |
| バージョン | `tsuzuri 2026.12.30+stable.1` |
| SHA-256 | `7772f88a0f67148adb5d56464ba9e9da99e887fee593ecbdc8823ab1000c1796` |
| `tsuzuri toolchain info` の要約 | `distribution: none`、`TSUZURI_CLANG: path /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.5.3.3))`、`TSUZURI_DSYMUTIL: path /usr/bin/dsymutil (Apple LLVM version 21.0.0)` |
| Node.js | v26.15.1 |
| 計測マシン | Apple M1 Max（10 コア、メモリ 64 GB）、macOS 27.3（26C62）、`arm64` |
| 計測日 | 2026-12-30 |
| ビルドオプション | 既定は `tsuzuri build -O3 --cpu generic --no-kg`。プロファイル比較では `--trap-info`・`-g`・`--lto full`・`--lto thin` のいずれか 1 つを追加するか、`-O3` を `-O0` に変更した。解放回数の計測には `--allocator system` を追加したバイナリを使用した |

### A.2 計測ごとのサンプル数と生データ

アプリケーション規模の命令数と `benchmarks/handoff`（1 試行）を除き、すべての計測はバイナリのビルドからやり直す独立した 3 試行（`t1`〜`t3`）で実施した。生データはローカルの `target/perf/` 配下に保存されている（リポジトリ管理外）。「スクリプト」列で `benchmarks/` から始まらないファイル名は本調査用の計測スクリプトである（[fp-perf-100x-improvement-plan-probes.md](fp-perf-100x-improvement-plan-probes.md) 参照）。

| 計測内容 | スクリプト | 対象グループ | 1 試行あたりのサンプル数と代表値 | 生データ保存先（`target/perf/` 配下） |
| --- | --- | --- | --- | --- |
| 命令数（`-O3`・`-O0`）、解放回数、最大 RSS | `benchmarks/run-styles.mjs` | 既存 `benchmarks/styles` の 26 グループ | 9 サンプル、中央値 | `FP100-styles-t{1,2,3}/` |
| 命令数（`-O3`）、解放回数、最大 RSS | `run-gap.mjs` | 初回追加グループのうち 29 グループ | 3 サンプル、中央値 | `FP100-gap-t{1,2,3}/` |
| 命令数（`-O3`）、解放回数、最大 RSS | `profile-gap.mjs` | 追加グループのうち 14 グループ（`callback`・`table`・`state-result`・`reuse`・`pipe`・`fuse-*`） | 1 サンプル | `FP100-profile-t{1,2,3}/profile-plain.json` |
| 命令数（`--trap-info`、`-g`） | `profile-gap.mjs` | 既存 22 グループ＋追加グループ（再計測前） | 1 サンプル | 同ディレクトリの `profile-trapinfo.json`・`profile-debug.json` |
| 命令数（`-O0`） | `profile-gap.mjs` | 追加グループ（再計測前） | 1 サンプル | 同ディレクトリの `profile-O0.json` |
| 命令数（`--lto full`、`--lto thin`） | `profile-gap.mjs` | 既存 22 グループ＋追加グループ（再計測前） | 3 サンプル、中央値 | 同ディレクトリの `profile-ltofull.json`・`profile-ltothin.json` |
| `concat`・`format` の再計測（全 6 条件の命令数、解放回数、最大 RSS） | `profile-gap.mjs` | 2 グループ | 3 サンプル、中央値 | `FP100-strfix-t{1,2,3}/` |
| 比較基準を揃えた 5 グループの再計測（全 6 条件の命令数、解放回数、最大 RSS） | `profile-gap.mjs` | `hof`・`lists`・`lists-owned`・`state`・`state-inline` | 3 サンプル、中央値 | `FP100-revfix-t{1,2,3}/` |
| 実行時間（`-O3`・`-O0`、1 反復でのチェックサム照合付き） | `time-gap.mjs` | 既存 22 グループ＋追加 48 グループ（全 174 バリアント） | 3 サンプル、中央値（セットアップは 5 サンプル中央値） | `FP100-timemed-t{1,2,3}/` |
| アプリ規模の命令数、`benchmarks/handoff` | `benchmarks/run-handoff.mjs` | deflate・regex・dijkstra、handoff | 9 サンプル、中央値（1 試行） | `FP100-handoff/`、`FP100-handoff.txt` |
| 3 試行データの統合・判定 | `merge.mjs` | 全グループ | - | `FP100-merged.json` |

既存の 26 グループのうち、要素数スケーリングを測る `list-scaling` と特殊化予算を測る `budget-first`・`budget-last`・`budget-deep` の 4 グループは `benchmarks/run-styles.mjs` のみで計測した。追加グループの解放回数は試行 1 のみで計測した（`concat`・`format` の再計測は 3 試行。同一プログラム・同一入力に対する解放回数は決定的であり試行間で変化しない）。

1 試行 1 サンプルのプロファイル計測でも、独立 3 試行間の命令数のばらつきは極めて小さい。基準実装を含む 242 項目において、3 試行の最大値と最小値の差は中央値で 0.11%（188 項目が 0.5% 以下）であった。実行時間の 3 試行間の差は中央値で 1.27% である。命令数の試行間変動が大きかった例外は `push-append/imp-vec-push`（37%）と `fuse-pick/imp`（36%）の 2 件であり、いずれも基準実装側のカーネル総実行命令数が 100 万命令未満と小さく、プロセス起動および入力生成の試行間揺らぎ（約 10 万命令）の影響を相対的に強く受けたためである。そのため、この 2 つを分母とする `push-append/append-fold` と `fuse-pick/map-index` は命令数比の範囲が広くなっている。

### A.3 計測中のシステム負荷

計測中、同一マシン上で他のプロセスも並行して動作していた。各計測前後の 1 分間ロードアベレージは次のとおりである（「範囲」列は JSON 内の `load_start`・`load_end` の最小〜最大値）。

| 計測バッチ | 開始時 | 終了時 | 範囲 |
| --- | ---: | ---: | --- |
| `FP100-styles`（`uptime` 記録値） | 3.59 | 3.42 | - |
| `FP100-gap` | 3.03 | 3.99 | 3.03〜3.99 |
| `FP100-profile`（`plain`・`trapinfo`・`debug`・`O0`） | 3.97 | 3.55 | 3.11〜5.73 |
| `FP100-handoff` | 3.55 | 3.58 | - |
| `FP100-profile`（`ltofull`・`ltothin`） | 3.84 | 3.05 | 3.05〜3.90 |
| `FP100-strfix` | 3.05 | 3.58 | 2.88〜3.68 |
| `FP100-revfix`（比較基準修正 5 グループの全 6 条件） | 3.48 | 4.48 | 3.48〜5.27 |
| `FP100-timemed`（全グループの中央値実行時間、`-O3`・`-O0`） | 4.44 | 3.05 | 3.05〜4.91 |

実行命令数はバックグラウンド負荷の影響をほとんど受けない。実行時間は各試行 3 サンプルの中央値を採用し（`docs/benchmarks.md` 記録の規約 4）、独立 3 試行の範囲が基準の範囲と重なる場合は倍率を主張せず「同等」と判定している。

### A.4 比の算出と判定規則

- 比は同一試行内で関数型バリアントの計測値を基準実装の計測値で割って算出し、本文および表には 3 試行の比の最小値〜最大値を記載した。
- 関数型バリアントの 3 試行の計測値範囲（最小〜最大）と基準実装の 3 試行の計測値範囲が重なる場合は、倍率を記載せず「同等」と表記した（記録の規約 4）。
- 分布表（§2.1）および幾何平均の算出では、「同等」と判定されたバリアントを 1.0 とし、それ以外のバリアントは比の最小値と最大値の幾何平均（$\sqrt{\min \cdot \max}$）を代表値として使用した。
- すべてのバリアントと基準実装は同一入力から同一のチェックサムを出力し、境界検査等の安全検査条件も同一である。アルゴリズムやデータ構造自体が異なる比較（`Map` 対 `HashMap`、リスト対配列、ソート対ハッシュ集合など）は、その選択による性能差自体が調査対象であるため、表の「関数型の書き方」列にデータ構造・手法を明記している（記録の規約 7）。

### A.5 要素数に関する注記

- 各グループの要素数 N は付録 B.1・B.2 に示す。
- `-O0` の計測では、追加グループは要素数を `-O3` の 1/4 に縮小した。一方、既存 `benchmarks/styles` のグループは `-O0` 命令数を `-O3` と同一の要素数（1,000,000）で計測し、`-O0` 実行時間を 1/4 の要素数（250,000）で計測した。このため、`sum-recursion/nontail` は `-O0` の命令数計測（要素数 1,000,000）ではスタックオーバーフローでトラップし、`-O0` の実行時間計測（要素数 250,000）では完走している。
- `concat` と `format` の 2 グループは、初回の命令数計測（`run-gap.mjs`）では要素数 200,000、実行時間計測では要素数 100,000 で実行されていた。要素数 200,000 では `format` の基準実装の出力文字列が 1 MiB を超えて GA28 の毎回全体コピー領域に入ってしまい（FP-A02、FP-L06）、命令数計測と時間計測で異なる現象を測っていたため、両グループとも要素数 100,000 で全プロファイルの命令数を再計測し（`FP100-strfix-*`）、本文および付録 B には再計測後の値を使用している（要素数 200,000 での記録は `FP100-gap-t{1,2,3}/` に残しており、FP-A02 で引用した）。
- `lists-owned`（`map-rec`・`map-acc-rev`・`sum-rec`）は所有リスト `[|i64|]` を消費する再帰を測るため、基準 `imp-copy` と各バリアントの双方が反復ごとに同一の `List.copy xs` を実行する条件に揃えている（借用 `ref [|i64|]` を走査する `lists` グループとは分離した）。同様に、104 バイトの状態を `@inline(never)` 関数なしで直接更新する `fold-with` は、同じく関数呼び出しなしでフィールドを更新する基準 `imp-inline` と対にする `state-inline` グループへ分離した。また条件式が定数 `0` に畳み込まれていた旧 `hof/chosen` は集計から除外し、実行時条件で選択する `callback/chosen` に一本化した。
- `sort` グループの基準実装 `imp-sort-mut` は `Array.sort_by_mut` を呼び出している（`Vec.sort` や `Array.sort_mut`（FP-I15）は本プローブでは計測していない）。

### A.6 計測の制約と限界

- 計測は macOS `arm64` の 1 環境のみで実施しており、Linux・x86-64・Windows・WebAssembly の実測値は含まれない。特に x86-64 では 3 ワード（24 バイト）を超える複合型戻り値がメモリ経由となるため（FP-F06）、状態を値で返すパターンの比が `arm64` と異なる可能性がある。
- アプリケーション規模の命令数と `benchmarks/handoff` は 1 試行のみの計測であるため【実測単発】と区別して表記した。
- 計測バリアントは性能差が生じる境界ケースを意図的に収集したものであり、全体の分布や幾何平均は一般的な Tsuzuri プログラムの平均速度比を表すものではない。
- 標準ライブラリの個別関数（4.H〜4.K）のうち、今回のプローブで直接呼び出していない関数の改善見込みはソースコード精査に基づく【推定】である。

---

## 付録 B. 全バリアントの計測値

各数値は独立した 3 試行の最小値〜最大値である（丸めた桁で 3 試行が一致する場合は単一の値で記載する）。比の列における「基準」は手続き型の基準実装、「同等」は 3 試行の値の範囲が基準の範囲と重なるバリアントを表す（付録 A.4）。「-」は当該条件で未計測であることを示す。

### B.1 既定のビルド: 既存のスタイル比較ベンチマーク（`benchmarks/styles`）

`build -O3 --cpu generic --no-kg` での計測値である（N は要素数）。`list-scaling@N` は要素数増加に対して 1 要素あたりの命令数が線形（定数）に保たれることを確認するスケーリング計測であり、要素数 8,000〜32,000 の行はカーネル総命令数が小さくプロセス起動時の命令数変動（約 10 万命令）の影響を強く受けるため比を算出していない（範囲が基準と重なる行のみ「同等」と記載）。`list-scaling@N` および `budget-*` の実行時間は未計測である。

| グループ | バリアント | N | 命令/要素 | 命令数比 | 時間（ns/要素） | 時間比 | 解放/反復 | 最大 RSS（MiB） |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| reduce | `imp-for` | 1,000,000 | 7.00 | 基準 | 0.689〜0.708 | 基準 | 0 | 9.1 |
| reduce | `imp-foreach` | 1,000,000 | 7.00 | 同等 | 0.693〜0.703 | 同等 | 0 | 9.1 |
| reduce | `fold` | 1,000,000 | 7.00 | 同等 | 0.699〜0.706 | 同等 | 0 | 9.1 |
| reduce | `rec` | 1,000,000 | 7.00 | 同等 | 0.688〜0.703 | 同等 | 0 | 9.1 |
| reduce | `let-rec` | 1,000,000 | 7.00 | 同等 | 0.694〜0.706 | 同等 | 0 | 9.1 |
| reduce | `user-fold-rec` | 1,000,000 | 7.00 | 同等 | 0.687〜0.713 | 同等 | 0 | 9.1 |
| reduce | `user-fold-loop` | 1,000,000 | 7.00 | 同等 | 0.699〜0.706 | 同等 | 0 | 9.1 |
| reduce | `pipeline-fold` | 1,000,000 | 6.00 | 0.86 | 0.422〜0.426 | 0.60〜0.61 | 0 | 9.1 |
| reduce | `pipeline-sum` | 1,000,000 | 6.00 | 0.86 | 0.416〜0.429 | 0.60〜0.61 | 0 | 9.1 |
| reduce | `let-callbacks` | 1,000,000 | 6.00 | 0.86 | 0.420〜0.429 | 0.60〜0.61 | 0 | 9.1 |
| reduce | `compose` | 1,000,000 | 6.00 | 0.86 | 0.418〜0.427 | 0.60〜0.61 | 0 | 9.1 |
| reduce | `iter-slice-fold` | 1,000,000 | 7.00 | 同等 | 0.683〜0.709 | 同等 | 0 | 9.1 |
| reduce | `range-fold` | 1,000,000 | 7.00 | 同等 | 0.700〜0.704 | 同等 | 0 | 9.1 |
| reduce | `iter-chain` | 1,000,000 | 6.00 | 0.86 | 0.420〜0.432 | 0.61〜0.62 | 0 | 9.1 |
| reduce | `iter-slice-chain` | 1,000,000 | 6.00 | 0.86 | 0.415〜0.432 | 0.59〜0.61 | 0 | 9.1 |
| dot | `imp-dot` | 1,000,000 | 4.00 | 基準 | 0.334〜0.336 | 基準 | 0 | 16.7 |
| dot | `fold2` | 1,000,000 | 4.00 | 同等 | 0.335〜0.337 | 同等 | 0 | 16.7 |
| dot | `map2-sum` | 1,000,000 | 4.00 | 同等 | 0.333〜0.339 | 同等 | 0 | 16.7 |
| dot | `zip-fold` | 1,000,000 | 4.00 | 同等 | 0.335〜0.336 | 同等 | 0 | 16.7 |
| dot | `let-rec` | 1,000,000 | 4.00 | 同等 | 0.332〜0.338 | 同等 | 0 | 16.7 |
| build | `imp-build` | 1,000,000 | 8.30〜8.31 | 基準 | 0.775〜0.846 | 基準 | 1 | 24.4 |
| build | `mapi` | 1,000,000 | 10.80〜10.81 | 1.30 | 1.015〜1.113 | 1.31〜1.32 | 1 | 24.4 |
| build | `init` | 1,000,000 | 10.81 | 1.30 | 1.011〜1.121 | 1.30〜1.40 | 1 | 24.4 |
| build | `map-mapi` | 1,000,000 | 8.30 | 同等 | 0.769〜0.848 | 同等 | 1 | 24.4 |
| filter-build | `imp-filter` | 1,000,000 | 8.95〜8.96 | 基準 | 0.738〜0.790 | 基準 | 1 | 20.6 |
| filter-build | `filter-map` | 1,000,000 | 10.49〜10.50 | 1.17 | 0.982〜1.074 | 1.33〜1.37 | 3 | 23.8 |
| filter-build | `choose` | 1,000,000 | 10.49〜10.51 | 1.17 | 0.979〜1.088 | 1.28〜1.38 | 3 | 23.8 |
| scan | `imp-scan` | 1,000,000 | 6.43 | 基準 | 0.928〜1.011 | 基準 | 1 | 24.4 |
| scan | `scan` | 1,000,000 | 8.30〜8.31 | 1.29 | 0.920〜0.996 | 同等 | 1 | 24.4 |
| count | `imp-count` | 1,000,000 | 6.00〜6.01 | 基準 | 0.429〜0.445 | 基準 | 0 | 16.7 |
| count | `map-count` | 1,000,000 | 6.00 | 同等 | 0.429〜0.445 | 同等 | 0 | 16.7 |
| max | `imp-max` | 1,000,000 | 6.00〜6.01 | 基準 | 0.420〜0.440 | 基準 | 0 | 16.7 |
| max | `map-max` | 1,000,000 | 16.00〜16.01 | 2.67 | 1.615〜1.667 | 3.79〜3.84 | 0 | 16.7 |
| max | `map-fold-max` | 1,000,000 | 6.00 | 同等 | 0.421〜0.436 | 同等 | 0 | 16.7 |
| option-chain | `imp-opt` | 1,000,000 | 8.00 | 基準 | 0.956〜0.994 | 基準 | 0 | 9.1 |
| option-chain | `maybe-match` | 1,000,000 | 9.00 | 1.12 | 0.679〜0.704 | 0.70〜0.71 | 0 | 9.1 |
| option-chain | `maybe-bind` | 1,000,000 | 9.00 | 1.12〜1.13 | 0.519〜0.539 | 0.54 | 0 | 9.1 |
| option-chain | `maybe-ce` | 1,000,000 | 9.00 | 1.12〜1.13 | 0.520〜0.539 | 0.54 | 0 | 9.1 |
| option-chain | `user-bind` | 1,000,000 | 9.00 | 1.12〜1.13 | 0.524〜0.540 | 0.54〜0.55 | 0 | 9.1 |
| option-chain | `user-map-bind` | 1,000,000 | 9.00 | 1.12〜1.13 | 0.528〜0.541 | 0.54〜0.55 | 0 | 9.1 |
| closures | `imp-affine` | 1,000,000 | 4.00 | 基準 | 0.630〜0.645 | 基準 | 0 | 9.1 |
| closures | `capture` | 1,000,000 | 4.00 | 同等 | 0.629〜0.646 | 同等 | 0 | 9.1 |
| closures | `partial` | 1,000,000 | 4.00 | 同等 | 0.647〜0.654 | 1.00〜1.04 | 0 | 9.1 |
| closures | `returned` | 1,000,000 | 4.00 | 同等 | 0.641〜0.657 | 同等 | 0 | 9.1 |
| closures | `passed` | 1,000,000 | 4.00 | 同等 | 0.637〜0.644 | 同等 | 0 | 9.1 |
| closures | `record-fn` | 1,000,000 | 4.00〜4.01 | 同等 | 0.641〜0.644 | 同等 | 0 | 9.1 |
| closures | `compose` | 1,000,000 | 4.00 | 同等 | 0.635〜0.650 | 同等 | 0 | 9.1 |
| stats | `imp-stats` | 1,000,000 | 3.99〜4.01 | 基準 | 0.284〜0.330 | 基準 | 0 | 9.1 |
| stats | `record-literal` | 1,000,000 | 4.11〜4.18 | 1.03〜1.05 | 0.293〜0.306 | 同等 | 0 | 9.1 |
| stats | `record-with` | 1,000,000 | 9.99〜10.06 | 2.50〜2.52 | 0.836〜0.878 | 2.66〜2.95 | 0 | 9.1 |
| stats | `tuple` | 1,000,000 | 4.11〜4.15 | 1.03〜1.04 | 0.297〜0.301 | 同等 | 0 | 9.1 |
| wide | `imp-wide` | 1,000,000 | 14.00〜14.03 | 基準 | 0.761〜0.783 | 基準 | 0 | 9.1 |
| wide | `record-literal` | 1,000,000 | 14.00〜14.02 | 同等 | 0.757〜0.778 | 同等 | 0 | 9.1 |
| wide | `let-rec` | 1,000,000 | 6.25〜6.27 | 0.45 | 0.423〜0.438 | 0.55〜0.57 | 0 | 9.1 |
| sum-recursion | `imp-sum` | 1,000,000 | 1.00〜1.03 | 基準 | 0.100〜0.103 | 基準 | 0 | 9.1 |
| sum-recursion | `nontail` | 1,000,000 | 1.00〜1.02 | 同等 | 0.100〜0.103 | 同等 | 0 | 9.1 |
| sum-recursion | `divide-conquer` | 1,000,000 | 11.77〜11.80 | 11.49〜11.76 | 0.870〜0.888 | 8.59〜8.91 | 0 | 9.1 |
| machine | `imp-machine` | 1,000,000 | 12.02〜12.03 | 基準 | 0.932〜0.946 | 基準 | 0 | 9.1 |
| machine | `mutual-tail` | 1,000,000 | 10.02〜10.03 | 0.83 | 0.646〜0.654 | 0.69 | 0 | 9.1 |
| dispatch | `imp-dispatch` | 1,000,000 | 5.99〜6.01 | 基準 | 0.325〜0.333 | 基準 | 0 | 9.1 |
| dispatch | `rec` | 1,000,000 | 6.00〜6.02 | 同等 | 0.328〜0.332 | 同等 | 0 | 9.1 |
| list-reduce | `imp-list` | 1,000,000 | 7.00 | 基準 | 0.685〜0.706 | 基準 | 0 | 32.2 |
| list-reduce | `fold` | 1,000,000 | 7.00 | 同等 | 0.689〜0.698 | 同等 | 0 | 32.2 |
| list-reduce | `pipeline` | 1,000,000 | 21.16〜21.17 | 3.02 | 2.106〜2.280 | 3.07〜3.27 | 5 | 43.2 |
| bsearch | `imp-probe` | 1,000,000 | 213.58〜213.75 | 基準 | 33.550〜34.016 | 基準 | 0 | 32.2 |
| bsearch | `rec` | 1,000,000 | 234.55〜234.73 | 1.10 | 40.291〜40.825 | 1.20〜1.21 | 0 | 32.2 |
| class-generic | `imp-area` | 1,000,000 | 3.00〜3.01 | 基準 | 0.321〜0.326 | 基準 | 0 | 32.2 |
| class-generic | `class-foldr` | 1,000,000 | 3.00〜3.01 | 同等 | 0.322〜0.327 | 同等 | 0 | 32.2 |
| grid | `imp-grid` | 1,000,000 | 4.02 | 基準 | 0.326〜0.333 | 基準 | 0 | 32.2 |
| grid | `mapir-mapi-sum` | 1,000,000 | 4.02 | 1.00 | 0.324〜0.336 | 同等 | 0 | 32.2 |
| state-builder | `imp-state` | 1,000,000 | 7.00 | 基準 | 1.098〜1.130 | 基準 | 0 | 9.1 |
| state-builder | `direct` | 1,000,000 | 7.00 | 同等 | 0.956〜0.975 | 0.86〜0.87 | 0 | 9.1 |
| state-builder | `state-ce` | 1,000,000 | 8.00 | 1.14 | 0.951〜0.982 | 0.87 | 0 | 9.1 |
| option-builder | `imp-opt` | 1,000,000 | 8.00〜8.01 | 基準 | 0.979〜0.998 | 基準 | 0 | 9.1 |
| option-builder | `std-ce` | 1,000,000 | 9.00 | 1.12 | 0.535〜0.546 | 0.55 | 0 | 9.1 |
| option-builder | `user-ce` | 1,000,000 | 9.00 | 1.12 | 0.534〜0.541 | 0.54 | 0 | 9.1 |
| seq | `imp-sum` | 1,000,000 | 7.00 | 基準 | 0.708〜0.744 | 基準 | 0 | 9.1 |
| seq | `seq-map-filter` | 1,000,000 | 155.02〜155.04 | 22.14 | 7.243〜7.355 | 9.89〜10.24 | 3 | 9.1 |
| list-map | `imp-for` | 1,000,000 | 5.00 | 基準 | 0.385〜0.395 | 基準 | 0 | 9.0 |
| list-map | `map-fold` | 1,000,000 | 10.92〜10.93 | 2.19 | 1.188〜1.389 | 3.08〜3.52 | 1 | 16.7 |
| list-map | `mapi-fold` | 1,000,000 | 33.72〜33.73 | 6.75 | 3.383〜3.510 | 8.78〜9.00 | 262 | 24.7 |
| list-map | `fold` | 1,000,000 | 5.00 | 同等 | 0.379〜0.390 | 同等 | 0 | 9.0 |
| list-scaling@8000 | `imp-for` | 8,000 | 0.00〜0.54 | 基準 | - | - | 0 | 1.8 |
| list-scaling@8000 | `pattern` | 8,000 | 1.00〜12.91 | - | - | - | 0 | 1.8 |
| list-scaling@8000 | `tail` | 8,000 | 1.35〜18.17 | - | - | - | 0 | 1.8 |
| list-scaling@8000 | `ref-pattern` | 8,000 | 25.98〜37.38 | - | - | - | 0 | 2.0 |
| list-scaling@8000 | `fold` | 8,000 | 0.00 | 同等 | - | - | 0 | 1.8 |
| list-scaling@16000 | `imp-for` | 16,000 | 0.73〜5.47 | 基準 | - | - | 0 | 1.8 |
| list-scaling@16000 | `pattern` | 16,000 | 14.32〜15.91 | - | - | - | 0 | 1.8 |
| list-scaling@16000 | `tail` | 16,000 | 16.61〜17.62 | - | - | - | 0 | 1.8 |
| list-scaling@16000 | `ref-pattern` | 16,000 | 41.70〜47.14 | - | - | - | 0 | 2.3 |
| list-scaling@16000 | `fold` | 16,000 | 1.08〜1.85 | 同等 | - | - | 0 | 1.8 |
| list-scaling@32000 | `imp-for` | 32,000 | 0.00〜1.26 | 基準 | - | - | 0 | 1.9 |
| list-scaling@32000 | `pattern` | 32,000 | 12.08〜13.99 | - | - | - | 0 | 1.9 |
| list-scaling@32000 | `tail` | 32,000 | 14.51〜17.24 | - | - | - | 0 | 1.9 |
| list-scaling@32000 | `ref-pattern` | 32,000 | 39.58〜41.91 | - | - | - | 0 | 2.9 |
| list-scaling@32000 | `fold` | 32,000 | 0.97〜2.00 | 同等 | - | - | 0 | 1.9 |
| list-scaling@1000000 | `imp-for` | 1,000,000 | 1.13〜1.15 | 基準 | - | - | 0 | 9.3 |
| list-scaling@1000000 | `tail` | 1,000,000 | 16.95〜17.02 | 14.81〜14.99 | - | - | 0 | 9.3 |
| list-scaling@1000000 | `ref-pattern` | 1,000,000 | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | - | - | - | - |
| list-scaling@1000000 | `fold` | 1,000,000 | 1.10〜1.20 | 同等 | - | - | 0 | 9.3 |
| budget-first | `imp` | 100,000 | 5.99〜6.00 | 基準 | - | - | 0 | 2.2 |
| budget-first | `first` | 100,000 | 6.00 | 同等 | - | - | 0 | 2.2 |
| budget-last | `imp` | 100,000 | 8.00〜8.01 | 基準 | - | - | 0 | 2.2 |
| budget-last | `last` | 100,000 | 8.00〜8.01 | 同等 | - | - | 0 | 2.2 |
| budget-deep | `imp` | 1,000,000 | 7.91〜8.07 | 基準 | - | - | 0 | 9.1 |
| budget-deep | `last` | 1,000,000 | 7.92〜8.05 | 同等 | - | - | 0 | 9.1 |

### B.2 既定のビルド: 本調査で追加したグループ

列構成とビルド条件は B.1 と同一である。各計測プログラムのソースコードは [fp-perf-100x-improvement-plan-probes.md](fp-perf-100x-improvement-plan-probes.md) に収録している。

| グループ | バリアント | N | 命令/要素 | 命令数比 | 時間（ns/要素） | 時間比 | 解放/反復 | 最大 RSS（MiB） |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| hof | `imp` | 1,000,000 | 6.99〜7.02 | 基準 | 0.468〜0.473 | 基準 | 0 | 9.1 |
| hof | `partial2` | 1,000,000 | 7.00〜7.03 | 同等 | 0.460〜0.476 | 同等 | 0 | 9.1 |
| hof | `compose5` | 1,000,000 | 7.02〜7.04 | 1.00〜1.01 | 0.472〜0.482 | 同等 | 0 | 9.1 |
| hof | `flip` | 1,000,000 | 6.98〜7.03 | 同等 | 0.464〜0.478 | 同等 | 0 | 9.1 |
| hof | `twice` | 1,000,000 | 6.97〜7.05 | 同等 | 0.463〜0.475 | 同等 | 0 | 9.1 |
| hof | `levels` | 1,000,000 | 6.97〜7.03 | 同等 | 0.467〜0.478 | 同等 | 0 | 9.1 |
| hof | `record-passed` | 1,000,000 | 6.97〜7.03 | 同等 | 0.465〜0.477 | 同等 | 0 | 9.1 |
| hof | `user-combinators` | 1,000,000 | 16.82〜17.83 | 2.40〜2.55 | 1.985〜2.123 | 4.24〜4.49 | 2 | 24.4 |
| hof-cps | `imp` | 100,000 | 6.99〜7.11 | 基準 | 0.461〜0.466 | 基準 | 0 | 2.2 |
| hof-cps | `cps` | 100,000 | 72.61〜72.87 | 10.22〜10.39 | 5.067〜5.169 | 10.99〜11.08 | 100,000 | 5.3 |
| lists | `imp` | 1,000,000 | 4.97〜5.08 | 基準 | 0.380〜0.398 | 基準 | 0 | 9.1 |
| lists | `fold-back` | 1,000,000 | 71.29〜72.55 | 14.29〜14.54 | 7.700〜7.999 | 19.99〜20.34 | 4 | 20.4 |
| lists | `map-filter-sum` | 1,000,000 | 18.89〜19.38 | 3.80〜3.87 | 1.636〜1.643 | 4.12〜4.31 | 1 | 16.7 |
| lists | `choose-sum` | 1,000,000 | 40.11〜41.02 | 8.08〜8.20 | 4.281〜4.367 | 10.89〜11.26 | 265 | 31.2 |
| lists | `zip` | 1,000,000 | 36.63〜41.16 | 7.38〜8.18 | 5.218〜5.950 | 13.13〜15.65 | 4 | 39.7 |
| lists | `rev-fold` | 1,000,000 | 10.31〜10.93 | 2.08〜2.15 | 1.238〜1.252 | 3.15〜3.25 | 1 | 16.7 |
| lists | `indexed` | 1,000,000 | 32.30〜36.58 | 6.50〜7.20 | 4.954〜5.230 | 13.03〜13.30 | 3 | 39.6 |
| lists | `to-array` | 1,000,000 | 10.28〜10.83 | 2.07〜2.13 | 1.108〜1.154 | 2.88〜2.91 | 1 | 16.7 |
| lists | `item` | 1,000,000 | 18.94〜19.05 | 3.75〜3.81 | 0.863〜0.875 | 2.20〜2.27 | 0 | 9.1 |
| count | `imp-hash` | 1,000,000 | 164.08〜164.21 | 基準 | 10.013〜10.198 | 基準 | 2 | 9.1 |
| count | `map-change` | 1,000,000 | 146.90〜147.03 | 0.89〜0.90 | 8.878〜9.118 | 0.89 | 1 | 9.3 |
| count | `map-get-insert` | 1,000,000 | 259.00〜259.05 | 1.58 | 17.022〜17.390 | 1.68〜1.71 | 1 | 9.3 |
| count | `hash-fold` | 1,000,000 | 216.11〜216.15 | 1.32 | 13.436〜13.620 | 1.33〜1.34 | 2 | 9.1 |
| count | `count-by` | 1,000,000 | 101.61〜102.73 | 0.62〜0.63 | 10.057〜10.260 | 同等 | 18 | 20.5 |
| histogram | `imp-write` | 100,000 | 5.76〜5.95 | 基準 | 0.331〜0.336 | 基準 | 1 | 2.2 |
| histogram | `update-at` | 100,000 | 5.96〜6.29 | 1.00〜1.09 | 0.329〜0.336 | 同等 | 1 | 2.2 |
| distinct | `imp-hashset` | 1,000,000 | 108.50〜108.55 | 基準 | 10.227〜10.952 | 基準 | 2 | 11.6 |
| distinct | `set-fold` | 1,000,000 | 274.24〜274.26 | 2.53 | 54.888〜55.803 | 5.09〜5.37 | 193 | 10.1 |
| distinct | `distinct` | 1,000,000 | 96.76〜97.43 | 0.89〜0.90 | 16.965〜17.507 | 1.60〜1.66 | 18 | 20.9 |
| distinct | `sort-runs` | 1,000,000 | 229.15〜231.48 | 2.11〜2.13 | 15.963〜16.497 | 1.51〜1.56 | 3 | 32.0 |
| split | `imp-scan` | 200,000 | 61.12〜61.31 | 基準 | 4.240〜4.304 | 基準 | 0 | 7.2 |
| split | `split` | 200,000 | 72.97〜73.01 | 1.19 | 7.207〜7.359 | 1.70〜1.71 | 1 | 10.3 |
| split | `split-ranges` | 200,000 | 99.89〜100.04 | 1.63〜1.64 | 10.511〜10.709 | 2.48〜2.49 | 0 | 7.2 |
| upper | `imp-scan` | 200,000 | 13.94〜14.06 | 基準 | 1.066〜1.073 | 基準 | 0 | 7.2 |
| upper | `chars-count` | 200,000 | 42.85〜42.86 | 3.05〜3.07 | 2.171〜2.221 | 2.04〜2.07 | 0 | 7.2 |
| upper | `chars-filter` | 200,000 | 79.11〜79.33 | 5.64〜5.69 | 7.425〜7.504 | 6.95〜7.00 | 2 | 10.0 |
| upper | `iter-chars` | 200,000 | 61.18〜61.28 | 4.36〜4.39 | 2.750〜2.759 | 2.57〜2.59 | 0 | 7.2 |
| concat | `imp-append` | 100,000 | 478.54〜478.75 | 基準 | 28.306〜28.977 | 基準 | 1 | 5.9 |
| concat | `fold-concat` | 100,000 | 478.51〜478.59 | 同等 | 28.294〜29.318 | 同等 | 1 | 5.9 |
| concat | `concat` | 100,000 | 59.90〜60.03 | 0.13 | 6.012〜6.167 | 0.21 | 1 | 4.8 |
| format | `imp-append` | 100,000 | 1,037 | 基準 | 49.995〜51.316 | 基準 | 1 | 6.0 |
| format | `format-join` | 100,000 | 89.61〜89.79 | 0.09 | 4.764〜4.807 | 0.09〜0.10 | 2 | 5.5 |
| format-fold | `imp-append` | 20,000 | 1,036〜1,040 | 基準 | 51.535〜52.313 | 基準 | 1 | 3.2 |
| format-fold | `format-fold` | 20,000 | 28,445〜28,451 | 27.36〜27.47 | 5,938.808〜6,235.839 | 114〜119 | 19,997 | 3.7 |
| bst-sum | `imp-arena` | 200,000 | 239.59〜239.86 | 基準 | 61.559〜62.787 | 基準 | 3 | 7.6 |
| bst-sum | `insert-sum` | 200,000 | 507.01〜507.74 | 2.12 | 131.645〜150.116 | 2.14〜2.39 | 200,000 | 9.2 |
| bst-map | `imp-arena` | 200,000 | 240.96〜241.22 | 基準 | 62.379〜64.442 | 基準 | 3 | 7.6 |
| bst-map | `insert-map-sum` | 200,000 | 530.41〜530.84 | 2.20 | 137.152〜145.413 | 2.20〜2.26 | 200,000 | 9.2 |
| bst-height | `imp-arena` | 200,000 | 258.38〜258.64 | 基準 | 63.268〜64.528 | 基準 | 4 | 9.1 |
| bst-height | `insert-height` | 200,000 | 512.68〜512.85 | 1.98 | 115.622〜138.782 | 1.83〜2.15 | 200,000 | 9.2 |
| range | `imp` | 1,000,000 | 7.00〜7.01 | 基準 | 0.624〜0.634 | 基準 | 0 | 9.1 |
| range | `iter-range` | 1,000,000 | 1.99〜2.01 | 0.28〜0.29 | 0.157〜0.159 | 0.25 | 0 | 9.1 |
| range | `iter-unfold` | 1,000,000 | 30.00〜30.01 | 4.28〜4.29 | 2.359〜2.396 | 3.77〜3.81 | 0 | 9.1 |
| range | `seq-unfold` | 1,000,000 | 143.02〜143.04 | 20.39〜20.44 | 6.681〜6.745 | 10.65〜10.70 | 3 | 9.1 |
| range | `iter-step` | 1,000,000 | 7.48〜7.51 | 1.07 | 0.784〜0.785 | 1.24〜1.26 | 0 | 9.1 |
| take | `imp` | 1,000,000 | 6.49〜6.50 | 基準 | 0.422〜0.433 | 基準 | 0 | 9.1 |
| take | `iter-enum-take` | 1,000,000 | 10.00 | 1.54 | 0.470〜0.476 | 1.10〜1.12 | 0 | 9.1 |
| take | `iter-zip` | 1,000,000 | 9.99〜10.02 | 1.54 | 0.473〜0.476 | 1.10〜1.12 | 0 | 9.1 |
| take | `array-take` | 1,000,000 | 11.84〜11.86 | 1.82〜1.83 | 1.120〜1.141 | 2.63〜2.70 | 1 | 12.9 |
| find | `imp` | 1,000,000 | 7.00〜7.01 | 基準 | 0.440〜0.442 | 基準 | 0 | 9.1 |
| find | `map-find` | 1,000,000 | 27.60〜27.63 | 3.94 | 2.559〜2.631 | 5.82〜5.96 | 1 | 16.7 |
| find | `iter-any` | 1,000,000 | 4.99〜5.02 | 0.71〜0.72 | 0.318〜0.323 | 0.72〜0.73 | 0 | 9.1 |
| find | `map-exists` | 1,000,000 | 6.00〜6.02 | 0.86 | 0.353〜0.360 | 0.80〜0.82 | 0 | 9.1 |
| move | `imp` | 1,000,000 | 21.41〜23.08 | 基準 | 2.887〜3.043 | 基準 | 1 | 47.2 |
| move | `with` | 1,000,000 | 18.89〜19.89 | 0.86〜0.88 | 2.295〜2.375 | 0.76〜0.80 | 1 | 47.2 |
| move | `two-maps` | 1,000,000 | 20.86〜21.87 | 同等 | 2.339〜2.614 | 0.80〜0.87 | 1 | 47.2 |
| move | `owned` | 1,000,000 | 35.28〜39.57 | 1.65〜1.71 | 4.884〜5.155 | 1.66〜1.71 | 2 | 70.1 |
| weighted | `imp` | 1,000,000 | 4.06〜4.09 | 基準 | 0.394〜0.408 | 基準 | 0 | 24.3 |
| weighted | `filter-map-sum` | 1,000,000 | 4.05〜4.06 | 同等 | 0.397〜0.411 | 同等 | 0 | 24.3 |
| weighted | `tuples` | 1,000,000 | 7.36〜7.37 | 1.80〜1.81 | 0.649〜0.655 | 1.60〜1.65 | 0 | 24.3 |
| weighted | `sum-by` | 1,000,000 | 5.54〜5.57 | 1.36〜1.37 | 0.404〜0.426 | 同等 | 0 | 24.3 |
| partition | `imp` | 1,000,000 | 4.37〜4.40 | 基準 | 0.408〜0.432 | 基準 | 0 | 24.3 |
| partition | `partition` | 1,000,000 | 40.93〜46.24 | 9.31〜10.56 | 6.521〜6.846 | 15.83〜16.51 | 8 | 53.1 |
| pairwise | `imp` | 1,000,000 | 4.88 | 基準 | 0.402〜0.420 | 基準 | 0 | 24.3 |
| pairwise | `pairwise` | 1,000,000 | 37.15〜41.43 | 7.61〜8.49 | 5.303〜6.723 | 12.62〜16.71 | 1 | 70.1 |
| pairwise | `windowed` | 1,000,000 | 81.75〜84.60 | 16.76〜17.34 | 9.404〜9.818 | 23.31〜23.60 | 1,000,000 | 85.7 |
| flat | `imp` | 1,000,000 | 2.25〜2.28 | 基準 | 0.392〜0.416 | 基準 | 0 | 24.3 |
| flat | `collect` | 1,000,000 | 121.94〜129.32 | 53.73〜56.84 | 15.413〜15.563 | 37.05〜39.74 | 1,000,006 | 74.5 |
| sort | `imp-sort-mut` | 200,000 | 368.65〜368.84 | 基準 | 32.008〜32.860 | 基準 | 4 | 15.2 |
| sort | `sort-by` | 200,000 | 353.81〜353.99 | 0.96 | 24.221〜24.936 | 0.74〜0.78 | 4 | 15.2 |
| sort | `sort-with` | 200,000 | 307.36〜307.41 | 0.83 | 22.752〜24.052 | 0.69〜0.75 | 2 | 15.2 |
| rev-append | `imp` | 1,000,000 | 5.49〜5.50 | 基準 | 0.408〜0.424 | 基準 | 0 | 24.3 |
| rev-append | `rev-append` | 1,000,000 | 29.33〜32.96 | 5.34〜6.00 | 4.403〜4.749 | 10.48〜11.63 | 2 | 93.0 |
| stats3 | `imp-one-pass` | 1,000,000 | 2.99〜3.00 | 基準 | 0.209〜0.212 | 基準 | 0 | 16.8 |
| stats3 | `three-passes` | 1,000,000 | 6.89〜6.91 | 2.30〜2.31 | 0.561〜0.568 | 2.67〜2.68 | 0 | 16.8 |
| stats3 | `three-folds` | 1,000,000 | 3.98〜4.00 | 1.33 | 0.444〜0.445 | 2.09〜2.13 | 0 | 16.8 |
| fsum | `imp` | 1,000,000 | 3.00〜3.01 | 基準 | 0.952〜0.963 | 基準 | 0 | 16.8 |
| fsum | `map-sum` | 1,000,000 | 3.00〜3.01 | 同等 | 0.950〜0.971 | 同等 | 0 | 16.8 |
| fsum | `fold` | 1,000,000 | 3.00〜3.05 | 同等 | 0.948〜0.969 | 同等 | 0 | 16.8 |
| fdot | `imp` | 1,000,000 | 2.50〜2.53 | 基準 | 0.952〜0.969 | 基準 | 0 | 16.8 |
| fdot | `map2-sum` | 1,000,000 | 2.51〜2.54 | 同等 | 0.952〜0.969 | 同等 | 0 | 16.8 |
| result | `imp` | 1,000,000 | 8.86〜8.89 | 基準 | 0.550〜0.554 | 基準 | 0 | 16.8 |
| result | `bind` | 1,000,000 | 8.87〜8.88 | 同等 | 0.516〜0.533 | 0.94〜0.96 | 0 | 16.8 |
| result | `ce` | 1,000,000 | 8.87 | 同等 | 0.519〜0.531 | 0.94〜0.96 | 0 | 16.8 |
| result | `array` | 1,000,000 | 10.81 | 1.22 | 0.649〜0.657 | 1.17〜1.19 | 0 | 16.8 |
| push | `imp-vec-push` | 1,000,000 | 10.60〜10.68 | 基準 | 1.062〜1.099 | 基準 | 3 | 23.8 |
| push | `push-owned` | 1,000,000 | 10.61〜10.67 | 同等 | 1.060〜1.095 | 同等 | 3 | 23.8 |
| push | `cons-rev` | 1,000,000 | 17.91〜18.38 | 1.69〜1.72 | 1.810〜1.832 | 1.67〜1.72 | 141 | 28.5 |
| push-append | `imp-vec-push` | 20,000 | 12.78〜17.57 | 基準 | 1.156〜1.234 | 基準 | 1 | 2.1 |
| push-append | `append-fold` | 20,000 | 12,255〜12,261 | 698〜959 | 2,353.101〜2,470.037 | 1,907〜2,137 | 10,000 | 3.3 |
| qsort | `imp-in-place` | 200,000 | 301.37〜301.65 | 基準 | 51.843〜52.637 | 基準 | 1 | 6.1 |
| qsort | `filter-append` | 200,000 | 1,154〜1,155 | 3.83 | 144.507〜150.917 | 2.79〜2.89 | 806,182 | 18.4 |
| callback | `imp` | 1,000,000 | 5.95〜5.97 | 基準 | 0.463〜0.473 | 基準 | 0 | 9.1 |
| callback | `own-callback` | 1,000,000 | 5.96〜5.98 | 同等 | 0.464〜0.473 | 同等 | 0 | 9.1 |
| callback | `read-callback` | 1,000,000 | 5.96〜5.97 | 同等 | 0.462〜0.471 | 同等 | 0 | 9.1 |
| callback | `read-nocapture` | 1,000,000 | 6.95〜6.97 | 1.17 | 0.466〜0.478 | 同等 | 0 | 9.1 |
| callback | `param-direct` | 1,000,000 | 88.97〜89.08 | 14.91〜14.97 | 6.090〜6.160 | 13.00〜13.31 | 1,000,000 | 9.1 |
| callback | `param-wrapped` | 1,000,000 | 56.00〜56.03 | 9.38〜9.41 | 5.813〜5.912 | 12.46〜12.57 | 0 | 9.1 |
| callback | `chosen` | 1,000,000 | 12.96 | 2.17〜2.18 | 0.943〜0.961 | 2.03〜2.04 | 0 | 9.1 |
| callback | `strategy` | 1,000,000 | 19.96〜19.97 | 3.34〜3.35 | 1.569〜1.590 | 3.36〜3.40 | 0 | 9.1 |
| table | `imp` | 100,000 | 5.01〜5.13 | 基準 | 0.242〜0.245 | 基準 | 0 | 2.2 |
| table | `fold-capture` | 100,000 | 5.00〜5.09 | 同等 | 0.242〜0.245 | 同等 | 0 | 2.3 |
| table | `own-capture` | 100,000 | 5.01〜5.09 | 同等 | 0.242〜0.244 | 同等 | 0 | 2.3 |
| table | `read-capture` | 100,000 | 20,930〜20,932 | 4,079〜4,178 | 3,224.293〜3,518.372 | 13,173〜14,470 | 100,000 | 2.3 |
| table | `let-capture` | 100,000 | 5.21〜5.23 | 1.02〜1.04 | 0.269〜0.275 | 1.10〜1.13 | 1 | 2.3 |
| state | `imp-ref-mut` | 1,000,000 | 8.99〜9.00 | 基準 | 2.091〜2.155 | 基準 | 0 | 9.1 |
| state | `fold` | 1,000,000 | 23.01〜23.07 | 2.56〜2.57 | 3.977〜4.062 | 1.88〜1.90 | 0 | 9.1 |
| state | `loop` | 1,000,000 | 8.99〜9.06 | 同等 | 2.102〜2.156 | 同等 | 0 | 9.1 |
| state | `rec` | 1,000,000 | 8.99〜9.03 | 同等 | 2.093〜2.145 | 同等 | 0 | 9.1 |
| state-result | `imp-ref-mut` | 1,000,000 | 15.02〜15.05 | 基準 | 2.047〜2.092 | 基準 | 0 | 9.1 |
| state-result | `result-rec` | 1,000,000 | 57.02〜57.05 | 3.79〜3.80 | 6.220〜6.525 | 3.03〜3.12 | 0 | 9.1 |
| state-result | `result-fold` | 1,000,000 | 57.02〜57.05 | 3.79〜3.80 | 6.106〜6.127 | 2.93〜2.99 | 0 | 9.1 |
| state-result | `maybe-rec` | 1,000,000 | 50.03〜50.04 | 3.33 | 4.667〜4.789 | 2.24〜2.34 | 0 | 9.1 |
| reuse | `direct` | 200,000 | 508.38〜508.60 | 基準 | 123.819〜138.426 | 基準 | 200,000 | 9.2 |
| reuse | `guard` | 200,000 | 1,545〜1,546 | 3.04 | 194.102〜212.575 | 1.40〜1.72 | 4,141,858 | 9.2 |
| reuse | `helper` | 200,000 | 1,326〜1,327 | 2.61 | 188.273〜201.175 | 1.38〜1.55 | 4,141,858 | 9.1 |
| pipe | `imp` | 1,000,000 | 1.00〜1.01 | 基準 | 0.099〜0.101 | 基準 | 0 | 9.1 |
| pipe | `direct-tail` | 1,000,000 | 1.00〜1.02 | 同等 | 0.101 | 同等 | 0 | 9.1 |
| pipe | `pipe-tail` | 1,000,000 | 1.01 | 同等 | 0.098〜0.102 | 同等 | 0 | 9.1 |
| fuse-table | `imp` | 1,000,000 | 6.97 | 基準 | 0.408〜0.419 | 基準 | 0 | 9.1 |
| fuse-table | `map-fold-table` | 1,000,000 | 15.76〜15.78 | 2.26 | 1.324〜1.389 | 3.25〜3.31 | 1 | 16.7 |
| fuse-for | `imp` | 1,000,000 | 4.99〜5.00 | 基準 | 0.385〜0.389 | 基準 | 0 | 9.1 |
| fuse-for | `for-call` | 1,000,000 | 11.80〜11.85 | 2.36〜2.37 | 1.195〜1.244 | 3.10〜3.20 | 1 | 16.7 |
| fuse-for | `acc-first` | 1,000,000 | 11.78〜11.85 | 2.36〜2.37 | 1.224〜1.260 | 3.16〜3.25 | 1 | 16.8 |
| fuse-for | `let-first` | 1,000,000 | 4.99〜5.01 | 同等 | 0.384〜0.389 | 同等 | 0 | 9.1 |
| fuse-len | `imp` | 1,000,000 | 1.75〜1.76 | 基準 | 0.113〜0.114 | 基準 | 0 | 9.1 |
| fuse-len | `filter-len` | 1,000,000 | 9.53〜9.55 | 5.43〜5.45 | 0.952〜1.026 | 8.40〜9.04 | 3 | 16.2 |
| fuse-len | `count` | 1,000,000 | 1.75〜1.87 | 同等 | 0.112〜0.115 | 同等 | 0 | 9.1 |
| fuse-len | `iter-count` | 1,000,000 | 22.01 | 12.54〜12.56 | 1.572〜1.598 | 13.87〜14.11 | 0 | 9.1 |
| fuse-array | `imp-vec-push` | 1,000,000 | 12.16〜12.19 | 基準 | 1.243〜1.304 | 基準 | 3 | 16.2 |
| fuse-array | `map-filter` | 1,000,000 | 20.00〜20.01 | 1.64 | 2.289〜2.382 | 1.82〜1.84 | 4 | 23.9 |
| fuse-array | `filter-map` | 1,000,000 | 12.17〜12.20 | 同等 | 1.283〜1.308 | 同等 | 3 | 16.2 |
| fuse-three | `imp` | 1,000,000 | 10.43〜10.46 | 基準 | 1.025〜1.070 | 基準 | 1 | 16.8 |
| fuse-three | `three-maps` | 1,000,000 | 14.62〜14.64 | 1.40 | 1.811〜1.920 | 1.73〜1.83 | 2 | 24.4 |
| fuse-init | `imp` | 1,000,000 | 5.00〜5.01 | 基準 | 0.331〜0.333 | 基準 | 0 | 9.1 |
| fuse-init | `init-sum` | 1,000,000 | 8.42〜8.47 | 1.68〜1.69 | 0.800〜0.876 | 2.42〜2.64 | 1 | 16.8 |
| fuse-init | `new-sum` | 1,000,000 | 4.99〜5.00 | 同等 | 0.325〜0.329 | 0.98〜0.99 | 0 | 9.1 |
| fuse-prefix | `imp` | 10,000 | 7.25〜7.49 | 基準 | 0.518〜0.525 | 基準 | 0 | 1.5 |
| fuse-prefix | `map-take` | 10,000 | 13,645〜13,651 | 1,823〜1,883 | 1,576.353〜1,636.547 | 3,043〜3,160 | 2 | 1.6 |
| fuse-prefix | `take-map` | 10,000 | 16.72〜16.95 | 2.26〜2.31 | 1.564〜1.586 | 2.99〜3.06 | 1 | 1.5 |
| fuse-prefix | `iter-take` | 10,000 | 6.20〜6.44 | 0.86 | 0.425〜0.428 | 0.82 | 0 | 1.5 |
| fuse-pick | `imp` | 10,000 | 5.89〜8.01 | 基準 | 1.186〜1.205 | 基準 | 0 | 1.5 |
| fuse-pick | `map-index` | 10,000 | 88,760〜88,790 | 11,087〜15,075 | 10,025.667〜10,521.259 | 8,317〜8,874 | 1 | 1.6 |
| fuse-build | `imp` | 1,000,000 | 8.47〜8.50 | 基準 | 0.961〜0.977 | 基準 | 1 | 16.7 |
| fuse-build | `iter-to-array` | 1,000,000 | 26.41〜26.45 | 3.11〜3.12 | 2.373〜2.539 | 2.46〜2.64 | 4 | 20.4 |
| fuse-build | `map` | 1,000,000 | 10.92〜10.93 | 1.29 | 1.173〜1.260 | 1.22〜1.31 | 1 | 16.8 |
| lists-owned | `imp-copy` | 1,000,000 | 10.30〜10.78 | 基準 | 1.067〜1.124 | 基準 | 1 | 16.7 |
| lists-owned | `map-rec` | 1,000,000 | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | - | - |
| lists-owned | `map-acc-rev` | 1,000,000 | 42.82〜42.95 | 3.98〜4.16 | 3.442〜3.711 | 3.23〜3.32 | 263 | 24.7 |
| lists-owned | `sum-rec` | 1,000,000 | 21.76〜21.85 | 2.02〜2.12 | 1.464〜1.548 | 1.37〜1.38 | 1 | 16.7 |
| state-inline | `imp-inline` | 1,000,000 | 0.99〜1.01 | 基準 | 0.097〜0.103 | 基準 | 0 | 9.1 |
| state-inline | `fold-with` | 1,000,000 | 0.99〜1.01 | 同等 | 0.099〜0.102 | 同等 | 0 | 9.1 |

### B.3 ビルド条件ごとの比: 既存のスタイル比較ベンチマーク

各列は、当該条件でビルドしたバリアントの計測値を、同一条件でビルドした基準実装の計測値で割った比である（「`-O0` の時間比」列以外はすべて実行命令数の比）。

| グループ | バリアント | 既定 | `--lto full` | `--lto thin` | `--trap-info` | `-g` | `-O0` | `-O0` の時間比 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| reduce | `imp-for` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| reduce | `imp-foreach` | 同等 | 同等 | 同等 | 同等 | 1.00 | 1.04 | 同等 |
| reduce | `fold` | 同等 | 同等 | 同等 | 同等 | 同等 | 1.92 | 1.46〜1.48 |
| reduce | `rec` | 同等 | 同等 | 同等 | 1.00 | 同等 | 0.88〜0.89 | 0.55〜0.56 |
| reduce | `let-rec` | 同等 | 同等 | 同等 | 同等 | 同等 | 1.04 | 0.76〜0.77 |
| reduce | `user-fold-rec` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.50 | 1.38〜1.39 |
| reduce | `user-fold-loop` | 同等 | 同等 | 同等 | 1.00 | 同等 | 1.88〜1.89 | 1.47〜1.49 |
| reduce | `pipeline-fold` | 0.86 | 0.86 | 0.86 | 2.20〜2.21 | 2.21 | 6.39 | 5.30〜5.66 |
| reduce | `pipeline-sum` | 0.86 | 0.86 | 0.86 | 2.21〜2.22 | 2.22 | 5.82 | 4.97〜5.15 |
| reduce | `let-callbacks` | 0.86 | 0.86 | 0.86 | 2.20〜2.21 | 2.49 | 7.70 | 5.36〜5.57 |
| reduce | `compose` | 0.86 | 0.86 | 0.86 | 2.20〜2.21 | 2.92〜2.93 | 8.74 | 5.89〜5.92 |
| reduce | `iter-slice-fold` | 同等 | 同等 | 同等 | 1.00 | 同等 | 7.32 | 18.91〜19.07 |
| reduce | `range-fold` | 同等 | 同等 | 同等 | 1.00 | 同等 | 8.16〜8.17 | 18.79〜19.44 |
| reduce | `iter-chain` | 0.86 | 0.86 | 0.86 | 0.85〜0.86 | 0.86 | 17.64〜17.65 | 47.00〜49.79 |
| reduce | `iter-slice-chain` | 0.86 | 0.86 | 0.86 | 0.85〜0.86 | 0.86 | 12.21〜12.22 | 35.33〜36.48 |
| dot | `imp-dot` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| dot | `fold2` | 同等 | 同等 | 同等 | 1.00 | 同等 | 1.64 | 同等 |
| dot | `map2-sum` | 同等 | 0.99〜1.00 | 同等 | 2.62 | 2.62 | 3.68〜3.70 | 2.49〜2.57 |
| dot | `zip-fold` | 同等 | 0.99〜1.00 | 同等 | 3.28〜3.29 | 3.29〜3.31 | 2.58〜2.63 | 2.09〜2.14 |
| dot | `let-rec` | 同等 | 同等 | 同等 | 同等 | 同等 | 0.88 | 0.35 |
| build | `imp-build` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| build | `mapi` | 1.30 | 1.30 | 1.30 | 1.30〜1.31 | 1.30〜1.31 | 2.07〜2.08 | 2.12〜2.18 |
| build | `init` | 1.30 | 1.29〜1.30 | 1.30 | 1.30 | 1.30 | 0.79 | 0.78〜0.79 |
| build | `map-mapi` | 同等 | 同等 | 同等 | 1.56〜1.57 | 1.56〜1.57 | 3.47〜3.48 | 3.55〜3.62 |
| filter-build | `imp-filter` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| filter-build | `filter-map` | 1.17 | 1.17 | 1.17 | 1.66〜1.67 | 1.67 | 2.47〜2.48 | 3.01〜3.04 |
| filter-build | `choose` | 1.17 | 1.17 | 1.17 | 1.17 | 1.17 | 2.35 | 6.82〜6.87 |
| scan | `imp-scan` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| scan | `scan` | 1.29 | 1.12 | 1.29 | 1.29 | 1.12 | 1.18 | 1.08〜1.09 |
| count | `imp-count` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| count | `map-count` | 同等 | 同等 | 同等 | 2.13 | 2.13〜2.14 | 5.18〜5.20 | 8.79〜9.04 |
| max | `imp-max` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| max | `map-max` | 2.67 | 2.66〜2.67 | 2.66〜2.67 | 2.16〜2.17 | 2.17〜2.18 | 4.08 | 9.13〜9.37 |
| max | `map-fold-max` | 同等 | 同等 | 同等 | 2.05 | 2.05 | 4.92〜4.93 | 9.62〜9.92 |
| option-chain | `imp-opt` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| option-chain | `maybe-match` | 1.12 | 1.12 | 1.12 | 同等 | 1.12〜1.13 | 5.46〜5.47 | 14.30〜14.50 |
| option-chain | `maybe-bind` | 1.12〜1.13 | 1.12 | 1.12 | 1.88 | 1.62〜1.63 | 7.88〜7.89 | 18.82〜19.02 |
| option-chain | `maybe-ce` | 1.12〜1.13 | 1.12 | 1.12 | 1.63 | 1.75 | 7.74〜7.75 | 23.29〜23.41 |
| option-chain | `user-bind` | 1.12〜1.13 | 1.12〜1.13 | 1.12 | 1.12〜1.13 | 1.62〜1.63 | 7.88〜7.89 | 18.94〜19.07 |
| option-chain | `user-map-bind` | 1.12〜1.13 | 1.12 | 1.12 | 1.12 | 1.62〜1.63 | 11.24〜11.25 | 28.10〜28.36 |
| closures | `imp-affine` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| closures | `capture` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.00 | 0.96〜0.98 |
| closures | `partial` | 同等 | 同等 | 同等 | 同等 | 同等 | 4.99〜5.00 | 2.21〜2.27 |
| closures | `returned` | 同等 | 同等 | 同等 | 同等 | 同等 | 4.99〜5.00 | 2.20〜2.29 |
| closures | `passed` | 同等 | 同等 | 同等 | 同等 | 同等 | 5.00 | 2.20〜2.29 |
| closures | `record-fn` | 同等 | 同等 | 同等 | 同等 | 同等 | 6.53〜6.54 | 2.62〜2.78 |
| closures | `compose` | 同等 | 同等 | 同等 | 同等 | 4.25 | 9.37〜9.39 | 4.37〜4.50 |
| stats | `imp-stats` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| stats | `record-literal` | 1.03〜1.05 | 1.03〜1.04 | 1.03〜1.04 | 2.74〜2.75 | 1.03 | 1.73〜1.74 | 1.64〜1.66 |
| stats | `record-with` | 2.50〜2.52 | 2.50 | 2.49〜2.51 | 2.49〜2.50 | 2.74〜2.75 | 1.73〜1.74 | 1.70〜1.73 |
| stats | `tuple` | 1.03〜1.04 | 1.03〜1.04 | 1.03 | 2.74〜2.75 | 1.03 | 1.73〜1.74 | 1.64〜1.68 |
| wide | `imp-wide` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| wide | `record-literal` | 同等 | 同等 | 同等 | 同等 | 同等 | 1.77 | 1.75〜1.77 |
| wide | `let-rec` | 0.45 | 0.45 | 0.45 | 0.45 | 0.44〜0.45 | 1.68 | 1.66〜1.68 |
| sum-recursion | `imp-sum` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| sum-recursion | `nontail` | 同等 | 同等 | 同等 | 同等 | 同等 | トラップ（スタックオーバーフロー） | 3.10〜3.13 |
| sum-recursion | `divide-conquer` | 11.49〜11.76 | 11.69〜11.83 | 11.72〜11.79 | 11.81〜11.94 | 11.60〜11.84 | 2.07〜2.08 | 0.95 |
| machine | `imp-machine` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| machine | `mutual-tail` | 0.83 | 0.83 | 1.12 | 1.12 | 0.69 | 0.81 | 1.50〜1.53 |
| dispatch | `imp-dispatch` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| dispatch | `rec` | 同等 | 同等 | 同等 | 同等 | 同等 | 0.96 | 0.47〜0.49 |
| list-reduce | `imp-list` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| list-reduce | `fold` | 同等 | 同等 | 同等 | 1.00 | 同等 | 2.86〜2.87 | 2.20〜2.25 |
| list-reduce | `pipeline` | 3.02 | 2.52〜2.63 | 3.02 | 3.31〜3.40 | 2.52〜2.53 | 5.62〜5.66 | 3.91〜4.17 |
| bsearch | `imp-probe` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| bsearch | `rec` | 1.10 | 1.01 | 1.10 | 1.10 | 1.01 | 0.81 | 0.91〜0.94 |
| class-generic | `imp-area` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| class-generic | `class-foldr` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.33 | 0.79〜0.80 |
| grid | `imp-grid` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| grid | `mapir-mapi-sum` | 1.00 | 同等 | 同等 | 1.75 | 1.74〜1.75 | 9.82〜9.85 | 4.15〜4.16 |
| state-builder | `imp-state` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| state-builder | `direct` | 同等 | 同等 | 同等 | 同等 | 同等 | 1.82 | 同等 |
| state-builder | `state-ce` | 1.14 | 1.14〜1.15 | 1.14 | 1.14 | 16.32〜16.36 | 26.26〜26.31 | 11.69〜13.29 |
| option-builder | `imp-opt` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| option-builder | `std-ce` | 1.12 | 1.12〜1.13 | 1.12 | 1.62〜1.63 | 1.75 | 7.73〜7.74 | 22.72〜23.34 |
| option-builder | `user-ce` | 1.12 | 1.12 | 1.12〜1.13 | 1.62 | 1.75 | 9.80〜9.82 | 23.28〜24.91 |
| seq | `imp-sum` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| seq | `seq-map-filter` | 22.14 | 22.16〜22.22 | 22.12〜22.15 | 24.76〜24.81 | 22.42 | 62.20〜62.46 | 61.24〜61.59 |
| list-map | `imp-for` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| list-map | `map-fold` | 2.19 | 2.19〜2.24 | 3.58〜3.61 | 4.40〜4.46 | 2.19 | 5.05〜5.07 | 1.61〜1.68 |
| list-map | `mapi-fold` | 6.75 | 6.75〜6.77 | 6.34〜6.40 | 6.76〜6.83 | 6.76〜6.77 | 16.71〜16.76 | 5.02〜5.13 |
| list-map | `fold` | 同等 | 同等 | 同等 | 同等 | 1.00 | 2.86〜2.87 | 同等 |

### B.4 ビルド条件ごとの比: 本調査で追加したグループ

列構成は B.3 と同一である。

| グループ | バリアント | 既定 | `--lto full` | `--lto thin` | `--trap-info` | `-g` | `-O0` | `-O0` の時間比 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| hof | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| hof | `partial2` | 同等 | 同等 | 同等 | 同等 | 0.99〜1.00 | 3.77 | 2.24〜2.26 |
| hof | `compose5` | 1.00〜1.01 | 同等 | 同等 | 同等 | 11.96〜11.97 | 17.03〜17.05 | 12.79〜12.92 |
| hof | `flip` | 同等 | 同等 | 0.99〜1.00 | 同等 | 0.99 | 10.15〜10.16 | 4.44〜4.54 |
| hof | `twice` | 同等 | 同等 | 同等 | 同等 | 9.25〜9.26 | 13.70〜13.71 | 11.03〜11.44 |
| hof | `levels` | 同等 | 同等 | 同等 | 1.00 | 0.99 | 3.21〜3.22 | 1.53〜1.59 |
| hof | `record-passed` | 同等 | 同等 | 0.98〜1.00 | 同等 | 0.99 | 3.60〜3.61 | 2.22〜2.30 |
| hof | `user-combinators` | 2.40〜2.55 | 2.36〜2.53 | 2.50〜2.66 | 2.50〜2.68 | 2.35〜2.44 | 7.64〜7.65 | 3.61〜3.77 |
| hof-cps | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| hof-cps | `cps` | 10.22〜10.39 | 10.26〜10.36 | 10.60〜10.98 | 11.97〜12.17 | 10.28〜10.60 | 10.63〜11.26 | 13.30〜13.48 |
| lists | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| lists | `fold-back` | 14.29〜14.54 | 4.25〜4.42 | 14.22〜14.54 | 16.36〜16.77 | 4.27〜4.43 | 19.96〜20.07 | 8.36〜8.54 |
| lists | `map-filter-sum` | 3.80〜3.87 | 2.38〜2.42 | 3.77〜3.89 | 8.85〜9.54 | 6.92〜7.23 | 7.06〜7.10 | 4.55〜4.61 |
| lists | `choose-sum` | 8.08〜8.20 | 8.10〜8.36 | 8.05〜8.24 | 7.87〜8.26 | 8.19〜8.36 | 15.37〜15.47 | 12.96〜13.21 |
| lists | `zip` | 7.38〜8.18 | 6.89〜7.96 | 8.05〜8.29 | 6.98〜8.13 | 6.93〜8.11 | 6.64〜6.67 | 4.06〜4.30 |
| lists | `rev-fold` | 2.08〜2.15 | 2.06〜2.11 | 2.11〜2.17 | 2.04〜2.10 | 2.06〜2.14 | 3.91〜3.93 | 1.70〜1.72 |
| lists | `indexed` | 6.50〜7.20 | 6.18〜7.02 | 7.28〜7.31 | 6.20〜7.03 | 6.22〜7.26 | 6.16〜6.22 | 3.69〜3.77 |
| lists | `to-array` | 2.07〜2.13 | 2.00〜2.11 | 2.16〜2.17 | 2.04〜2.07 | 2.06〜2.14 | 1.88〜1.89 | 1.31〜1.34 |
| lists | `item` | 3.75〜3.81 | 3.67〜3.79 | 3.78〜3.81 | 3.77〜3.81 | 3.78〜3.81 | 2.25〜2.26 | 0.75〜0.77 |
| count | `imp-hash` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| count | `map-change` | 0.89〜0.90 | 0.75 | 0.90 | 0.78 | 0.96 | 0.89〜0.90 | 1.77〜1.80 |
| count | `map-get-insert` | 1.58 | 1.39 | 1.58 | 1.36 | 1.56 | 1.39 | 2.85〜2.92 |
| count | `hash-fold` | 1.32 | 1.24 | 1.32 | 1.19 | 1.55 | 1.24 | 1.27〜1.30 |
| count | `count-by` | 0.62〜0.63 | 0.60 | 0.62〜0.63 | 0.54〜0.55 | 0.59 | 0.55 | 0.75〜0.77 |
| histogram | `imp-write` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| histogram | `update-at` | 1.00〜1.09 | 同等 | 同等 | 1.08〜1.19 | 同等 | 2.22〜2.35 | 2.33〜2.35 |
| distinct | `imp-hashset` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| distinct | `set-fold` | 2.53 | 1.90〜1.91 | 2.53 | 2.28 | 2.16〜2.17 | 2.42 | 2.82〜2.89 |
| distinct | `distinct` | 0.89〜0.90 | 0.77 | 0.89〜0.90 | 0.86〜0.87 | 0.79 | 1.07 | 0.75〜0.78 |
| distinct | `sort-runs` | 2.11〜2.13 | 1.71〜1.72 | 2.11〜2.13 | 1.95〜1.96 | 1.73 | 1.33 | 0.75〜0.78 |
| split | `imp-scan` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| split | `split` | 1.19 | 1.22 | 1.19〜1.20 | 1.44〜1.45 | 1.42 | 2.47〜2.49 | 2.03〜2.17 |
| split | `split-ranges` | 1.63〜1.64 | 1.65 | 1.63 | 1.63〜1.64 | 1.61 | 8.02〜8.06 | 8.10〜8.93 |
| upper | `imp-scan` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| upper | `chars-count` | 3.05〜3.07 | 3.07〜3.09 | 3.06〜3.08 | 3.39〜3.42 | 3.36〜3.41 | 3.86〜3.87 | 2.79〜2.85 |
| upper | `chars-filter` | 5.64〜5.69 | 5.66〜5.71 | 5.66〜5.69 | 5.66〜5.69 | 5.62〜5.67 | 3.98 | 2.83〜2.94 |
| upper | `iter-chars` | 4.36〜4.39 | 3.07〜3.09 | 4.37〜4.40 | 4.38〜4.39 | 同等 | 8.92〜8.93 | 18.84〜19.25 |
| concat | `imp-append` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| concat | `fold-concat` | 同等 | 同等 | 同等 | 1.00 | 同等 | 1.03 | 1.02〜1.04 |
| concat | `concat` | 0.13 | 0.13 | 0.13 | 0.12 | 0.12〜0.13 | 0.30〜0.31 | 0.38〜0.39 |
| format | `imp-append` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| format | `format-join` | 0.09 | 0.07 | 0.09 | 0.17 | 0.15 | 0.34 | 0.47〜0.52 |
| format-fold | `imp-append` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| format-fold | `format-fold` | 27.36〜27.47 | 27.69〜27.76 | 27.22〜27.40 | 27.06〜27.15 | 27.71〜27.76 | 70.75〜71.52 | 88.07〜89.13 |
| bst-sum | `imp-arena` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| bst-sum | `insert-sum` | 2.12 | 2.11 | 2.05 | 2.14〜2.17 | 2.11〜2.12 | 1.45 | 3.20〜3.27 |
| bst-map | `imp-arena` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| bst-map | `insert-map-sum` | 2.20 | 2.20 | 2.13〜2.14 | 2.24〜2.25 | 2.20 | 1.55 | 3.47〜3.55 |
| bst-height | `imp-arena` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| bst-height | `insert-height` | 1.98 | 1.98 | 1.93 | 2.03 | 1.98〜1.99 | 1.37 | 3.10〜3.20 |
| range | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| range | `iter-range` | 0.28〜0.29 | 0.29 | 0.28〜0.29 | 0.28 | 0.28 | 18.25〜18.48 | 36.84〜38.01 |
| range | `iter-unfold` | 4.28〜4.29 | 4.28〜4.29 | 4.28〜4.29 | 4.09〜4.10 | 3.38 | 19.88〜20.12 | 38.05〜39.61 |
| range | `seq-unfold` | 20.39〜20.44 | 20.62〜20.65 | 20.41〜20.47 | 23.78〜23.87 | 21.09〜21.14 | 81.14〜82.21 | 57.34〜59.21 |
| range | `iter-step` | 1.07 | 1.07 | 1.07 | 1.07 | 1.14 | 17.01〜17.23 | 37.17〜38.08 |
| take | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| take | `iter-enum-take` | 1.54 | 1.54 | 1.54 | 1.69〜1.70 | 1.69 | 19.56〜19.59 | 60.90〜61.53 |
| take | `iter-zip` | 1.54 | 1.53〜1.54 | 1.54 | 1.53〜1.54 | 1.53〜1.54 | 11.70〜11.71 | 39.95〜40.12 |
| take | `array-take` | 1.82〜1.83 | 1.82 | 1.82〜1.83 | 2.81〜2.82 | 2.81〜2.82 | 5.45〜5.46 | 4.61〜4.67 |
| find | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| find | `map-find` | 3.94 | 3.94〜3.96 | 3.93〜4.06 | 3.94〜3.96 | 3.96〜3.97 | 4.55〜4.56 | 7.95〜8.04 |
| find | `iter-any` | 0.71〜0.72 | 0.71 | 0.71〜0.72 | 0.86 | 0.86 | 4.53 | 19.08〜19.29 |
| find | `map-exists` | 0.86 | 0.85〜0.86 | 0.85〜0.87 | 3.95〜3.96 | 3.95〜3.96 | 4.12 | 7.50〜7.63 |
| move | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| move | `with` | 0.86〜0.88 | 0.90〜0.91 | 0.85〜0.88 | 0.88〜0.89 | 0.90〜0.91 | 1.98 | 1.73〜1.78 |
| move | `two-maps` | 同等 | 0.93 | 同等 | 1.62〜1.63 | 1.64〜1.66 | 3.88 | 3.46〜3.51 |
| move | `owned` | 1.65〜1.71 | 1.69〜1.71 | 1.68〜1.70 | 1.65 | 1.68〜1.70 | 2.28〜2.29 | 2.31〜2.41 |
| weighted | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| weighted | `filter-map-sum` | 同等 | 同等 | 同等 | 7.04 | 6.81〜6.98 | 5.49〜5.50 | 4.67〜4.75 |
| weighted | `tuples` | 1.80〜1.81 | 1.81〜1.82 | 1.79〜1.81 | 5.20〜5.24 | 5.21〜5.31 | 7.57〜7.60 | 6.23〜6.37 |
| weighted | `sum-by` | 1.36〜1.37 | 1.36〜1.37 | 1.33〜1.37 | 1.80〜1.81 | 1.81〜1.83 | 1.76 | 1.54〜1.57 |
| partition | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| partition | `partition` | 9.31〜10.56 | 9.36〜9.38 | 9.70〜10.56 | 9.30〜9.44 | 9.30〜9.34 | 10.04〜10.16 | 11.59〜12.09 |
| pairwise | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| pairwise | `pairwise` | 7.61〜8.49 | 7.29〜7.49 | 8.15〜8.39 | 7.59〜7.61 | 7.33〜7.36 | 3.98〜4.00 | 4.66〜4.80 |
| pairwise | `windowed` | 16.76〜17.34 | 15.92〜16.26 | 16.79〜17.27 | 17.57〜17.63 | 15.89〜16.08 | 9.90〜9.94 | 11.60〜11.73 |
| flat | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| flat | `collect` | 53.73〜56.84 | 54.39〜55.21 | 55.02〜56.41 | 55.90〜57.17 | 54.15〜55.21 | 21.17〜21.31 | 9.18〜9.37 |
| sort | `imp-sort-mut` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| sort | `sort-by` | 0.96 | 0.96 | 0.96 | 0.96 | 0.96 | 0.93 | 0.90〜0.91 |
| sort | `sort-with` | 0.83 | 0.85 | 0.83〜0.84 | 0.83 | 0.85 | 0.71 | 0.57〜0.58 |
| rev-append | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| rev-append | `rev-append` | 5.34〜6.00 | 5.58〜5.86 | 5.83〜6.04 | 6.26〜6.35 | 6.55〜6.74 | 8.35〜8.38 | 3.91〜3.96 |
| stats3 | `imp-one-pass` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| stats3 | `three-passes` | 2.30〜2.31 | 2.30〜2.31 | 2.30 | 2.33〜2.36 | 2.33〜2.37 | 1.34〜1.35 | 0.96〜0.97 |
| stats3 | `three-folds` | 1.33 | 1.33 | 1.33 | 1.34 | 1.34 | 2.74〜2.75 | 2.36〜2.38 |
| fsum | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fsum | `map-sum` | 同等 | 同等 | 同等 | 2.51〜2.53 | 2.51〜2.52 | 4.14〜4.15 | 1.94〜1.97 |
| fsum | `fold` | 同等 | 同等 | 同等 | 同等 | 同等 | 1.68〜1.69 | 同等 |
| fdot | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fdot | `map2-sum` | 同等 | 同等 | 同等 | 2.82〜2.84 | 2.81〜2.82 | 5.89〜5.90 | 2.75〜2.79 |
| result | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| result | `bind` | 同等 | 同等 | 同等 | 1.35 | 1.20 | 6.95〜6.96 | 19.84〜20.13 |
| result | `ce` | 同等 | 同等 | 同等 | 1.20 | 1.20 | 5.94〜5.95 | 19.15〜19.36 |
| result | `array` | 1.22 | 1.22 | 1.22 | 3.12〜3.14 | 3.12〜3.14 | 8.01〜8.02 | 20.62〜20.75 |
| push | `imp-vec-push` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| push | `push-owned` | 同等 | 同等 | 同等 | 1.00 | 1.00 | 3.04 | 3.03〜3.05 |
| push | `cons-rev` | 1.69〜1.72 | 1.69 | 1.69〜1.72 | 1.69 | 1.69 | 2.44〜2.45 | 2.18〜2.22 |
| push-append | `imp-vec-push` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| push-append | `append-fold` | 698〜959 | 815〜885 | 858〜1,047 | 821〜898 | 728〜1,086 | 16.65〜72.60 | 120〜127 |
| qsort | `imp-in-place` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| qsort | `filter-append` | 3.83 | 3.99〜4.00 | 3.83 | 3.94〜3.95 | 3.99〜4.00 | 5.97〜5.98 | 4.06〜4.08 |
| callback | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| callback | `own-callback` | 同等 | 同等 | 同等 | 1.00 | 同等 | 2.18〜2.19 | 0.74〜0.75 |
| callback | `read-callback` | 同等 | 1.00 | 1.00 | 1.00 | 同等 | 9.26〜9.31 | 3.53〜3.60 |
| callback | `read-nocapture` | 1.17 | 1.16〜1.17 | 1.16〜1.17 | 1.17 | 1.16〜1.17 | 2.60〜2.61 | 1.14〜1.16 |
| callback | `param-direct` | 14.91〜14.97 | 15.15〜15.19 | 14.80〜14.84 | 17.97〜17.99 | 15.30〜15.32 | 20.61〜20.74 | 8.68〜8.79 |
| callback | `param-wrapped` | 9.38〜9.41 | 0.83 | 9.32〜9.34 | 11.25〜11.26 | 0.83 | 10.98〜11.05 | 4.56〜4.61 |
| callback | `chosen` | 2.17〜2.18 | 2.16〜2.17 | 2.16〜2.17 | 3.01〜3.02 | 2.18 | 3.55〜3.57 | 1.61〜1.64 |
| callback | `strategy` | 3.34〜3.35 | 3.33〜3.34 | 3.33〜3.34 | 5.03 | 3.35〜3.36 | 3.97〜3.99 | 2.37〜2.40 |
| table | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| table | `fold-capture` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.37〜2.44 | 1.00〜1.03 |
| table | `own-capture` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.91〜3.00 | 0.97〜1.00 |
| table | `read-capture` | 4,079〜4,178 | 4,182〜4,204 | 4,181〜4,211 | 4,101〜4,184 | 4,091〜4,203 | 1,281〜1,318 | 1,580〜1,662 |
| table | `let-capture` | 1.02〜1.04 | 3.64〜3.66 | 1.02〜1.04 | 1.02〜1.06 | 3.57〜3.73 | 4.79〜4.93 | 2.66〜2.71 |
| state | `imp-ref-mut` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| state | `fold` | 2.56〜2.57 | 2.55〜2.57 | 2.53〜2.57 | 2.17〜2.18 | 3.77〜3.79 | 5.28〜5.29 | 2.90〜2.98 |
| state | `loop` | 同等 | 同等 | 同等 | 同等 | 3.77〜3.79 | 0.76 | 0.95 |
| state | `rec` | 同等 | 同等 | 同等 | 同等 | 3.88〜3.91 | 0.85〜0.86 | 同等 |
| state-result | `imp-ref-mut` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| state-result | `result-rec` | 3.79〜3.80 | 3.53〜3.54 | 3.79〜3.80 | 3.22〜3.23 | 3.80 | 6.08〜6.09 | 9.57〜9.80 |
| state-result | `result-fold` | 3.79〜3.80 | 3.53〜3.54 | 3.79〜3.80 | 3.50〜3.51 | 3.79〜3.80 | 8.99〜9.01 | 11.91〜12.11 |
| state-result | `maybe-rec` | 3.33 | 3.33〜3.34 | 3.32〜3.34 | 2.83〜2.84 | 3.93〜3.94 | 3.05〜3.06 | 7.21〜7.33 |
| reuse | `direct` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| reuse | `guard` | 3.04 | 2.92 | 3.04 | 3.20 | 2.92 | 2.71 | 0.74〜0.78 |
| reuse | `helper` | 2.61 | 2.56 | 2.61 | 2.71 | 2.56 | 2.41 | 1.29〜1.35 |
| pipe | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| pipe | `direct-tail` | 同等 | 同等 | 同等 | 同等 | 同等 | 0.75 | 0.24〜0.25 |
| pipe | `pipe-tail` | 同等 | 同等 | 同等 | 同等 | 1.00〜1.01 | 1.22 | 2.86〜2.88 |
| fuse-table | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-table | `map-fold-table` | 2.26 | 2.26 | 2.26〜2.30 | 2.27〜2.28 | 2.27〜2.28 | 4.37〜4.40 | 4.80〜4.81 |
| fuse-for | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-for | `for-call` | 2.36〜2.37 | 2.36 | 2.36〜2.43 | 2.36 | 2.36 | 4.35 | 4.58〜4.74 |
| fuse-for | `acc-first` | 2.36〜2.37 | 2.36 | 2.36〜2.42 | 2.36〜2.37 | 2.36 | 4.34〜4.36 | 4.49〜4.80 |
| fuse-for | `let-first` | 同等 | 同等 | 同等 | 2.36〜2.37 | 2.36〜2.37 | 4.34〜4.35 | 4.54〜4.70 |
| fuse-len | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-len | `filter-len` | 5.43〜5.45 | 5.44〜5.47 | 5.45〜5.49 | 5.45〜5.48 | 5.28〜5.45 | 3.50〜3.51 | 2.30〜2.33 |
| fuse-len | `count` | 同等 | 同等 | 同等 | 同等 | 同等 | 2.25 | 1.48〜1.49 |
| fuse-len | `iter-count` | 12.54〜12.56 | 12.57〜12.65 | 12.55〜12.64 | 同等 | 同等 | 14.62〜14.67 | 42.50〜42.52 |
| fuse-array | `imp-vec-push` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-array | `map-filter` | 1.64 | 1.64 | 1.64〜1.68 | 1.63〜1.64 | 1.64〜1.65 | 2.79〜2.80 | 4.27〜4.35 |
| fuse-array | `filter-map` | 同等 | 同等 | 同等 | 1.36〜1.37 | 1.36 | 2.12〜2.13 | 2.79〜2.81 |
| fuse-three | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-three | `three-maps` | 1.40 | 1.40 | 1.40〜1.46 | 1.84 | 1.84 | 4.72〜4.73 | 7.71〜7.95 |
| fuse-init | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-init | `init-sum` | 1.68〜1.69 | 1.68〜1.69 | 1.68〜1.75 | 1.68〜1.69 | 1.68〜1.69 | 1.89 | 1.47〜1.48 |
| fuse-init | `new-sum` | 同等 | 同等 | 同等 | 1.69 | 1.68〜1.69 | 1.84〜1.85 | 1.49〜1.56 |
| fuse-prefix | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-prefix | `map-take` | 1,823〜1,883 | 1,781〜1,837 | 1,786〜1,841 | 1,781〜1,839 | 1,792〜1,816 | 1,018〜1,020 | 709〜726 |
| fuse-prefix | `take-map` | 2.26〜2.31 | 2.18〜2.22 | 2.22〜2.28 | 4.48〜4.63 | 4.24〜4.29 | 7.02〜7.03 | 4.27〜4.32 |
| fuse-prefix | `iter-take` | 0.86 | 0.84〜0.86 | 0.84〜0.88 | 1.09〜1.13 | 1.09〜1.10 | 7.71〜7.72 | 11.11〜11.18 |
| fuse-pick | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-pick | `map-index` | 11,087〜15,075 | 10,472〜12,507 | 11,207〜13,243 | 12,649〜14,866 | 11,059〜15,453 | 6,569〜6,903 | 1,281〜1,295 |
| fuse-build | `imp` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| fuse-build | `iter-to-array` | 3.11〜3.12 | 3.01〜3.02 | 3.11〜3.17 | 2.18〜2.19 | 2.18 | 5.29〜5.33 | 24.69〜25.05 |
| fuse-build | `map` | 1.29 | 1.30 | 1.28〜1.31 | 1.29〜1.30 | 1.29〜1.30 | 1.93 | 4.57〜4.59 |
| lists-owned | `imp-copy` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| lists-owned | `map-rec` | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） |
| lists-owned | `map-acc-rev` | 3.98〜4.16 | 3.71〜3.93 | 3.99〜4.16 | 3.97〜4.14 | 4.21〜4.36 | 11.02〜11.28 | 4.24〜4.34 |
| lists-owned | `sum-rec` | 2.02〜2.12 | 2.02〜2.11 | 2.02〜2.11 | 2.02〜2.11 | 2.52〜2.60 | トラップ（スタックオーバーフロー） | トラップ（スタックオーバーフロー） |
| state-inline | `imp-inline` | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 | 基準 |
| state-inline | `fold-with` | 同等 | 同等 | 同等 | 同等 | 同等 | 7.37〜7.44 | 2.88〜2.90 |

---

## 付録 C. 変更が不要と確認した箇所

本調査において、関数型の書き方がすでに手続き型と同等の機械語へコンパイルされること、または標準ライブラリ関数の内部実装にボトルネックがないことを確認した項目を記録する（今後の調査で同一箇所を再調査する重複作業を防ぐための一覧である）。

C.1〜C.3 は `-O3` の最適化後 LLVM IR で確認した結果である【IR 確認】。§1.2 に記載したとおり、既定の実行ファイルビルドでは FP-L01（`small` アロケータ展開）および FP-B07（自動 ThinLTO 分割）の影響を受ける場合があり、また `--trap-info`・`-g`・`-O0` 指定時には成立しない項目を含む（§4.B）。

### C.1 関数値とクロージャで確認した項目

| 書き方 | 確認結果 |
| --- | --- |
| ラムダ式、部分適用、多段の部分適用を標準ライブラリの高階関数へ渡す | 直接呼び出しのループへインライン展開され、SIMD ベクトル化も適用される。`flip f` や `Array.map (add3 k 2)` も完全にインライン展開される |
| 既知関数どうしの合成 `f >> g`、およびローカルで合成したパイプライン（`filter >> map >> fold`） | 単一の融合ループへ変換され、ヒープ確保は発生しない |
| 呼び出し先が動的な 2 関数の合成 `f >> g` | 2 回の関数呼び出しのみに簡約され、合成自体の環境確保やキャプチャ複製は発生しない |
| クロージャを生成して返すファクトリ関数の戻り値を `let` で束縛して呼び出す | 呼び出し元へインライン展開され、間接呼び出しも環境確保も残らない |
| `own` 修飾付きのコールバック引数を取る再帰高階関数、および早期 `return` を含む高階関数 | `tz.specialized.N` としてコールバックごとに特殊化複製され、直接呼び出しになる |
| 関数配列の要素を順次呼び出す | 要素ごとに借用モード呼び出しが 1 回実行されるのみで、環境の複製は発生しない |
| キャプチャを持たないトップレベル関数を、動的な関数値位置から 2 引数で呼び出す | ヒープ確保は発生しない |
| 借用モード呼び出しの最終段 | 借用受け渡しが可能な場合はキャプチャの複製を行わない |
| 関数値呼び出しの前後処理 | 呼び出しごとの動的 `alloca` や呼び出し前の null ポインタ検査は出力されない |

### C.2 再帰とデータ構造で確認した項目

| 書き方 | 確認結果 |
| --- | --- |
| アキュムレータ引数を持つ自己末尾再帰、および `let rec` ループ | フロントエンドで直接ループへ変換され、SIMD ベクトル化も適用される |
| `1 + f rest` 形式の非末尾再帰、`fib` | `-O3` では LLVM の末尾再帰除去がアキュムレータを導入してループ化する（`-O0` では FP-A04） |
| `Maybe.bind`・`Maybe.map`・`Maybe.or`・`Result.bind` の連鎖 | デフォルト分岐が `unreachable` となった `switch` に変換され、中間値はスタックに退避されない |
| `Maybe<i64>`、`Result<i64, string>`、タプル、56 バイトの `Result<Doc, string>` の関数戻り値 | `arm64` ABI ではレジスタ経由で返却される |
| 32 バイト以下の `fold` アキュムレータ（レコード・タプル）、およびインライン展開された `fold` 内の 56 バイト `Copy` レコード | スカラ変数群へ分解され、手続き型と同一のループになる |
| 64 バイト超の所有レコードを `own S -> S` 関数で更新するループ（`for` 内の `s = f v s` および自己末尾再帰。本体は `{ s with ... }`・再構築・フィールド入れ替え） | インプレース更新規約が適用され、構造体コピーは発生しない |
| 同型の再帰的共用体ノードを直接再構築する再帰（二分探索木の `insert`、木構造やリストの `map`） | 既存セルがインプレースで再利用され、新規確保と解放が発生しない（ガード付き恒等分岐や構築ヘルパを挟む形は FP-E03） |
| 再帰的共用体のデストラクタ（解放処理） | 再帰呼び出しではなく反復ループで解放され、実行時ドロップフラグやムーブ済み変数への `free(NULL)` は出力されない |
| `go` を使用しないシングルスレッドプログラム | スタック上限検査およびプリエンプション検査は出力されず、`alloca` はすべて関数のエントリブロックに配置される |
| 配列境界検査、共用体タグ分岐、同型相互末尾再帰 | 境界検査トラップに `!prof`（分岐確率）が付与され、タグ `switch` のデフォルト分岐は `unreachable` となり、`even`・`odd` の相互末尾再帰には `musttail` が付与される |

### C.3 コレクションパイプラインで確認した項目

| 書き方 | 確認結果 |
| --- | --- |
| `Array.filter \|> Array.map \|> Array.sum` | 手書きの単一ループと同一の IR に融合され、SIMD ベクトル化される |
| 単一使用の `let` 中間変数、小規模ヘルパ関数、名前付き関数、`>>` 合成、部分適用、変数キャプチャ、型クラス制約付きジェネリック関数、ループ内パイプライン | いずれも単一ループへ融合される |
| `mapi`・`zip`・`map2`・`indexed`・`choose`・`scan`・`rev`・`replicate` から `sum`・`fold` への接続、`map \|> filter \|> map \|> fold`、`filter \|> filter \|> sum` | 単一ループへ融合され、中間のタプルや `Maybe` 構造も消去される |
| 副作用・トラップのないプロデューサ直後の早期終了コンシューマ（`map \|> exists`・`forall`・`try_find`、`filter \|> map \|> exists`） | 単一の早期終了ループへ融合される |
| `map \|> map`、`zip \|> map` による新規配列構築 | 最終要素数で 1 回のみ確保され（ゼロ初期化なし）、エイリアス検査なしの SIMD ベクトル化ループになる |
| `Vec.to_array` および新規配列確保 | `Vec.to_array` はヘッダの付け替えのみで要素コピーを行わず、新規配列確保時の不要なゼロ埋めも行われない |
| タプルをアキュムレータにする `Array.fold` | スカラ SSA 変数へ分解され、SIMD ベクトル化される |
| `Iter.slice`・`Iter.range` に `Iter.map`・`Iter.filter`・`Iter.take` を重ねて `Iter.fold`・`Iter.any`・`for` で消費する連鎖 | 手書きの単一ループと同一になり、`Iter.take 10` も先頭 10 要素のみで遅延終了する（`Iter.zip`・`chain`・`count`・`to_array` は FP-G07〜G09） |
| `HashMap.values \|> Array.map \|> Array.sum`、`Map.fold` | 前者は単一ループへ融合され、`Map.fold` も直接のネストループである |
| `List.init \|> List.sum`、`List.filter \|> List.sum`・`exists`・`sum_by`、`List.scan \|> List.sum` | 単一走査へ融合され、チャンク内の内側ループが SIMD ベクトル化される |
| `let` で束縛した `Vec.convert_all`・`Vec.find_all` の結果を `for` で走査する形、`Vec.as_slice v \|> Array.map \|> Array.sum` | 単一ループへ融合される |
| 融合後ループ内の境界検査とアキュムレータ変数 | `-O3` で境界検査と一時 `alloca` が除去される。浮動小数点配列の `sum` は手続き型ループと同様に左結合の加算順序を厳密に維持する |

また `String.join sep (Array.map f xs)` が中間文字列配列を生成せず単一の出力バッファへ直接書き込むことをソースコード（`src/llvm_strings.rs:1484-1500`）で確認した【コード確認】。

### C.4 関数本体の実装変更が不要と確認した標準ライブラリ関数

ソースコードを精査し、関数本体のアルゴリズム・データ操作に改善すべきボトルネックがないと判断した標準ライブラリ関数の一覧である【コード確認】（個別関数の命令数は未計測であり、パイプライン融合の対象拡張については 4.D および 4.H〜4.K で別途扱っている）。

| モジュール | 関数 |
| --- | --- |
| `List` | `len`、`is_empty`、`fold`、`iter`、`iteri`、`exists`、`forall`、`sum`、`sum_by`、`containsr`、`init`、`replicate` |
| `Array` | `fold`、`foldr`、`sum`、`product`、`count`、`exists`、`forall`、`try_find`、`find`、`copy`、`equal`、`set`、`fill`、`blit`、`copy_within`、`sum_kahan`、`dot` |
| `Vec` | `convert_all`、`convert_allr`、`each`、`append`、`extend_slice`、`sort_with` |
| `Maybe`・`Result` | `map`、`bind`、`filter`、`or`、`or_fn`、`or_else`、`get`、`to_result` |
| `HashMap` | `try_insert`、`get_or_insert` 系、`has_ref`、`get_ref`、`remove` 系 |
| `Map`・`Set` | `search_slice`、`Map.replace_value` |
| `Utf8String` | `find`、`slice`、`split`、`replace`、`trim`、`join` |
| `String` | `slice`、`join` |
| ファイル全体 | `std/Bytes.tz`、`std/Slice.tz`、`std/Parallel.tz`、`std/Text.tt`、`std/Monoid.tt` |

なお、`std/Json.tz` のパーサ・シリアライザ内部、`Tensor`・`Matrix`・`Regex`、および 4.H〜4.K に記載していないその他の標準ライブラリファイルは本調査の精査対象外であり、`Bytes` パイプラインの生成 IR も未確認である。

### C.5 技術レビューにより採用対象外（取り下げ）とした案

初版で検討した改善案のうち、安全性・型制約・効果対コストの精査により取り下げた案を記録する（提案番号は欠番として保持し、後続番号の振り直しは行っていない）。

- **`go` を含むバイナリにおける `@tz.alloc.fast` の `noinline` 解除案（4.L 欠番）**: `go` を使用するバイナリではシグナルによる非同期プリエンプションが任意の命令境界で発生し、tzroutine が別 OS スレッドへ移動する（`src/llvm_preempt.rs:1529-1531`、1750-1765）。`@tz.alloc.fast` をインライン展開すると LLVM が TLS アドレス計算を共通化するため、スレッド移動後に移動元スレッドの非アトミックなフリーリストへアクセスしてデータ競合・ヒープ破壊を引き起こす。`noinline` は維持し、`go` バイナリでの確保呼び出しコストが実測で問題になった場合のみ呼び出し規約（`preserve_most`）の調整を別途検討する。
- **`Map`・`Set` のチャンク境界キーを連続補助配列へ複製保持する案（4.J 欠番）**: `Map`・`Set` はキー型に `Copy<'key>` を要求しないため、各チャンクの末尾キーを別配列へ複製保持することは所有権検査上成立せず、`Copy` 制約なしで実現するには木構造自体の再設計が必要となり見込み効果（小〜中）に見合わない。
- **その他の部分取り下げ項目**: 利用者コードの IR 上でアロケータの使用可能サイズを読み取って余剰領域へ書き込む案（`allocsize` 属性違反の UB および `counting`／`host`／ASan との不整合）、借用入力に対する `List.skip` の後続チャンク共有（単一所有構造での二重解放）、複数チャンクリストの単純ポインタ反転によるインプレース `List.rev`（チャンク満杯不変条件 I4 違反）、共用体未使用ペイロードの `undef` 化（複合型 `noundef` との競合）、`Monoids.MaxOf`／`MinOf` の `Maybe` 廃止（公開フィールドおよび空入力・`NaN`・`-0.0` 意味論の破壊）、および双方向走査トレイトを持たない汎用 `Iter.rev` は採用しない。
