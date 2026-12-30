# PX10: マルチプラットフォーム計測、アプリ規模ベンチマークの確保箇所・関数別残差プロファイル、および融合ループ SIMD 逆アセンブル機械検査

| 項目 | 内容 |
| --- | --- |
| ID | PX10 |
| 分類 | 計測基盤（Linux／Windows スタイル計測・アプリ残差プロファイリング・融合ループ SIMD 機械検査） |
| 優先度 | P1（macOS `arm64` 以外のターゲット固有差、アプリ規模ベンチマークの 1.2〜1.4 倍差の内訳、および融合ループの自動ベクトル化デグレを検出可能にする） |
| 規模 | M |
| 依存 | ([PX09](PX09-expand-style-benchmarks-build-profiles-and-median-timing.md)) |
| 後続 | [PW33](../PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-N06、FP-N11、FP-N13）・[PX07](PX07-owned-handoff-and-drop-measurement.md)・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md) |
| 親 | [PW33](../PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N06, FP-N11, FP-N13 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（計測スクリプトおよび逆アセンブル検証オプションの追加のみ） |
| 主な影響ファイル | `benchmarks/run-styles.mjs`, `benchmarks/run-handoff.mjs`, `benchmarks/assembly.mjs`, `benchmarks/metrics.mjs`, `benchmarks/styles/cases.mjs`, `benchmarks/handoff/alloc_probe.c`, `benchmarks/handoff/alloc_stats.c`, `tests/benchmark_handoff.mjs`, `tests/benchmark_styles.mjs`, `tests/benchmark_report.mjs`, `docs/benchmarks.md`, `README.md` |

## 実装者向け早見

- 次の 3 つの計測・検査ギャップを埋めます。
  1. **FP-N06**: `run-styles.mjs` を Linux x86-64（`perf stat` 命令数および壁時計時間）と Windows x64（壁時計時間・解放回数）でも同一スキーマで実行・記録できるように整備する。
  2. **FP-N11**: `benchmarks/algorithm` の関数型実装（`deflate` 約 244 回確保・命令比 1.38、`regex` 命令比 1.30、`dijkstra` 命令比 1.67）について、呼び出し元サイト別の確保回数・確保バイト数と関数別の命令数／サンプル内訳を集計するプロファイルモードを `run-handoff.mjs` に追加する。
  3. **FP-N13**: 単独の `Array.sum`（専用 SIMD カーネル呼び出し）だけでなく、融合後のインラインループ（`Array.map |> Array.sum`・`Array.map |> Array.max`・`Array.map` 出力構築など）の逆アセンブル結果にターゲット別の SIMD ベクトル命令（NEON／SSE2／AVX2／`simd128`）が含まれるかを機械検査するオプションを追加する。

## 目的

1. x86-64 System V / Win64 ABI（複合型戻り値やスタック環境配置）でのスタイル間性能差を再現性よく計測する。
2. アプリ規模ベンチマークで残っている関数型オーバーヘッドの支配的関数・確保サイトを定量化する。
3. FP-D19 や FP-L01 のような「融合は成立したが自動ベクトル化が止まった」デグレを逆アセンブル検査で即座に検知できるようにする。

## 変えてはいけない意味

- 共有 CI ランナーに実行時間の合否しきい値を導入しないこと。またホストのハードウェア性能カウンタが利用できない環境（コンテナや Windows）では命令数列を `null` として時間・解放回数・SIMD 検査のみをエラーなく出力すること。

## 進め方

### Phase 1: Linux／Windows 対応スタイル計測とアプリ残差プロファイラ（FP-N06、FP-N11）
- `benchmarks/metrics.mjs` の Linux `perf stat` と、どのホストでも使える時間の計測を `run-styles.mjs` に接続する。Windows は `free_probe.c` を実行ファイルへ読み込めないので、解放回数は計数アロケータ（`--allocator counting`）の値を使う（2026-12-31 に実装に合わせて書き換えた。起票時は「Windows 時間・解放プローブ連携」）。
- `benchmarks/run-handoff.mjs` に確保サイト別集計プローブと関数別シンボル集計を追加する。

### Phase 2: 融合後ループの SIMD ベクトル命令検査（FP-N13）
- `benchmarks/assembly.mjs` を用いて、指定した融合バリアントの生成機械語にベクトルレジスタ命令が出現するかを判定・記録する `--check-simd` オプションを `run-styles.mjs` に追加する。

## テスト計画

- `node tests/benchmark_handoff.mjs target/debug/tsuzuri`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `run-handoff.mjs` が `deflate`・`regex`・`dijkstra` の関数型実装における上位確保サイトと関数別内訳を出力する。（`--profile`。macOS で実測した表を `docs/benchmarks.md` の「関数型実装の確保箇所と関数別の内訳（PX10）」に載せた）
- [x] `run-styles.mjs --check-simd` が融合済みベクトル化バリアントとスカラ落ちバリアント（現状の `max/map-max` 等）を正確に識別する。（`max/map-max` は `avx2` と `simd128` でスカラ落ち、同じ計算の `max/map-fold-max` はベクトル化と判定する。10 グループ・36 個の結果は `docs/benchmarks.md` の表のとおり）
- [ ] Linux・macOS・Windows の各環境で未対応カウンタによるクラッシュなく JSON が出力される。（macOS は実機で確認した。命令数を数えられないホストの経路は、macOS の上でホストを Windows と指定した実行で確認した。Linux と Windows の実機では実行していない。Linux x86-64 と Linux arm64 は、`targets.yml`（`ci:targets` ラベル、または `main` へのマージ後）が `tests/benchmark_styles.mjs` と `tests/benchmark_handoff.mjs` を実行する。Windows の CI は、この 2 つのテストを実行しない）

## 決定事項

- **D1（検査の対象）**: `--check-simd` は、実行ファイルの逆アセンブルではなく、同じ LLVM IR から `clang -O3 -S` で作ったアセンブリを調べる。実行ファイルでは、書き方ごとの関数が呼び出し元の `run` へインライン展開されて、ほかの書き方のループと区別できないため。`-mllvm -force-attribute=tz.fn.Main.<関数>:noinline` で、検査する関数だけをインライン展開の対象から外す。1 つの IR から 4 つの命令セットのアセンブリを作れるので、検査のためのクロスビルドとリンクが要らない。
- **D2（`simd128`）**: 64 ビットのホスト用の IR を `--target=wasm64 -msimd128` でコンパイルする。`benchmarks/styles` のプログラムは `Env.args` を使うので、`--target wasm32 --emit llvm` ではビルドできない（E2000）。
- **D3（判定の規則）**: ループの中に、ベクトルレジスタの複数のレーンで演算する命令が 1 つ以上あれば「ベクトルのループ」と数える。ベクトルレジスタの移動・ロード・ストア・定数の設定と、スカラの値のための命令（AArch64 の `cnt.8b`・`uaddlv.8b`、x86 の同じレジスタ同士の `pxor`、`xorps`・`andps` など）は数えない。「スカラ落ち」は、基準に「ベクトルのループ」があり、関数型の書き方に 1 つもない命令セットとする。基準がベクトル化されない組み合わせは、スカラ落ちと判定しない。
- **D4（対象のグループ）**: 整数の配列を 1 回走査する 10 グループ（`reduce`・`dot`・`build`・`count`・`max`・`fuse-for`・`fuse-len`・`fuse-three`・`fuse-init`・`fuse-build`）の基準 10 個と、関数型の書き方 26 個。`cases.mjs` の `kernel` に、ループを持つ関数の名前を書く。`tests/benchmark_styles.mjs` が、`kernel` の関数が `Main.tz` にあり、そのモードから呼ばれることを検査する。
- **D5（Windows の解放回数）**: Windows は `free_probe.c` を実行ファイルへ読み込めないので、`--allocator counting` のビルドに `benchmarks/handoff/alloc_stats.c` をリンクし、計数アロケータの解放回数を使う。要約の `frees` は、読み込んだプローブの値のとき `measured`、計数アロケータの値のとき `counting` になる。2 つは数える対象が違うので、直接比べない（macOS で両方を測ると、70 グループの基準と書き方 244 個のうち 8 個の値が違い、どれも `counting` のほうが大きかった）。
- **D6（測れない指標の表し方）**: ホストが測れない指標は、要約で `null` にする。Windows では `instructions_per_visit`・`ratio`・`peak_rss_bytes`、`perf` を使えない Linux では `instructions_per_visit` と `ratio` が `null` になる。命令数を数えられないとき、要約の `instructions` は `unavailable` になり、`--metrics` は測れなかった指標の記録を書かない。`--merge` は、命令数のない要約から時間の行だけを集計する。
- **D7（`--profile` の構成）**: `--profile` は `handoff` と `algorithm` の計測の代わりに実行し、記録を書かない（`--metrics` と同時に指定するとエラー）。スイートごとに 2 つの実行ファイルを作る。確保箇所は `--allocator system` のビルドで数える（プローブは C ライブラリの呼び出しを数えるため）。関数別の内訳は、既定のアロケータのビルドで調べる。確保の回数は、`bench` の 10 サンプルの実行と 30 サンプルの実行の差を 20 で割る。1 サンプルあたり 1 回未満の呼び出し箇所は数えない。`bench` は計測した時間を整形して出力し、その確保の回数が時間の桁数によって実行ごとに変わるため（数えると、差が負になる実行があった）。関数の並びは、確保回数、確保バイト数、名前の順にして、実行ごとに同じ表になるようにした。
- **D8（関数別の内訳の単位）**: macOS は `sample` が 1 ms ごとに読んだスタックの先頭の関数の割合（時間）、Linux は `perf record -e instructions:u` の命令数の割合で、ホストによって単位が違う。macOS には、特権なしで関数ごとの命令数を数える標準のツールがないため。出力の末尾に単位を表示する。

## 実装と検証（2026-12-31）

### 実装

- **Phase 1（FP-N06）**: `benchmarks/metrics.mjs` に `freeCounter` を足し、`run-styles.mjs` の解放回数の計測を、ホストが使える方法（読み込むプローブ、または計数アロケータ）へ切り替えた。ホストが測れない指標（Windows の命令数と最大 RSS、`perf` を使えない Linux の命令数）は `null` にして、時間・解放回数・`--check-simd` を出力する。
- **Phase 1（FP-N11）**: `run-handoff.mjs` に `--profile` を足した。`benchmarks/handoff/alloc_probe.c` が `malloc`・`calloc`・`realloc` の呼び出しを戻り先のアドレスごとに数え、`nm -n` のシンボル表（`parseSymbols`・`symbolAt`）で関数にまとめる。関数別の内訳は、macOS の `sample`（`parseSample`）と Linux の `perf record`・`perf report`（`parsePerfReport`）で調べる。プロファイラのないホストと、プロファイラが失敗したホストでは、理由を表示して終了コード 0 で終わる。
- **Phase 2（FP-N13）**: `benchmarks/assembly.mjs` に `functionLines` と `vectorLoops` を足し、`run-styles.mjs` に `--check-simd` を足した。要約の各書き方に `simd`（命令セットごとの `loops` と `vector_loops`）と `simd_fallback` を出力する。
- **文書**: `docs/benchmarks.md` に「関数型実装の確保箇所と関数別の内訳（PX10）」「ホストごとに測れる指標（PX10）」「融合したループのベクトル命令の検査（`--check-simd`、PX10）」を書いた。`README.md` のランナーとテストの説明も更新した。

### 検証

| コマンド | 結果 |
| --- | --- |
| `node tests/benchmark_report.mjs` | 成功（41 項目。`vector loops of a function in the listings of three syntaxes (PX10)` を含む） |
| `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri` | 成功（`Paired style benchmarks: tables, arguments, classification, merge, quick runs, vector loops and a host without counters verified`） |
| `node scripts/slot.mjs -- node tests/benchmark_handoff.mjs target/debug/tsuzuri` | 成功（`Handoff benchmark: all checks passed`） |
| 上の 2 つを `TSUZURI_CLANG=/opt/homebrew/opt/llvm@21/bin/clang`（Homebrew clang 21.1.8）で実行 | どちらも成功。1 回目の `benchmark_handoff.mjs` は、`--profile` の確保箇所の検査で失敗した。結果の時間を整形する処理の確保回数が実行ごとに変わり、30 サンプルの実行と 10 サンプルの実行の差が 0 以下になる呼び出し箇所があったため。D7 の規則（1 サンプルあたり 1 回未満の呼び出し箇所を数えない）へ直してから成功した |
| `node scripts/check-pr-ready.mjs --base origin/main` | 7 項目のうち 6 項目が成功。`links` は、PX09 とこのチケットを `_completed/` へ移したので、親の PW33 と `_perfs/README.md` からのリンク 8 個が切れて失敗する。この 2 ファイルは、トレインの統合のときに親が更新する |

テストは、アセンブリの分類（3 つの構文の手書きの入力）、シンボル表・`sample`・`perf report` の解析（手書きの入力）、確保プローブの回数（確保の回数を引数で決める C プログラムとの照合）、`--profile` と `--check-simd` の実行、ホストを Windows と指定した実行（命令数が `null`、解放回数が `counting`）を検査する。速度のしきい値は足していない。

### 計測

コンパイラは `main` の `bc6d547fc664` からビルドした release ビルド（`tsuzuri 2026.12.30+stable.2`、SHA-256 `fb3289410c80d9d37b14b814a3cb9fe3a7cbbde028af2bcafd0706ad629e0971`、Apple clang 21.0.0）、計測機は Apple M3（8 コア、macOS 27.2.1）で、ほかの作業ツリーのビルドとテストが同時に動いていた。値は `docs/benchmarks.md` に載せた。

- **確保箇所**（1 サンプルあたり、`--allocator system`）: `deflate` の関数型実装は 52,259 回・7,484,248 バイトを 8 関数で確保し、そのうち `pop_min_tree` が 30,884 回、`build_huffman_codes` が 21,154 回を占める。`regex` は 505 回・384,629 バイトを 6 関数で（`dfa_compile_step_on` が 454 回）、`dijkstra` は 919 回・2,417,924 バイトを 4 関数で確保する（`run_bidir_indices_with` が 821 回）。この値は、4 回の実行で同じだった。
- **関数別の内訳**（`sample`、既定のアロケータ）: `deflate` は `compress_fast_with` が 53.9%、`emit_block` が 31.2%。`regex` は特殊化された 2 つの関数（`tz.specialized.*`）が 40.2% と 38.8%。`dijkstra` は `build_graph` が 49.5%、`HashMap.probe_parts` が 16.7%、`intern_node` が 14.6%。割合は実行ごとに数ポイント変わる。
- **`--check-simd`**: 関数型の書き方 26 個のうち、スカラ落ちは 4 個（`max/map-max` の `avx2`・`simd128`、`fuse-len/filter-len` と `fuse-len/iter-count` の 4 つの命令セット、`fuse-build/iter-to-array` の `sse2`・`avx2`・`simd128`）。Homebrew clang 21.1.8 でも、スカラ落ちの判定は全行で同じだった。

### `darwin-arm64` で確認できなかったホストの経路

- Linux: `alloc_probe.c` の `LD_PRELOAD` での読み込み（glibc の `__libc_malloc`・`__libc_calloc`・`__libc_realloc` と `dl_iterate_phdr`）、ELF の `nm -n` の出力の解析、`perf record`・`perf report` の出力の形式、同梱の Clang による 4 つの命令セットのアセンブリの生成。
- Windows: `run-styles.mjs` の実機での実行、`alloc_stats.c` のリンク（`--allocator counting --link`）、完走しない書き方の分類。
- どちらも、ホストを指定した実行と手書きの入力のテストだけで確認している。

### 残した課題

- 計数アロケータの解放回数（`counting`）は、読み込んだプローブの値（`measured`）と 8 個で違い、どれも `counting` のほうが大きい。Windows の値を macOS・Linux の値と比べる方法は決めていない。
- `--allocator system` の確保箇所は、プログラムが要求した確保の内訳で、既定のアロケータが C ライブラリへ渡す確保（`deflate` の関数型実装で 1 サンプルあたり約 177 回・4.66 MB）とは違う。
