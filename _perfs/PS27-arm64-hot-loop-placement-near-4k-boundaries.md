# PS27: arm64 で同じ命令列のループが 4 KiB 境界の直前から始まると 14〜20% 遅くなる現象の原因の特定と配置の固定

| 項目 | 内容 |
| --- | --- |
| ID | PS27 |
| 分類 | 実行速度（arm64 の機械語でのホットループの開始アドレス。命令数は変わらない） |
| 優先度 | P2（PS05 の受け入れ条件 1「`table/read-capture` の時間比 1.10 以下」が、命令数比 1.00 のまま時間比 1.14〜1.20 で未達になっている。同じ現象は、処理と関係のないコードの追加でどのループにも発生し得るため、時間比で判定する受け入れ条件の再現性が下がる） |
| 規模 | S |
| 依存 | [PS05](_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md), ([PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md)) |
| 後続 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md)（2.9 節のプローブ `fn2`）・[PX09](_completed/PX09-expand-style-benchmarks-build-profiles-and-median-timing.md)・[PX11](PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md) |
| 状態 | todo |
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

- 計測条件: Apple Silicon（arm64）、macOS 27.2。dev プロファイルのコンパイラで、[fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md) 2.9 節のプローブ `fn2` を `tsuzuri build -O3` でビルドした。時間は user + sys の CPU 時間の中央値、命令数は `/usr/bin/time -l` の `instructions retired` の中央値（3 回）である。準備だけのモード（`table` はモード 9）の値を引いてから、基準 `imp`（モード 10）との比を計算した。ほかのレーンのビルドが同じマシンで実行されていたため、時間比は数 % 変動する。
- 再現: `fn2 13 100000 3000`（`read-capture`）と `fn2 10 100000 3000`（`imp`）の CPU 時間を比べる（N = 100,000、REPS = 3,000）。

  | 書き方 | 時間比 | 命令数比 |
  | --- | --- | --- |
  | `read-capture` | 1.14・1.20・1.19（3 系列） | 1.00 |
  | `read-capture`（処理と関係のない `match` の分岐を 1 つ追加して配置をずらしたプログラム） | 1.02・0.99 | – |
  | `fold-capture` / `own-capture` | 1.00 / 0.98 | 1.00 / 1.00 |
  | `let-capture` | 1.02 | 1.01 |

- 5 つの書き方のループは、PS05 の実装後の実行ファイルで同じ 10 命令（`ldp`・`and`・`and`・`ldr`・`ldr`・`add`・`add`・`add`・`subs`・`b.ne`。2 要素分）である。`read-capture` のループだけが `0x100004ff8` から始まる（[PS05](_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md) の「実装と検証」）。
- 実装報告はこのアドレスを「ページ境界の 8 バイト手前」と書いている。`0x100005000` は 4 KiB の倍数で、64 バイトのキャッシュライン境界でもある。Apple Silicon のページサイズ 16 KiB（`0x4000`）の倍数ではない。10 命令（40 バイト）のループは `0x100004ff8` から `0x10000501f` までを占め、この境界をまたぐ。どの境界が原因かは未確認である。
- 同じ計測で、`callback` グループ（N = 1,000,000、REPS = 300）の `read-callback` の時間比は 2 系列で 1.15 と 0.99 だった（命令数比 1.00）。この差が配置によるものかは未確認である。
- PW34 の受け入れ条件（`table/read-capture` の `-O3` 時間比 1.20 以下）に対して、1.14・1.19・1.20 は境界上の値である。
- `benchmarks/styles/fn2/Main.tz` は同じモード番号（`imp` 10、`read-capture` 13、準備 9）を持つが、ループのアドレスは実行ファイルごとに変わるため、同じ現象が発生するとは限らない。
- コンパイラは、ループの配置を指定するオプション（`-falign-loops` など）を Clang へ渡していない（`src/` を検索して確認した）。

## 変えてはいけない意味

- 生成される命令列と実行結果を変えない。変更するのは、命令の前に入るパディングとループの開始アドレスだけである。
- x86-64 と WebAssembly の出力を変えない。arm64 以外のターゲットで配置を変える場合は、別のチケットで計測してから決める。
- `-Os`・`-Oz` の実行ファイルのサイズを増やさない。
- 共有 CI に時間比のしきい値を追加しない（[AGENTS.md](../AGENTS.md)）。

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

- [ ] ループの開始アドレスを 4 バイトずつずらした計測の結果（アドレス、CPU 時間、CPU の種類）と、遅くなるアドレスの条件を、このチケットに記録する。
- [ ] 候補 1 を選んだ場合: arm64 の `-O3` のビルドで Clang へ渡す引数にループ配置のオプションが含まれ、x86-64・`wasm32`・`wasm64`・`-Os`・`-Oz` のビルドには含まれないことを、`src/driver.rs` の単体テストが検査する。
- [ ] 候補 1 を選んだ場合: プローブ `fn2` の `read-capture`（`fn2 13 100000 3000`）の逆アセンブルで、ホットループの開始アドレスが Phase 1 で特定した条件に当たらない。処理と関係のない `match` の分岐を 0 個から 4 個まで追加した 5 つのプログラムのすべてで同じ結果になる。
- [ ] 候補 1 を選んだ場合: `benchmarks/styles` の全プログラムの `-O3` の実行ファイルについて、`__text` セクションのサイズの変更前後の値を記録する。
- [ ] 候補 2 を選んだ場合: `benchmarks/run-styles.mjs` の出力が、命令数比 1.05 以下かつ時間比 1.10 超の対を区別して表示し、`tests/benchmark_styles.mjs` がその表示を検査する。
- [ ] ほかの処理を実行していない状態で `table/read-capture` の時間比を 3 系列計測し、値を PS05 の受け入れ条件 1 に追記する（CI のしきい値にはしない）。
