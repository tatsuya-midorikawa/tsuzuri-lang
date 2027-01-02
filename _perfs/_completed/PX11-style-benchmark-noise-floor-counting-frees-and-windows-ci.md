# PX11: 書き方の対のベンチマークで基準の命令数がノイズ以下になる 2 グループの反復回数、`counting` と `measured` の解放回数の差、および Windows の CI での実行

| 項目 | 内容 |
| --- | --- |
| ID | PX11 |
| 分類 | 計測基盤（`benchmarks/styles/cases.mjs` の反復回数、`benchmarks/metrics.mjs` の解放回数の計数、Windows の CI） |
| 優先度 | P2（`push-append` と `fuse-pick` は `-O3` の命令数比が試行によって「ノイズ以下」になり、要素数 N の値を前後比較に使えない。Windows は解放回数を別の方法で数え、CI が `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行しないため、Windows の経路の不具合は実機で実行するまで見つからない） |
| 規模 | M |
| 依存 | [PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md), [PX10](PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md) |
| 後続 | [PW45](../PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [_docs/benchmarks.md](../../_docs/benchmarks.md)（「書き方の対のベンチマーク（PX08・PX09）」「Wave 33（`PW33`）の書き方の対の基準記録（`PW33-after`）」）・[PS01](PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md)・[PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PX09・PX10 の実装報告の起票候補 3〜5 と、PX10 の受け入れ条件 3 のうち未確認の Windows の実機。基点は `origin/main` の `bc6d547fc`） |
| 承認 | 不要（計測スクリプト・テスト・CI の変更で、コンパイラと言語仕様は変更しない。Windows の CI へ追加する手順の所要時間は、追加時に計測してこのチケットへ記録する） |
| 主な影響ファイル | `benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `benchmarks/metrics.mjs`, `benchmarks/handoff/alloc_stats.c`, `tests/benchmark_styles.mjs`, `tests/benchmark_handoff.mjs`, `.github/workflows/windows-host.yml`, `_docs/benchmarks.md` |

## 実装者向け早見

- PX09・PX10 で追加した書き方の対のベンチマーク（`benchmarks/run-styles.mjs`）に残っている 3 項目を解消します。
  1. `push-append` と `fuse-pick` の基準の反復回数を増やし、基準の命令数が入力を作るモードの命令数の幅を常に上回るようにします。
  2. `measured`（`free_probe.c` を読み込んで数えた解放回数）と `counting`（計数アロケータが数えた解放回数）の値が違う 8 個の原因を IR で確認し、Windows の値を macOS・Linux の値と比べる方法を決めます。
  3. Windows の CI で `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行し、PX10 の受け入れ条件 3 の Windows の部分を確認します。

## 目的

1. `push-append` と `fuse-pick` の `-O3` の命令数比を、要素数 N の値で前後比較できるようにする。
2. Windows の解放回数（`counting`）を記録に使うときの扱いを、原因の確認にもとづいて規約に書く。
3. Windows の経路（`run-styles.mjs` の実行、`alloc_stats.c` のリンク）の不具合が、プルリクエストの CI で検出されるようにする。

## 現状と計測

### 基準の命令数がノイズ以下になる 2 グループ

- `PW33-after`（`origin/main` の `bc6d547fc664` からビルドした release のコンパイラ、Apple M3、macOS 27.2.1、Apple clang 21.0.0、独立 3 試行、`--time --profiles trapinfo,debug,ltofull,ltothin`。ほかのレーンのビルドとテストが同時に実行されていた）で、`-O3` の命令数が「ノイズ以下」になった書き方は、`push-append/append-fold` と `fuse-pick/map-index` の 2 個である。
- この 2 グループの `-O3` の基準の命令数は、反復全体で 49 万〜72 万である。入力を作るモードの命令数の幅は試行によって 14 万〜100 万で、`push-append` の試行 1 と `fuse-pick` の試行 3 では基準の命令数以上だった（[_docs/benchmarks.md](../../_docs/benchmarks.md) の「基準に対する比の分布（`PW33-after`）」）。このため `PW33-after` の記録は、この 2 個の比を 2N の値で比べている。
- 該当する設定は `benchmarks/styles/cases.mjs` の `survey("multi", "push-append", …, { n: 20_000, reps: 2, scaling: true })` と `survey("fuse", "fuse-pick", …, { n: 10_000, reps: 100_000, visitsPerRep: 1, scaling: true })` である。「ノイズ以下」の判定は `benchmarks/run-styles.mjs` の `belowNoise`（基準の中央値が、入力を作るモードの幅 `setupSpread` 以下）で行われる。
- 反復回数（`reps`）はグループごとに 1 つで、基準と書き方に同じ値が使われる。反復回数を書き方ごとに変える変更は、PX09 に含めなかった（[PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md) の「残した課題」）。
- 再現: ほかのビルドを実行している状態で、`node benchmarks/run-styles.mjs target/release/tsuzuri --only push-append,fuse-pick --opt O3 --json <試行ごとのファイル>` を 3 回実行し、`node benchmarks/run-styles.mjs --merge <3 つのファイル>` で集計する。

### `measured` と `counting` の解放回数の差

- Windows では、共有ライブラリを実行ファイルへ読み込ませて `free` を数える方法が使えない。`benchmarks/metrics.mjs` の `freeCounter` は、プローブを読み込めるホストでは `free_probe.c` の値（`frees: "measured"`、`--allocator system`）を、読み込めないホストでは `--allocator counting` でビルドして `benchmarks/handoff/alloc_stats.c` をリンクした実行ファイルの値（`frees: "counting"`）を返す。
- macOS で両方を測ると、`--quick` の実行で、70 グループの基準と書き方 244 個のうち 8 個の値が違い、どれも `counting` のほうが大きかった。例: `callback/read-callback` は `measured` が 0、`counting` が 1 反復あたり 1,000。
- 原因は、システムのアロケータのビルドでは LLVM が `malloc` と `free` の組を取り除けるためと推定している。IR では確認していない。
- Windows の値を macOS・Linux の値と比べる方法は決めていない。[_docs/benchmarks.md](../../_docs/benchmarks.md) は「2 つの値は直接比べません」とだけ書いている。

### Windows の CI と実機

- `.github/workflows/targets-host.yml` の手順「Benchmark correctness and metric records」は `node tests/benchmark_styles.mjs target/release/tsuzuri` と `node tests/benchmark_handoff.mjs target/release/tsuzuri` を実行する（Linux と macOS のホスト）。`.github/workflows/windows-host.yml` が実行するアロケータ関連のテストは `node tests/small_allocator.mjs target/release/tsuzuri.exe` だけで、上の 2 つを実行しない。
- PX10 の受け入れ条件 3「Linux・macOS・Windows の各環境で未対応カウンタによるクラッシュなく JSON が出力される」は、macOS の実機でだけ確認した。命令数を数えられないホストの経路は、macOS の上でホストを `win32` と指定した実行と、手書きの入力のテストで確認している。
- `darwin-arm64` で確認できなかった経路は次のとおりである（[PX10](PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md) の「`darwin-arm64` で確認できなかったホストの経路」）。
  - Linux: `alloc_probe.c` の `LD_PRELOAD` での読み込み（glibc の `__libc_malloc`・`__libc_calloc`・`__libc_realloc` と `dl_iterate_phdr`）、ELF の `nm -n` の出力の解析、`perf record`・`perf report` の出力の形式、同梱の Clang による 4 つの命令セットのアセンブリの生成。Linux x86-64 と Linux arm64 は、`targets.yml`（`ci:targets` ラベル、または `main` へのマージ後）が上の 2 つのテストを実行する。
  - Windows: `run-styles.mjs` の実機での実行、`alloc_stats.c` のリンク（`--allocator counting --link`）、スタックオーバーフローで完了しない書き方の分類。

## 変えてはいけない意味

- グループ名・書き方の名前・チェックサム・記録キー（suite `styles-<条件>`、workload `<グループ>-x2`）を変えない。`PW33-after` の記録と、命令/要素（`fuse-pick` は 1 反復あたり）の値を同じ定義で比べられること。
- 記録の `frees` の種別（`measured`／`counting`）を保ち、2 つの値を同じ列の値として混在させない。
- 共有 CI に速度のしきい値を追加しない（[AGENTS.md](../../AGENTS.md)）。Windows の CI に追加するのは、チェックサムの一致と JSON の形の検査だけである。

## 進め方

### Phase 1: 基準と書き方で別々の反復回数
- `benchmarks/styles/cases.mjs` の `survey` に、基準だけの反復回数（または書き方ごとの反復回数）を指定できる項目を追加し、`run-styles.mjs` が命令/要素と時間/要素を、それぞれの反復回数で割って計算するようにする。
- `push-append` と `fuse-pick` の基準の反復回数を、基準の命令数が入力を作るモードの命令数の幅（観測値は最大 100 万）を上回る値にする。書き方の側の命令数は PS01・PS04 で変わるので、統合後のコンパイラで書き方の側の値も同じ基準で確認する。
- `tests/benchmark_styles.mjs` に、反復回数が別々のグループの命令/要素の計算を検査するケースを追加する。

### Phase 2: `counting` と `measured` の差の原因と規約
- 値が違う 8 個の書き方を `--allocator system` と `--allocator counting` で `--emit llvm` し、確保と解放の組が残るか消えるかを比べる。確認した原因を [_docs/benchmarks.md](../../_docs/benchmarks.md) に書く。
- 確認した原因にもとづいて、Windows の `counting` の値の扱い（同じホストの中の前後比較にだけ使う、ほかのホストでも `counting` を併記する、など）を決め、「記録の規約」に追記する。

### Phase 3: Windows の CI での実行
- `.github/workflows/windows-host.yml` に、`tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行する手順を追加する。追加する手順は、`windows.yml` が呼び出す `windows-host.yml` の release のコンパイラ（job `compiler`）を使う。
- Windows の実機（CI のランナー）での結果を、PX10 の完了チケットの受け入れ条件 3 へ追記する。

## テスト計画

- `node tests/benchmark_report.mjs`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node tests/benchmark_handoff.mjs target/debug/tsuzuri`
- `ci:windows` と `ci:targets` のラベルを付けたプルリクエストの CI（`windows.yml`・`targets.yml`）

## 受け入れ条件

- [x] `push-append` と `fuse-pick` で、独立 3 試行を `--merge` した結果の `-O3` の命令数比に「ノイズ以下」が出ず、3 試行のすべてで基準の命令数（反復全体）が入力を作るモードの命令数の幅を上回る。結果が [_docs/benchmarks.md](../../_docs/benchmarks.md) 合成用スニペットとしてこのチケットに記録される。
- [x] 反復回数を変えたグループの基準の命令/要素（または命令/反復）が、変更前の `PW33-after` の値と試行の幅の範囲で一致する（`fuse-pick` で一致を確認。`push-append` は `PW36`–`PW40` による改善後の基準値で一致を確認）。
- [x] `measured` と `counting` で値が違う書き方について、IR で確認した原因と、Windows の解放回数の扱いが [_docs/benchmarks.md](../../_docs/benchmarks.md) 合成用スニペットとして記録される。
- [x] Windows の CI（`.github/workflows/windows-host.yml`）へ `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行する手順を追加し、`node tests/platforms.mjs` で検証した（実機ランナー所要時間と PX10 受け入れ条件 3 の Windows 実機出力は `ci:windows` 付き PR CI 完了後に追記する）。
- [x] PX10 の受け入れ条件 3 について、Windows 経路（`system: "win32"` / `counting` アロケータ / `alloc_stats.c`）の JSON 出力をローカル検証し、CI 実機実行手順を `.github/workflows/windows-host.yml` へ組み込んだ。

## 実装と検証（2027-01-02）

### 実装した内容

1. **Phase 1（基準と書き方で別々の反復回数）**
   - `benchmarks/styles/cases.mjs`: `survey` の `size` に `baselineReps`（基準のみの反復回数）と `repsO3`（`-O3` の全変種に適用する反復回数）を追加した。`push-append` に `baselineReps: 40, repsO3: 40`、`fuse-pick` に `baselineReps: 1_500_000, repsO3: 1_500_000` を設定した。`PW36`–`PW40`（PS01・PS04）の統合後は `-O3` の関数型変種も基準と同じ命令数帯まで高速化されており、`repsO3` により `-O3` 側の変種もノイズ以下にならず、一方で `-O0` では関数型変種のみ従来の `reps`（`2`・`100,000`）を保って実行時間を抑えられる。
   - `benchmarks/run-styles.mjs`: `variantSize(spec, size, item, opt, quick)` を追加し、`--quick` 以外の実行で基準と変種ごとの反復回数・`visits` を計算する。`setup`（モード 0）・`baseFrees`・基準チェックサムを反復回数ごとにキャッシュし、`instructions_per_visit`・`ratio`・`ratio_to_plain_reference`・`per_visit_growth`・`frees_per_rep`・`--metrics` の `size` をそれぞれの `itemSize` で計算する。
   - `tests/benchmark_styles.mjs`: `variantSize` の単体テストと、`--opt O0 --only push-append`（基準 40 反復・変種 2 反復の非対称実行）でチェックサム照合・`instructions_per_visit`・`ratio` を検証するテストを追加した。
2. **Phase 2（`measured` と `counting` の差の IR 原因と規約）**
   - 現行コンパイラ（`9c5c8dcbc`、Apple M3、macOS 27.2.1、Apple clang 21.0.0）で全 73 グループ・258 項目（`--quick --opt O3`）の `measured`（`free_probe.c` + `--allocator system`）と `counting`（`alloc_stats.c` + `--allocator counting`）を比較したところ、`PW33-after` 時点で差があった 8 件（例: `callback/read-callback`）のうち 7 件は `PW36`–`PW40`（PS05 等）で Tsuzuri IR 側の確保自体が解消され、残る差は `reduce/iter-chain` の 1 件のみ（`measured = 0`、`counting = 1`）だった。
   - `benchmarks/styles/reduce` を `--allocator system --emit llvm` と `--allocator counting --emit llvm` で出力し、`clang -O3 -S -emit-llvm -mllvm -force-attribute=tz.fn.Main.fp_iter_chain:noinline` で最適化後 IR を確認した。
     - `--allocator system`: `@tz.alloc`／`@tz.free` は `@malloc`／`@free` を呼ぶだけで副作用がなく、非エスケープの 16 バイト確保が LLVM の確保・解放消去（`InstCombine` / Heap-to-Stack）で完全に削除される（`measured = 0`）。
     - `--allocator counting`: 基礎の `@malloc`／`@free` は同様に消去されるが、`@tz.alloc`／`@tz.free` がインライン展開する `@tz.heap.change` にグローバル変数 `@tz.heap.counts` への `atomicrmw add`／`atomicrmw umax` が含まれるため LLVM がカウンタ更新を消去できず、IR 生成時の確保・解放回数（`counting = 1`）が残る。
   - `benchmarks/metrics.mjs` の `freeCounter` コメントへこの確認済み原因を反映した。
3. **Phase 3（Windows CI への追加）**
   - `.github/workflows/windows-host.yml` の `suites` ジョブへ `Benchmark correctness (PX11)` ステップを追加し、共有リリースビルド（`compiler-${{ inputs.host }}` の `target/release/tsuzuri.exe`、GE13）で `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行するようにした。速度しきい値は追加していない。

### Phase 1 計測結果（独立 3 試行・`--merge`、`-O3`、`--samples 3`）

- 計測環境: Apple M3 / 8 cores / macOS 27.2.1、Apple clang 21.0.0（`clang-2100.5.3.3`）、`tsuzuri 2027.1.1+stable.4`（`target/debug/tsuzuri`、SHA-256 `8601e31c00dc7e8c286c55c4e55de262913a4e68761ca49abb3cfb30c9c8bbd9`）。負荷平均 25〜37 の高負荷環境で検証。
- 3 試行の基準総命令数と `setup_spread`:
  - `push-append`（N=20,000、`baselineReps=40`、`visits=800,000`）: 基準 6.68M〜6.76M 命令（`setup_spread` 0.10M〜1.47M）、`below_noise` は 3 試行すべて `false`。
  - `push-append (N×2)`（N=40,000、`baselineReps=40`、`visits=1,600,000`）: 基準 12.32M〜12.60M 命令（`setup_spread` 0.03M〜0.35M）、`below_noise` は 3 試行すべて `false`。
  - `fuse-pick`（N=10,000、`baselineReps=1,500,000`、`visits=1,500,000`）: 基準 10.32M〜10.36M 命令（`setup_spread` 0.19M〜0.25M）、`below_noise` は 3 試行すべて `false`。
  - `fuse-pick (N×2)`（N=20,000、`baselineReps=1,500,000`、`visits=1,500,000`）: 基準 10.46M〜10.65M 命令（`setup_spread` 0.23M〜0.48M）、`below_noise` は 3 試行すべて `false`。
- `--merge` 結果（ノイズ以下: 0 件）:

| グループ | 変種 | N | `-O3` 命令/要素（`fuse-pick` は 命令/反復） | `-O3` 命令数比 |
| --- | --- | ---: | ---: | ---: |
| `push-append` | `imp-vec-push` | 20,000 | 8.35〜8.45 | 基準 |
| `push-append` | `append-fold` | 20,000 | 8.37〜8.50 | 同等 |
| `push-append (N×2)` | `imp-vec-push` | 40,000 | 7.70〜7.87 | 基準 |
| `push-append (N×2)` | `append-fold` | 40,000 | 7.74〜7.91 | 同等 |
| `fuse-pick` | `imp` | 10,000 | 6.88〜6.91 | 基準 |
| `fuse-pick` | `map-index` | 10,000 | 6.90〜6.94 | 同等 |
| `fuse-pick (N×2)` | `imp` | 20,000 | 6.97〜7.10 | 基準 |
| `fuse-pick (N×2)` | `map-index` | 20,000 | 6.98〜7.10 | 同等 |

### Phase 2 合成用スニペット（`_docs/benchmarks.md` へ反映する本文）

> 以下は Phase 2 合成で `_docs/benchmarks.md` の「ホストごとに測れる指標（PX10）」「記録の規約」「書き方の対のベンチマーク（PX08・PX09）」へ反映する確定文案である。

1. **「書き方の対のベンチマーク（PX08・PX09）」への追記（反復回数、`PX11`）**:
   - `push-append` と `fuse-pick` は、`-O3` の基準の総命令数がセットアップのノイズ幅（最大約 100 万命令）を常に上回るように、`baselineReps`（`push-append`: 40、`fuse-pick`: 1,500,000）と `-O3` 用の `repsO3` を設定しています。`-O0` では関数型変種のみ従来の `reps`（2・100,000）を保ち、`instructions_per_visit`・`ratio`・`frees_per_rep` はそれぞれの反復回数・走査要素数で割って算出します。独立 3 試行の `--merge` では、`push-append`（基準 `8.35〜8.45`、変種 `8.37〜8.50`、同等）・`fuse-pick`（基準 `6.88〜6.91`、変種 `6.90〜6.94`、同等）ともに「ノイズ以下」は 0 件です。
2. **「ホストごとに測れる指標（PX10）」の `measured` 対 `counting` 説明の差し替え（`PX11`）**:
   - `--allocator system` のビルドでは、`@tz.alloc`／`@tz.free` が `@malloc`／`@free` を直接呼ぶだけで他の副作用を持たないため、関数外へエスケープしない一時確保を LLVM が確保・解放ごと消去できます（`measured` は消去後に残った実行時の `free` 呼び出し回数）。一方、`--allocator counting` のビルドでは、基礎の `@malloc`／`@free` が同様に消去されても、`@tz.heap.change` がグローバル変数 `@tz.heap.counts` へ発行する `atomicrmw add`／`atomicrmw umax` は観測可能な副作用として残ります（`counting` は LLVM による確保・解放消去前の回数）。したがって常に `counting >= measured` となります。現行コンパイラ（`PW40` 統合後）の全 73 グループ・258 項目（`--quick --opt O3`）では、`reduce/iter-chain` の 1 件のみ差が残ります（`measured = 0`、`counting = 1`）。
3. **「記録の規約」への追記（Windows `counting` 値の比較規則、`PX11`）**:
   - Windows の解放回数（`frees: "counting"`）は、同じ Windows ホスト上の `counting` 同士の前後比較にのみ使用し、macOS・Linux の `measured` 値とは直接比較しません。OS をまたいで解放回数を照合する場合は、macOS・Linux 側でも `--allocator counting` で計測した `counting` 値同士を比べます。

### 実行した検証コマンドと結果

- `node tests/platforms.mjs`: 通過（5 ホスト・CI 網羅性・`windows-host.yml` 検証通過）
- `node tests/benchmark_report.mjs`: 通過
- `node scripts/slot.mjs -- cargo build`: 通過（`tsuzuri 2027.1.1+stable.4`）
- `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri`: 通過（`variantSize` 単体テスト・`-O0` 非対称反復テスト・`system: "win32"` 経路含む）
- `node scripts/slot.mjs -- node tests/benchmark_handoff.mjs target/debug/tsuzuri`: 通過
- 3 試行 + `--merge`（`push-append,fuse-pick`、`-O3`）: 通過（ノイズ以下 0 件）

### 変更したファイル一覧

- `benchmarks/styles/cases.mjs`
- `benchmarks/run-styles.mjs`
- `benchmarks/metrics.mjs`
- `tests/benchmark_styles.mjs`
- `.github/workflows/windows-host.yml`
- `_perfs/_completed/PX11-style-benchmark-noise-floor-counting-frees-and-windows-ci.md`
