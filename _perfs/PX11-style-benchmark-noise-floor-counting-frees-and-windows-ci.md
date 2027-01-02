# PX11: 書き方の対のベンチマークで基準の命令数がノイズ以下になる 2 グループの反復回数、`counting` と `measured` の解放回数の差、および Windows の CI での実行

| 項目 | 内容 |
| --- | --- |
| ID | PX11 |
| 分類 | 計測基盤（`benchmarks/styles/cases.mjs` の反復回数、`benchmarks/metrics.mjs` の解放回数の計数、Windows の CI） |
| 優先度 | P2（`push-append` と `fuse-pick` は `-O3` の命令数比が試行によって「ノイズ以下」になり、要素数 N の値を前後比較に使えない。Windows は解放回数を別の方法で数え、CI が `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行しないため、Windows の経路の不具合は実機で実行するまで見つからない） |
| 規模 | M |
| 依存 | [PX09](_completed/PX09-expand-style-benchmarks-build-profiles-and-median-timing.md), [PX10](_completed/PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md) |
| 後続 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [_docs/benchmarks.md](../_docs/benchmarks.md)（「書き方の対のベンチマーク（PX08・PX09）」「Wave 33（`PW33`）の書き方の対の基準記録（`PW33-after`）」）・[PS01](_completed/PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md)・[PS04](_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md) |
| 状態 | todo |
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
- この 2 グループの `-O3` の基準の命令数は、反復全体で 49 万〜72 万である。入力を作るモードの命令数の幅は試行によって 14 万〜100 万で、`push-append` の試行 1 と `fuse-pick` の試行 3 では基準の命令数以上だった（[_docs/benchmarks.md](../_docs/benchmarks.md) の「基準に対する比の分布（`PW33-after`）」）。このため `PW33-after` の記録は、この 2 個の比を 2N の値で比べている。
- 該当する設定は `benchmarks/styles/cases.mjs` の `survey("multi", "push-append", …, { n: 20_000, reps: 2, scaling: true })` と `survey("fuse", "fuse-pick", …, { n: 10_000, reps: 100_000, visitsPerRep: 1, scaling: true })` である。「ノイズ以下」の判定は `benchmarks/run-styles.mjs` の `belowNoise`（基準の中央値が、入力を作るモードの幅 `setupSpread` 以下）で行われる。
- 反復回数（`reps`）はグループごとに 1 つで、基準と書き方に同じ値が使われる。反復回数を書き方ごとに変える変更は、PX09 に含めなかった（[PX09](_completed/PX09-expand-style-benchmarks-build-profiles-and-median-timing.md) の「残した課題」）。
- 再現: ほかのビルドを実行している状態で、`node benchmarks/run-styles.mjs target/release/tsuzuri --only push-append,fuse-pick --opt O3 --json <試行ごとのファイル>` を 3 回実行し、`node benchmarks/run-styles.mjs --merge <3 つのファイル>` で集計する。

### `measured` と `counting` の解放回数の差

- Windows では、共有ライブラリを実行ファイルへ読み込ませて `free` を数える方法が使えない。`benchmarks/metrics.mjs` の `freeCounter` は、プローブを読み込めるホストでは `free_probe.c` の値（`frees: "measured"`、`--allocator system`）を、読み込めないホストでは `--allocator counting` でビルドして `benchmarks/handoff/alloc_stats.c` をリンクした実行ファイルの値（`frees: "counting"`）を返す。
- macOS で両方を測ると、`--quick` の実行で、70 グループの基準と書き方 244 個のうち 8 個の値が違い、どれも `counting` のほうが大きかった。例: `callback/read-callback` は `measured` が 0、`counting` が 1 反復あたり 1,000。
- 原因は、システムのアロケータのビルドでは LLVM が `malloc` と `free` の組を取り除けるためと推定している。IR では確認していない。
- Windows の値を macOS・Linux の値と比べる方法は決めていない。[_docs/benchmarks.md](../_docs/benchmarks.md) は「2 つの値は直接比べません」とだけ書いている。

### Windows の CI と実機

- `.github/workflows/targets-host.yml` の手順「Benchmark correctness and metric records」は `node tests/benchmark_styles.mjs target/release/tsuzuri` と `node tests/benchmark_handoff.mjs target/release/tsuzuri` を実行する（Linux と macOS のホスト）。`.github/workflows/windows-host.yml` が実行するアロケータ関連のテストは `node tests/small_allocator.mjs target/release/tsuzuri.exe` だけで、上の 2 つを実行しない。
- PX10 の受け入れ条件 3「Linux・macOS・Windows の各環境で未対応カウンタによるクラッシュなく JSON が出力される」は、macOS の実機でだけ確認した。命令数を数えられないホストの経路は、macOS の上でホストを `win32` と指定した実行と、手書きの入力のテストで確認している。
- `darwin-arm64` で確認できなかった経路は次のとおりである（[PX10](_completed/PX10-multiplatform-styles-app-residual-profiling-and-fused-simd-check.md) の「`darwin-arm64` で確認できなかったホストの経路」）。
  - Linux: `alloc_probe.c` の `LD_PRELOAD` での読み込み（glibc の `__libc_malloc`・`__libc_calloc`・`__libc_realloc` と `dl_iterate_phdr`）、ELF の `nm -n` の出力の解析、`perf record`・`perf report` の出力の形式、同梱の Clang による 4 つの命令セットのアセンブリの生成。Linux x86-64 と Linux arm64 は、`targets.yml`（`ci:targets` ラベル、または `main` へのマージ後）が上の 2 つのテストを実行する。
  - Windows: `run-styles.mjs` の実機での実行、`alloc_stats.c` のリンク（`--allocator counting --link`）、スタックオーバーフローで完了しない書き方の分類。

## 変えてはいけない意味

- グループ名・書き方の名前・チェックサム・記録キー（suite `styles-<条件>`、workload `<グループ>-x2`）を変えない。`PW33-after` の記録と、命令/要素（`fuse-pick` は 1 反復あたり）の値を同じ定義で比べられること。
- 記録の `frees` の種別（`measured`／`counting`）を保ち、2 つの値を同じ列の値として混在させない。
- 共有 CI に速度のしきい値を追加しない（[AGENTS.md](../AGENTS.md)）。Windows の CI に追加するのは、チェックサムの一致と JSON の形の検査だけである。

## 進め方

### Phase 1: 基準と書き方で別々の反復回数
- `benchmarks/styles/cases.mjs` の `survey` に、基準だけの反復回数（または書き方ごとの反復回数）を指定できる項目を追加し、`run-styles.mjs` が命令/要素と時間/要素を、それぞれの反復回数で割って計算するようにする。
- `push-append` と `fuse-pick` の基準の反復回数を、基準の命令数が入力を作るモードの命令数の幅（観測値は最大 100 万）を上回る値にする。書き方の側の命令数は PS01・PS04 で変わるので、統合後のコンパイラで書き方の側の値も同じ基準で確認する。
- `tests/benchmark_styles.mjs` に、反復回数が別々のグループの命令/要素の計算を検査するケースを追加する。

### Phase 2: `counting` と `measured` の差の原因と規約
- 値が違う 8 個の書き方を `--allocator system` と `--allocator counting` で `--emit llvm` し、確保と解放の組が残るか消えるかを比べる。確認した原因を [_docs/benchmarks.md](../_docs/benchmarks.md) に書く。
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

- [ ] `push-append` と `fuse-pick` で、独立 3 試行を `--merge` した結果の `-O3` の命令数比に「ノイズ以下」が出ず、3 試行のすべてで基準の命令数（反復全体）が入力を作るモードの命令数の幅を上回る。結果が [_docs/benchmarks.md](../_docs/benchmarks.md) に記録される。
- [ ] 反復回数を変えたグループの基準の命令/要素（または命令/反復）が、変更前の `PW33-after` の値と試行の幅の範囲で一致する。
- [ ] `measured` と `counting` で値が違う書き方について、IR で確認した原因と、Windows の解放回数の扱いが [_docs/benchmarks.md](../_docs/benchmarks.md) に記録される。
- [ ] Windows の CI が `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行して成功し、追加した手順の所要時間がこのチケットに記録される。
- [ ] PX10 の受け入れ条件 3 について、Windows のランナーで JSON が出力された結果が記録される。
