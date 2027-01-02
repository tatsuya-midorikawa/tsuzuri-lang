# PX13: チャネルとワーカーによる並行パイプラインの多言語ベンチマーク（`benchmarks/pipeline`）の追加

| 項目 | 内容 |
| --- | --- |
| ID | PX13 |
| 分類 | 計測基盤（チャネル・tzroutine・ロックを使う処理の多言語比較） |
| 優先度 | P2（サーバーやログ処理では「キューで仕事を配り、複数のワーカーで処理し、結果を集計する」構成が使われるが、既存の並行処理の種目はチャネルを使わないか、Tsuzuri だけを測っている） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 親 | [PW47](PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 関連 | [TZ03](../../_features/_completed/TZ03-channel.md)（`Channel`）・[TZ06](../../_features/_completed/TZ06-sync.md)（`Mutex` などの同期の型）・[TZ12](../../_features/_completed/TZ12-remove-task.md)・[PX02](PX02-workloads.md) |
| 状態 | done |
| 起票 | 2027-01-02（利用者の依頼。基点は `main` の `63555334`） |
| 承認 | 要承認: D3（Rust の外部クレート `crossbeam-channel`）。既定案のまま進める場合は承認不要 |
| 主な影響ファイル | `benchmarks/pipeline/`（新規）, `benchmarks/run-pipeline.mjs`（新規）, `tests/benchmark_pipeline.mjs`（新規）, `.github/workflows/targets-host.yml`, `benchmarks/results.md`, `_docs/benchmarks.md` |

## 実装者向け早見

- `benchmarks/algorithm` には追加しません。そこでは全言語の実装が必須ですが、C と C++ の標準ライブラリには、複数の送信側と受信側を持つチャネルがないためです。
- 対象は、標準ライブラリだけで同じ構成を書ける 5 言語（Tsuzuri・Go・Rust・C#・Zig）です。
- 種目ごとに測るものが違います。並列化の効果を見るのは `log_aggregate` だけです。

| 種目 | 測るもの | ワーカーを増やしたときの予想 |
| --- | --- | --- |
| `channel_transfer` | 要素を 1 件ずつ送受信するコスト | わずかに速くなるか、遅くなる |
| `log_aggregate` | チャンク単位で仕事を配り、ワーカーごとに集計してから合算する処理 | 速くなる |
| `shared_table` | 分割したロックで 1 つの表を更新するときの、ロックと競合のコスト | 競合が増え、8 ワーカーでは 1 ワーカーより遅くなる |

- コンパイラとランタイムは変更しません。見つかった差の改善は別チケットで起票します。

## 目的

1. `Channel`・`tzroutine`・`Mutex` を組み合わせた処理の時間・CPU 時間・ピーク RSS を、Go などと同じ仕事で比べられるようにする。
2. 転送・並列化・ロックの競合を別々の種目に分け、差の原因をどの部品に求めるべきかを表から読めるようにする。

## 現状と計測

### 既存の並行処理の種目

- `cpp/task_parallel`: 16 個の計算を `Routine.scope` で実行し、多言語で比べる。チャネルとロックは使わない。
- `benchmarks/run-tzroutine.mjs`: tzroutine の上で実行する計算カーネル。Tsuzuri のコンパイラ 2 つの比較用である。
- `benchmarks/run-tasks.mjs`: tzroutine の起動と待ち合わせ。Tsuzuri だけを測る。

### 予備計測（公開値ではない）

Apple M1 Max（性能コア 8・高効率コア 2）、`tsuzuri 2027.1.1+stable.4`（`-O3 --cpu generic`）、Go 1.27.5、rustc 1.100.1、Zig 0.17.1（`ReleaseFast`）、.NET SDK 11.0.101、負荷平均 3.1〜4.2。言語の順番は入れ替えていない。すべての実装でチェックサムが一致した。単位は ms。

**1 件ずつの転送**（`i64` 100 万件、容量 1,024、送信側 1。9 回の中央値を 3 回分）:

| ワーカー | Tsuzuri | Go |
| ---: | ---: | ---: |
| 1 | 114.3 / 111.5 / 104.5 | 31.9 / 31.8 / 31.9 |
| 4 | 79.1 / 81.0 / 82.2 | 44.0 / 43.5 / 44.0 |
| 8 | 89.4 / 90.9 / 91.4 | 53.1 / 53.6 / 53.9 |

**チャンク単位の集計**（8,388,616 バイト・567,618 行のログ、64 KiB のチャンク、容量 64。7 回の最小値、C# は 15 回の最小値）:

| ワーカー | Tsuzuri（3 回） | Go（3 回） | Rust | C# | Zig |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 13.34 / 13.18 / 13.21 | 9.46 / 9.65 / 9.47 | 10.30 | 8.24 | 11.62 |
| 4 | 4.51 / 4.44 / 4.52 | 3.65 / 3.59 / 3.64 | 3.57 | 5.59 | 5.64 |
| 8 | 3.67 / 3.67 / 3.65 | 3.27 / 3.27 / 3.23 | 2.93 | 2.48 | 6.22 |

**分割したロックの表**（同じログ、1 行ごとに 1 回ロック。7 回の最小値を 2〜3 回の実行で求めた中央）:

| 分割数 | ワーカー | Tsuzuri | Go |
| ---: | ---: | ---: | ---: |
| 16 | 1 / 4 / 8 | 16.8 / 19.5 / 38.5 | 9.8 / 21.6 / 58.3 |
| 64 | 1 / 4 / 8 | 16.8 / 10.5 / 22.0 | 9.9 / 12.3 / 27.9 |

読み取れること:

- 1 件ずつの転送は、Go ではワーカーを増やすほど遅くなった。Tsuzuri は 4 ワーカーで約 1.4 倍速くなったが、8 ワーカーでは 4 ワーカーより遅い。1 件あたりの時間は 1 ワーカーで Go が約 32 ns、Tsuzuri が約 112 ns で、数回の整数演算だけの計算よりはるかに長い。時間の大部分が転送のコストなので、これを「並列処理の速さ」として公開すると誤解を招く。
- 1 ワーカーの転送は Tsuzuri が Go の約 3.5 倍の時間だった。原因は調べていない。
- チャンク単位にすると、Tsuzuri は 8 ワーカーで約 3.6 倍、Go は約 2.9 倍速くなる。
- 分割したロックの表は、16 分割ではどちらの言語も 4・8 ワーカーで 1 ワーカーより遅い。64 分割では Tsuzuri だけが 4 ワーカーで速くなり、8 ワーカーではどちらの言語も 1 ワーカーより遅い。

## 変えてはいけない意味

- コンパイラ・ランタイム（`src/runtime/tzroutine.c`）・標準ライブラリを変更しない。
- 既存の `cpp/task_parallel`・`run-tzroutine.mjs`・`run-tasks.mjs` の種目と記録キーを変えない。
- 結果は、スケジューリングの順番に依存しない値（合計）で検証する。実行の順番を固定するために、チャネルやロックの構成を変えない。
- 共有 CI に速度の合否のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。

## 仕様

### 入力

- `channel_transfer` は入力ファイルを使わず、`0 .. 1,000,000` の整数を送る（`--quick` は 50,000 件）。
- `log_aggregate` と `shared_table` は、ランナーが生成する 8 MiB（`--quick` は 256 KiB）のログを使う。1 行は `<利用者 ID>,<状態コード>,<金額>\n` で、利用者 ID は 0〜9,999、状態コードは 200・404・500、金額は 0〜99,999 とする。SplitMix64 で生成し、実行ごとに同じバイト列になる。

### 種目

| 種目 | 処理 | 検証値 |
| --- | --- | --- |
| `channel_transfer` | 送信側 1 が容量 1,024 のチャネルへ整数を 1 件ずつ送る。ワーカーは `mix(x) = (x × 1664525 + 1013904223) & 0x7fffffff` を足し合わせ、合計を 2 つ目のチャネルで返す | `mix` の合計 |
| `log_aggregate` | 送信側がログを行の終わりで区切って約 64 KiB のチャンクに分け、範囲（開始と終了）を容量 64 のチャネルで送る。ワーカーは行を解析し、自分の連想配列で利用者ごとに金額を合計する。全チャンクの処理後に、主スレッドが表を合算する | Σ (利用者 ID + 1) × 合計金額 |
| `shared_table` | `log_aggregate` と同じチャンクを配る。ワーカーは自分の表を作らず、利用者 ID の下位 6 ビットで選んだ 64 個の表の 1 つを、1 行ごとにロックして更新する | `log_aggregate` と同じ値 |

- ワーカー数は 1・4・8 とする（`--workers` で変更できる）。並列度の上限を決める環境変数（`TSUZURI_MAXPROCS`・`GOMAXPROCS`）は設定しない。
- ログの内容は読み取り専用で共有し、ワーカーごとに複製しない。
- ワーカーの起動と終了は 1 回の計測に含める。スレッドプールを使う言語（C#）と使わない言語の違いは、表の注記に書く。

### 各言語の部品

| 言語 | チャネル | ロック | ワーカー |
| --- | --- | --- | --- |
| Tsuzuri | `Channel.make`・`Channel.send`・`for x in channel do` | `Arc<[Mutex<HashMap<i64, i64>>]>` の要素を `Mutex.with_lock` | `tzroutine { }` |
| Go | `chan` | `sync.Mutex` | goroutine |
| Rust | `std::sync::mpsc::sync_channel` の受信側を `Mutex` で共有する | `std::sync::Mutex` | `std::thread::scope` |
| C# | `System.Threading.Channels` の `Channel.CreateBounded` | `lock` | `Task.Run` |
| Zig | `std.Io.Queue` | `std.Io.Mutex` | `std.Io.Group.concurrent` |

- Rust の標準ライブラリの複数受信チャネル（`std::sync::mpmc`）は、rustc 1.100.1 では不安定機能（[issue #126840](https://github.com/rust-lang/rust/issues/126840)）で、安定版では使えない。`mpsc` の受信側を `Mutex` で共有する構成を使い、表に注記する。
- 連想配列は各言語の標準のものを既定のハッシュで使う。ハッシュの計算量は言語ごとに異なるため、表に注記する。
- 対象外の言語と理由: C・C++（標準ライブラリに複数送受信のチャネルがない。C++ は C++23 まで）、Node.js（ワーカー間でメモリを共有する標準のチャネルがない）、Python（標準のビルドでは GIL のため、計算が並列に実行されない）。

### 実行ファイルとランナー

- 各実装は 2 つのモードを持つ。
  - `bench <種目> <ワーカー数> <入力> <ウォームアップ> <サンプル>`: 1 回ごとの時間（ms）と検証値を、1 行の JSON で出力する。
  - `once <種目> <ワーカー数> <入力> <期待値>`: 1 回だけ実行し、検証値が違えば 0 以外で終わる。CPU 時間とピーク RSS の計測に使う。
- `benchmarks/run-pipeline.mjs` は `[compiler] [--languages …] [--workers 1,4,8] [--samples N] [--quick] [--metrics <dir>]` を受け取る。検証値はランナーが JavaScript で別に計算する。中央値は `benchmarks/metrics.mjs` の `median` を使う。
- 記録は PX01 形式とし、suite は `pipeline`、workload は種目名、variant は `w<ワーカー数>`、metric は `wall_time`・`cpu_time`・`peak_rss` とする。
- ツールは `benchmarks/algorithm/run.mjs` の `discoverTools` で探し、見つからない言語は、理由を表示して対象外にする。CI は Zig の場所を `TSUZURI_ZIG` だけで渡すため、別の方法で探すと Zig の行が実行されない。

## 進め方

1. 入力の生成と検証値の計算を `benchmarks/run-pipeline.mjs` に書く。
2. 5 言語の実装を `benchmarks/pipeline/<言語>/` に追加する。上の予備計測と同じ構成から始める。
3. `tests/benchmark_pipeline.mjs` を追加する。`--quick` で、見つかった言語の 3 種目 × 3 ワーカー数の検証値が一致することと、記録の形式を検査する。
4. `.github/workflows/targets-host.yml` の手順「Benchmark correctness and metric records」に 3 を追加し、追加した時間をこのチケットに記録する。
5. 独立 3 試行を、言語の順番を変えて実行する。計測機と公開の時期は、PW47 の「計測と公開の共通条件」に従う。`target/perf/PX13-after` に保存し、`_docs/benchmarks.md` の「並行ランタイム・データ並列・数値・GPU」と、`benchmarks/results.md` の §8 の末尾に結果を追加する。
6. Tsuzuri が Go より遅い種目について、プロファイルで原因を確認し、改善チケットを起票する。

## テスト計画

- `node tests/benchmark_pipeline.mjs target/release/tsuzuri`
- `node benchmarks/run-pipeline.mjs target/release/tsuzuri --quick`
- `node tests/benchmark_report.mjs`
- `ci:targets` のラベルを付けたプルリクエストの CI（`targets.yml`）

## 受け入れ条件

- [x] 5 言語の 3 種目 × 3 ワーカー数で検証値が一致し、`shared_table` の検証値が `log_aggregate` と同じになる。
- [x] `tests/benchmark_pipeline.mjs` が CI で実行される。追加した時間がこのチケットに記録される。
- [x] 時間・CPU 時間・ピーク RSS が独立 3 試行で記録され、`_docs/benchmarks.md` と `benchmarks/results.md` に、種目ごとに何を測るかの説明と、Rust のチャネルの構成・連想配列のハッシュ・スレッドプールの違いの注記とともに掲載される。
- [x] 順位は、3 試行の幅が重ならない場合だけ書かれる。
- [x] 1 ワーカーの `channel_transfer` で Tsuzuri と Go の差の原因が記録される。

## 落とし穴

- 1 行ずつチャネルで送る構成にすると、`log_aggregate` も転送のコストを測る種目になる。予備計測では、1 件ずつ送って単一のロックで更新すると、Tsuzuri は 1 ワーカーの約 140 ms が 8 ワーカーで約 260 ms に、Go は約 52 ms が約 240 ms に増えた。
- Tsuzuri の `Mutex` は関数値に捕捉できない（`E1005`）。`Arc` に入れて `Arc.share` で tzroutine に渡す。
- `HashMap.change_mut` のコールバックは、値がない場合に `Maybe.None` を受け取る。追加と加算を 1 つの呼び出しで書く。
- Zig は、公開値と同じ 0.16.0（`target/toolchain/zig/zig`）の `ReleaseSafe` でビルドする。予備計測は 0.17.1 の `ReleaseFast` なので、値を直接比べない。表の Zig の部品は、0.16.0 と 0.17.1 の両方で動くことを確認した。
- 計測機の性能コアと高効率コアの数を記録に書く。ワーカー数が性能コアの数を超えると、高効率コアでも実行される。公開値の計測機の Apple M3 は性能コアが 4 つなので、8 ワーカーの値の傾向は、性能コアが 8 つの予備計測と異なる可能性がある。
- WebAssembly の tzroutine は `--wasm-feature jspi` が必要で、並列には実行されない。このベンチマークはネイティブだけを対象にする。

## 対象外

- `Channel`・`Mutex`・スケジューラの高速化。
- `SyncMap`・`RwMutex`・`select`・タイマー・ネットワーク入出力を使う種目。
- WebAssembly での計測。

## 決定事項

- D1（既定案）: `benchmarks/algorithm` ではなく `benchmarks/pipeline` に置き、標準ライブラリだけで書ける 5 言語を対象にする。C と C++ は、キューを自作すると標準のチャネルの比較にならないので含めない。
- D2（既定案）: 分割数は 64 とする。16 分割では、どちらの言語も 4 ワーカーの時点で 1 ワーカーより遅く、競合だけが結果を決めた。
- D3（既定案採用）: Rust は標準ライブラリのみ（`mpsc::sync_channel` + `Mutex<Receiver>`）とし、`crossbeam-channel` は追加しない。

## 実装と検証（2027-01-03）

- **実装と CI 追加**: `benchmarks/run-pipeline.mjs`・5 言語実装（`benchmarks/pipeline/{tsuzuri,go,rust,csharp,zig}`）・`tests/benchmark_pipeline.mjs` を実装し、`.github/workflows/targets-host.yml` へ追加した。`tests/benchmark_pipeline.mjs` のローカル実行時間は **32.49 秒**（全 5 言語 × 3 種目 × 3 ワーカー数、135 件の PX01 レコード検証通過）。
- **独立 3 試行計測（Apple M1 Max、性能コア 8 + 高効率コア 2、`tsuzuri 2027.1.1+stable.4` コミット `1f91a6ae8742`、生データ `target/perf/PX13-after/trial-{1,2,3}`）**:
  - `channel_transfer`（1M 件 `i64`、容量 1,024）: `w1` Tsuzuri `87.050 ms`（CPU `160 ms`、RSS `1.69 MiB`）対 Rust `26.461 ms`・Go `31.218 ms`、`w4` Tsuzuri `71.300 ms` 対 Go `47.094 ms`・Rust `71.311 ms`、`w8` Tsuzuri `79.188 ms` 対 Go `58.610 ms`・Rust `71.056 ms`・Zig `183.267 ms`・C# `186.588 ms`。
  - `log_aggregate`（8 MiB ログ）: `w8` で Tsuzuri `3.518 ms` が Go（`3.532 ms`）・Zig（`3.746 ms`）・C#（`7.506 ms`）を上回った（Rust `2.854 ms`）。
  - `shared_table`（64 シャード）: `w8` で Tsuzuri `24.688 ms` が Go（`29.140 ms`）・Rust（`33.584 ms`）を上回った（C# `20.075 ms`・Zig `22.759 ms`）。
- **原因分析と起票**: `src/runtime/tzroutine.c`（5131〜5195 行）の `tzr_chan_send` / `tsuzuri_tz_chan_recv` における毎メッセージ 64 ビット剰余（`udiv`）・汎用 `memcpy`・`tzr_current()` 参照、および非競合 `Mutex.with_lock` のコストを特定し、[PS37](../PS37-tzroutine-channel-fast-ring-wrap-scalar-send-recv-and-uncontended-mutex-with-lock.md) へ起票した。
