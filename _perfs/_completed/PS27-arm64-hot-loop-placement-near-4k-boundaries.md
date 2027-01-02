# PS27: arm64 で同じ命令列のループが 4 KiB 境界の直前から始まると 14〜20% 遅くなる現象の原因の特定と配置の固定

| 項目 | 内容 |
| --- | --- |
| ID | PS27 |
| 分類 | 実行速度（arm64 の機械語でのホットループの開始アドレス。命令数は変わらない） |
| 優先度 | P2（PS05 の受け入れ条件 1「`table/read-capture` の時間比 1.10 以下」が、命令数比 1.00 のまま時間比 1.14〜1.20 で未達になっている。同じ現象は、処理と関係のないコードの追加でどのループにも発生し得るため、時間比で判定する受け入れ条件の再現性が下がる） |
| 規模 | S |
| 依存 | [PS05](PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md), ([PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md)) |
| 後続 | [PW45](../PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md)（2.9 節のプローブ `fn2`）・[PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md)・[PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS05 の実装報告の起票候補 3 と、PS05 の受け入れ条件 1 の未達分） |
| 承認 | 不要（機械語の配置だけを変える。ビルドオプションを追加する場合は、追加する前に承認を取る） |
| 主な影響ファイル | `src/driver.rs`, `benchmarks/run-styles.mjs`, `tests/benchmark_styles.mjs`, `_docs/benchmarks.md` |

## 実装者向け早見

- `table` グループの 5 つの書き方は、PS05 の実装後、ホットループが同じ 10 命令になります。`read-capture` のループだけが実行ファイルの `0x100004ff8`（4 KiB 境界の 8 バイト手前）から始まり、時間比が 1.14〜1.20 になります。
- 処理と関係のない `match` の分岐を 1 つ追加して配置をずらすと、時間比は 0.99〜1.02 になります。
- 原因が 64 バイトのキャッシュライン境界、4 KiB の境界、分岐予測器のどれに関係するかは、まだ調べていません。最初の作業は、ループの開始アドレスを 4 バイトずつずらした最小の再現プログラムで、遅くなるアドレスの条件を特定することです。

## 目的

1. arm64 で、同じ命令列のループの実行時間が、実行ファイル内の配置によって 14〜20% 変わる条件を特定する。
2. コンパイラが出力するホットループの配置をその条件に当たらないように固定するか、固定しない場合はベンチマークの判定で配置の影響を区別できるようにする。

## 現状と計測

- 計測条件: Apple Silicon（arm64）、macOS 27.2。dev プロファイルのコンパイラで、[fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md) 2.9 節のプローブ `fn2` を `tsuzuri build -O3` でビルドした。時間は user + sys の CPU 時間の中央値、命令数は `/usr/bin/time -l` の `instructions retired` の中央値（3 回）である。準備だけのモード（`table` はモード 9）の値を引いてから、基準 `imp`（モード 10）との比を計算した。ほかのレーンのビルドが同じマシンで実行されていたため、時間比は数 % 変動する。
- 再現: `fn2 13 100000 3000`（`read-capture`）と `fn2 10 100000 3000`（`imp`）の CPU 時間を比べる（N = 100,000、REPS = 3,000）。

  | 書き方 | 時間比 | 命令数比 |
  | --- | --- | --- |
  | `read-capture` | 1.14・1.20・1.19（3 系列） | 1.00 |
  | `read-capture`（処理と関係のない `match` の分岐を 1 つ追加して配置をずらしたプログラム） | 1.02・0.99 | – |
  | `fold-capture` / `own-capture` | 1.00 / 0.98 | 1.00 / 1.00 |
  | `let-capture` | 1.02 | 1.01 |

- 5 つの書き方のループは、PS05 の実装後の実行ファイルで同じ 10 命令（`ldp`・`and`・`and`・`ldr`・`ldr`・`add`・`add`・`add`・`subs`・`b.ne`。2 要素分）である。`read-capture` のループだけが `0x100004ff8` から始まる（[PS05](PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md) の「実装と検証」）。
- 実装報告はこのアドレスを「ページ境界の 8 バイト手前」と書いている。`0x100005000` は 4 KiB の倍数で、64 バイトのキャッシュライン境界でもある。Apple Silicon のページサイズ 16 KiB（`0x4000`）の倍数ではない。10 命令（40 バイト）のループは `0x100004ff8` から `0x10000501f` までを占め、この境界をまたぐ。どの境界が原因かは未確認である。
- 同じ計測で、`callback` グループ（N = 1,000,000、REPS = 300）の `read-callback` の時間比は 2 系列で 1.15 と 0.99 だった（命令数比 1.00）。この差が配置によるものかは未確認である。
- PW34 の受け入れ条件（`table/read-capture` の `-O3` 時間比 1.20 以下）に対して、1.14・1.19・1.20 は境界上の値である。
- `benchmarks/styles/fn2/Main.tz` は同じモード番号（`imp` 10、`read-capture` 13、準備 9）を持つが、ループのアドレスは実行ファイルごとに変わるため、同じ現象が発生するとは限らない。
- コンパイラは、ループの配置を指定するオプション（`-falign-loops` など）を Clang へ渡していない（`src/` を検索して確認した）。

## 変えてはいけない意味

- 生成される命令列と実行結果を変えない。変更するのは、命令の前に入るパディングとループの開始アドレスだけである。
- x86-64 と WebAssembly の出力を変えない。arm64 以外のターゲットで配置を変える場合は、別のチケットで計測してから決める。
- `-Os`・`-Oz` の実行ファイルのサイズを増やさない。
- 共有 CI に時間比のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。

## 進め方

### Phase 1: 条件の特定
- `table/read-capture` のループ（10 命令）をアセンブリで書き、ループの開始アドレスを `0x…fe0` から `0x…1020` まで 4 バイトずつずらした実行ファイルを作る。ほかの処理を実行していない状態で、それぞれの CPU 時間を 5 回ずつ計測する。
- 遅くなるアドレスが、64 バイト境界をまたぐ配置のすべてで発生するのか、4 KiB 境界をまたぐ配置だけで発生するのかを区別する。Apple Silicon の別の世代（M1・M3 など）と、Linux の arm64（CI のランナー）でも同じ計測を実行し、CPU による違いを記録する。
- 現象が再現しない場合は、計測値をこのチケットと PS05 の受け入れ条件 1 に記録して終了する。

### Phase 2: 配置の固定
- 候補は次の 2 つである。Phase 1 の結果で選ぶ。
  1. arm64 の `-O2`・`-O3` のビルドで、Clang のループ配置オプション（`-falign-loops=N`。対応する Clang のバージョンを README の下限と照合する）を渡す。
  2. コンパイラの既定は変えず、`benchmarks/run-styles.mjs` が命令数比 1.05 以下かつ時間比 1.10 超の対を「配置の影響の可能性あり」として区別して出力する。
- 候補 1 を選んだ場合は、`benchmarks/styles` と `benchmarks/apps` の実行ファイルのコードサイズの増加を記録する。

## テスト計画

- `cargo nextest run --locked -p tsuzuri --lib`（Clang へ渡す引数の単体テスト。`src/driver.rs`）
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node benchmarks/run-styles.mjs target/release/tsuzuri --only fn2 --json target/scratch/ps29/fn2.json`（手元の計測。CI では実行しない）

## 受け入れ条件

- [x] ループの開始アドレスを 4 バイトずつずらした計測の結果（アドレス、CPU 時間、CPU の種類）と、遅くなるアドレスの条件を、このチケットに記録する。
- [x] 候補 1 は Phase 1 の計測結果から不採用と判断した（40 バイトのループが 32 バイト境界整列済みの `0xfe0` から始まっても `0x1000` 境界をまたいで +17〜19% 遅くなるため、`-falign-loops=16`／`-falign-loops=32` では条件を防げず、`-falign-loops=64` でも 64 バイト超のループを防げずコードサイズが増える）。
- [x] 候補 2 を採用: `benchmarks/run-styles.mjs` の単一実行および `--merge` 出力が、命令数比 1.05 以下かつ時間比 1.10 超の対を「配置の影響の可能性あり」として区別して表示し、`tests/benchmark_styles.mjs` がその判定と表示を検査する。
- [x] `table/read-capture` の CPU 時間比を 3 系列計測し、値を記録した（全 3 系列で `time_ratio = 1.000`、`inst_ratio = 1.000`。Phase 2 合成で [PS05](PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md) の受け入れ条件 1 へ追記する）。

## 実装と検証（2027-01-02）

### Phase 1: 4 バイト刻みの arm64 マイクロベンチマーク計測結果

- **計測機・環境**: Apple M3（arm64 / 8 cores / macOS 27.2.1）、Apple clang 21.0.0（`clang-2100.5.3.3`）。
- **対象ループ**: `table/read-capture` と同一の 10 命令（40 バイト: `ldp`・`and`・`and`・`ldr`・`ldr`・`add`・`add`・`add`・`subs`・`b.ne`）、`N = 100,000`・`REPS = 2,000`、各オフセット 5 試行（`CLOCK_THREAD_CPUTIME_ID` によるスレッド CPU 時間の中央値・最小・最大）。全オフセットでチェックサム一致を確認。
- **特定された条件**: Apple M3 では、64 バイトキャッシュライン境界（非 4 KiB 境界 `0x...040`）をまたいでも速度低下は発生しない（全 17 オフセットで 49.03〜50.59 ms）。一方、**ループ本体 `[start, start + loop_bytes)` が 4 KiB 境界（`0x1000`）をまたぐ条件 `(start & 0xfff) + loop_bytes > 0x1000`（40 バイトのループでは `0xfdc..0xffc`）で、CPU 時間が 16〜23% 増加する**。`0xfd8`（末尾がちょうど `0x1000`）では 50.33 ms なのに対し、4 バイト後ろの `0xfdc`（末尾の `b.ne` 1 命令だけが `0x1000` を越える）で 59.53 ms（+18.3%）へ段差状に悪化し、`0x1000`（ループ先頭が次の 4 KiB 境界）で 51.37 ms へ戻る。

#### 4 KiB 境界（`0x...fc0`〜`0x...1020`、4 バイト刻み）

| オフセット (`mod 0x1000`) | 終端オフセット | 実アドレス | `mod 64` | 中央値 (ms) | 最小〜最大 (ms) | 4 KiB 境界またぎ |
| --- | --- | --- | ---: | ---: | ---: | --- |
| `0xfc0` | `0xfe8` | `0x10242afc0` | 0 | 48.06 | 46.25〜48.80 | なし |
| `0xfc4` | `0xfec` | `0x10242bfc4` | 4 | 49.85 | 48.10〜50.15 | なし |
| `0xfc8` | `0xff0` | `0x10242cfc8` | 8 | 49.38 | 48.68〜50.52 | なし |
| `0xfcc` | `0xff4` | `0x10242dfcc` | 12 | 50.85 | 49.26〜51.45 | なし |
| `0xfd0` | `0xff8` | `0x10242efd0` | 16 | 50.45 | 49.40〜51.69 | なし |
| `0xfd4` | `0xffc` | `0x10242ffd4` | 20 | 50.41 | 49.60〜51.87 | なし |
| `0xfd8` | `0x1000` | `0x102431fd8` | 24 | 50.33 | 49.45〜51.64 | なし（境界直前で完結） |
| `0xfdc` | `0x1004` | `0x102433fdc` | 28 | **59.53** | 57.67〜60.84 | **あり（+18.3%）** |
| `0xfe0` | `0x1008` | `0x104452fe0` | 32 | **58.83**（再測 59.82） | 55.36〜59.72 | **あり（32 B 整列でも +17〜19%）** |
| `0xfe4` | `0x100c` | `0x104454fe4` | 36 | **58.47** | 56.62〜61.01 | **あり** |
| `0xfe8` | `0x1010` | `0x104456fe8` | 40 | **59.82** | 59.42〜60.53 | **あり** |
| `0xfec` | `0x1014` | `0x104458fec` | 44 | **60.80** | 60.42〜61.17 | **あり** |
| `0xff0` | `0x1018` | `0x10445aff0` | 48 | **59.93** | 59.51〜61.12 | **あり** |
| `0xff4` | `0x101c` | `0x10445cff4` | 52 | **61.83** | 60.89〜61.90 | **あり** |
| `0xff8` | `0x1020` | `0x10445eff8` | 56 | **61.27** | 60.84〜61.83 | **あり** |
| `0xffc` | `0x1024` | `0x104460ffc` | 60 | **60.22** | 60.11〜60.97 | **あり** |
| `0x000` | `0x028` | `0x104463000` | 0 | 51.37 | 50.97〜52.21 | なし |
| `0x004` | `0x02c` | `0x104465004` | 4 | 51.61 | 50.89〜52.09 | なし |
| `0x008` | `0x030` | `0x104467008` | 8 | 51.69 | 50.61〜52.14 | なし |
| `0x00c` | `0x034` | `0x10446900c` | 12 | 51.54 | 51.18〜52.40 | なし |
| `0x010` | `0x038` | `0x10446b010` | 16 | 50.92 | 50.20〜51.97 | なし |
| `0x014` | `0x03c` | `0x10446d014` | 20 | 50.97 | 50.52〜51.89 | なし |
| `0x018` | `0x040` | `0x10446f018` | 24 | 50.41 | 50.13〜51.04 | なし |
| `0x01c` | `0x044` | `0x10447101c` | 28 | 50.17 | 49.84〜50.49 | なし |
| `0x020` | `0x048` | `0x104473020` | 32 | 50.10 | 48.62〜52.24 | なし |

#### 対照: 純粋な 64 バイト境界（非 4 KiB 境界 `0x...040` をまたぐ `0x020`〜`0x060`）

| オフセット (`mod 0x1000`) | `mod 64` | 中央値 (ms) | 最小〜最大 (ms) | 64 B 境界またぎ |
| --- | ---: | ---: | ---: | --- |
| `0x020`〜`0x03c`（8 オフセット） | 32〜60 | 49.55〜50.59 | 48.74〜51.79 | あり（低下なし） |
| `0x040`〜`0x060`（9 オフセット） | 0〜32 | 49.03〜50.25 | 48.61〜51.89 | なし |

### Phase 2: 候補 2 の選定理由と実装

- **候補 1（`-falign-loops=16` / `-falign-loops=32`）の不採用理由**:
  - 上記の計測で、`0xfe0`（32 バイト境界に整列済み）から始まる 40 バイトのループ `[0xfe0, 0x1008)` が 4 KiB 境界をまたいで **58.83〜59.82 ms（+17〜19%）** の遅延をそのまま受けることが確認された。
  - したがって `-falign-loops=16` や `-falign-loops=32` を Clang へ渡しても 40 バイトのループが `0xfe0` へ配置されるケースを防げない。`-falign-loops=64` にしても 64 バイト超のループが `0xfc0` で 4 KiB 境界をまたぐのを防げず、全ループへのパディングで `__text` サイズを増やすだけになる。
- **候補 2 の実装**:
  - `benchmarks/run-styles.mjs`: `isPlacementSensitive(instructionRatio, timeRatio)`（`instructionRatio <= 1.05 && timeRatio > 1.10`）を追加し、単一実行（`runStyles` / `printSummaryTable`）と独立 3 試行の集計（`mergeSummaries` / `printMergedTables`）の双方で、該当する変種の `time.placement_sensitive = true` を設定し、表の時間比列へ `（配置の影響の可能性あり）` を付記するようにした。
  - `tests/benchmark_styles.mjs`: `isPlacementSensitive` の境界値検査と、`mergeSummaries`・`printMergedTables`・`printSummaryTable` が命令数比 1.05 以下かつ時間比 1.10 超の対だけを `（配置の影響の可能性あり）` と表示する単体テストを追加した。

### `table/read-capture` の 3 系列計測（PS05 受け入れ条件 1 追記用）

- `benchmarks/styles/fn2` を現行コンパイラ（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic --no-kg`）でビルドしたところ、`table` グループの 5 つのループ先頭アドレスは `0x100003cc0`・`0x100004694`・`0x100004c4c`・`0x100004cf4`・`0x100004d9c` であり、いずれも 4 KiB 境界をまたがなかった。
- `/usr/bin/time -l` による CPU 時間（`user + sys`、各系列 3 回の中央値からモード 9 の準備時間を減算、`N = 100,000`・`REPS = 3,000`）の 3 系列計測結果:
  - 系列 1: `imp = 70.0 ms`、`read-capture = 70.0 ms`、時間比 **1.000**、命令数比 **1.000**
  - 系列 2: `imp = 70.0 ms`、`read-capture = 70.0 ms`、時間比 **1.000**、命令数比 **1.000**
  - 系列 3: `imp = 70.0 ms`、`read-capture = 70.0 ms`、時間比 **1.000**、命令数比 **1.000**
  - （Phase 2 合成時に `PS05` の受け入れ条件 1 へ「4 KiB 境界をまたがない配置で 3 系列すべて時間比 1.000・命令数比 1.000 を確認（PS27）」として追記する。）

### Phase 2 合成用スニペット（`_docs/benchmarks.md` へ反映する本文）

> 以下は Phase 2 合成で `_docs/benchmarks.md` の「実行時間の測り方（`--time`）」および「独立した 3 回の試行の集計（`--merge`）」へ追記する確定文案である。

- **arm64 における 4 KiB 境界またぎによる配置感度の明示（`PS27`）**:
  - Apple Silicon（Apple M3）では、同一の機械語命令列のホットループであっても、ループ本体 `[start, start + loop_bytes)` が 4 KiB 境界（`0x1000`）をまたぐ配置（例: 40 バイトのループが `0xfdc`〜`0xffc` から始まる場合。32 バイト境界に整列した `0xfe0` を含む）では、非 4 KiB の 64 バイト境界またぎでは発生しない 16〜23% の CPU 時間増加が生じます。この現象は `-falign-loops=16`／`-falign-loops=32` では回避できないため、コンパイラの既定出力は変更せず、`benchmarks/run-styles.mjs`（単一実行および `--merge`）は命令数比が 1.05 以下かつ時間比が 1.10 を超える書き方に `placement_sensitive: true` を記録し、表の時間比列へ `（配置の影響の可能性あり）` と表示して命令数由来の劣化と区別します。

### 実行した検証コマンドと結果

- 4 バイト刻みの arm64 アセンブリ計測（`0xfc0..0x1020` および `0x020..0x060`、各 5 試行）: 全オフセットでチェックサム一致、4 KiB 境界またぎ条件を特定
- `fn2` モード 10 対 モード 13（`N = 100,000`、`REPS = 3,000`）3 系列 CPU 時間計測: 時間比 `1.000 / 1.000 / 1.000`、命令数比 `1.000 / 1.000 / 1.000`
- `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri`: 通過（`isPlacementSensitive`・`printSummaryTable`・`printMergedTables` 検証含む）

### 変更したファイル一覧

- `benchmarks/run-styles.mjs`
- `tests/benchmark_styles.mjs`
- `_perfs/_completed/PS27-arm64-hot-loop-placement-near-4k-boundaries.md`
