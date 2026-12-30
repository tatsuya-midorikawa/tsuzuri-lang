# PX09: スタイル比較ベンチマークの 48 グループ拡張、ビルド 6 条件プロファイル、中央値実行時間・チェックサム検証、および微小改善の命令数検証規約

| 項目 | 内容 |
| --- | --- |
| ID | PX09 |
| 分類 | 計測基盤（`benchmarks/styles` の網羅拡大・ビルド条件別比較・中央値実行時間計測・1% 未満改善の採否基準整備） |
| 優先度 | P0（Wave 34〜40 の全改善効果の検証、ビルド条件別デグレの検出、および 1% 未満の改善を再現性よく判定する前提基盤となる） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW33](../PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-N01、FP-N02、FP-N03、FP-N04、FP-N10、FP-N12）・[fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md)・[PX08](PX08-paired-style-benchmarks-and-special-case-ledger-test.md) |
| 親 | [PW33](../PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N01, FP-N02, FP-N03, FP-N04, FP-N10, FP-N12 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（ベンチマークランナーと計測記録規約の拡充であり、コンパイラ・標準ライブラリの挙動を変更しない） |
| 主な影響ファイル | `benchmarks/styles/{hof,lists,maps,strings,tree,lazy,records,multi,fn2,fuse}/Main.tz`, `benchmarks/styles/cases.mjs`, `benchmarks/run-styles.mjs`, `benchmarks/metrics.mjs`, `tests/benchmark_styles.mjs`, `docs/benchmarks.md`, `README.md` |

## 実装者向け早見

- 既存の `benchmarks/styles`（26 グループ、命令数の `-O3`／`-O0` のみ記録）に、[fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md) で追加・検証した 48 グループ（`hof`・`lists`・`lists-owned`・`maps`・`strings`・`tree`・`lazy`・`records`・`multi`・`fn2`・`state-inline`・`fuse-*`）を統合します（FP-N01）。
- ビルド条件プロファイル（`--trap-info`・`-g`・`--lto full`・`--lto thin`、FP-N02・FP-N10）と、1 反復チェックサム照合付きの中央値実行時間記録モード（`docs/benchmarks.md` 記録の規約 4 準拠、FP-N03）を `benchmarks/run-styles.mjs` に追加し、微小改善の命令数・IR 差分による採否基準および同梱 Clang ツールチェーン基準を `docs/benchmarks.md` に明記します（FP-N04、FP-N12）。

## 目的

1. `own` なしコールバック引数、64B 超状態、`Result` ラップ状態、非融合パイプライン、`List`・連想コレクション・文字列・二分探索木・累積パターンを `benchmarks/styles` で継続計測できるようにする。
2. 命令数と実時間（キャッシュミス・ページフォルト・SIMD ベクトル化の差）の双方、および `--trap-info`・`-g`・自動 ThinLTO 境界での差を単一ランナーで計測可能にする。
3. 1% 未満の改善（試行間の実行時間変動 1.27% に埋もれるが、命令数変動 0.11% では再現性よく検出可能な項目）の客観的採否基準を `docs/benchmarks.md` に確立する。

## 現状と計測

- 現行の `benchmarks/run-styles.mjs` は 26 グループの命令数（`-O3`・`-O0`）・解放回数・最大 RSS のみを記録しており、`--trap-info`（命令数幾何平均 1.96 → 2.27）・`-g`（2.33）・ThinLTO 分割差や、時間比が命令数比の約 2 倍に開くバリアント（`distinct/set-fold`・`lists/zip`・`partition/partition`）を検出できない。
- また Apple Clang 21 と Clang 23 のバージョン差で同一コードの命令数比が変化するため（`list-reduce/pipeline`: 2.10 vs 3.02）、前後比較時のツールチェーン固定基準が必要である。

## 変えてはいけない意味

- 共有 CI ランナーに実行速度の合否しきい値を追加しないこと（AGENTS.md）。`tests/benchmark_styles.mjs` は小入力でのランナー動作・チェックサム一致・JSON スキーマのみを検証する。
- 既存の 26 グループのバリアント名とチェックサム検証互換性を維持すること。

## 進め方

### Phase 1: 48 グループと 2 段階要素数スケーリング項目の `benchmarks/styles` 統合（FP-N01）
- `hof`〜`fuse` の 10 プログラム・48 グループを `benchmarks/styles/` 配下へ整理して `cases.mjs` に登録する。
- 累積で $O(N^2)$ デグレを起こしやすいグループ（`push-append`・`format-fold`）および定数時間対線形時間の `fuse-pick` には、2 段階の N で 1 要素（`fuse-pick` は 1 反復）あたりの命令数・時間を記録するスケーリング検査を設ける。

### Phase 2: ビルド条件プロファイルと中央値実行時間モードの追加（FP-N02、FP-N03、FP-N10）
- `benchmarks/run-styles.mjs` に `--profiles trapinfo,debug,ltofull,ltothin` および `--time`（目標 300 ms 自動キャリブレーション、1 反復チェックサム一致検証、セットアップ差し引き後の中央値記録）を追加する。

### Phase 3: 微小改善の検証基準とツールチェーン固定規約の文書化（FP-N04、FP-N12）
- `docs/benchmarks.md` に、(1) 対象命令数の 3 試行範囲での減少、(2) 他バリアントおよび `benchmarks/algorithm` の命令数非悪化、(3) バイナリサイズ・ビルド時間の非悪化からなる微小改善採否基準と、同梱ツールチェーン基準での比較手順を追記する。

## テスト計画

- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/check-pr-ready.mjs`

## 受け入れ条件

- [x] 全 74 グループ（既存 26＋新規 48）が `run-styles.mjs` でビルド・チェックサム照合付きで計測できる。（3 回の試行で、全グループの基準が完走し、完走した関数型の書き方のチェックサムが基準と一致した。完走しない書き方は「実装と検証」の表のとおり）
- [x] `--profiles` と `--time` が独立 3 試行の範囲比較（記録の規約 4）と整合する JSON を出力し、`tests/benchmark_styles.mjs` が通過する。（`--json`・`--metrics` の要約を `--merge` が集計する）
- [x] `docs/benchmarks.md` に微小改善の検証基準とツールチェーン固定規則が記載されている。（「1% 未満の改善の採否基準（PX09）」と、記録の規約 9）

## 決定事項

- **D1（グループ名）**: 調査の `maps` のグループ `count` は、既存の `arrays` のグループ `count` と名前が重なるので、`key-count` にした。既存の 26 グループの名前、書き方の名前、チェックサムは変えていない。
- **D2（登録する書き方。親 PW33 の D1）**: `hof/chosen` は、定数畳み込みの後に空のループになるので登録しない。`lists-owned` と `state-inline` は、基準を同じ条件にそろえた標準のグループとして登録する。74 グループの関数型の書き方は 181 個で、`list-scaling` と `budget-*` の 4 グループ（7 個）を除く 70 グループが 174 個になる。`--profiles` と `--time` は、この 70 グループを測る（`cases.mjs` の `inConditionMatrix`）。`list-scaling` と `budget-*` は、長さに対する増え方と特殊化の上限を調べるグループで、基準に対する比を条件ごとに比べる対象ではないため。
- **D3（`--time` の条件）**: 実行時間は `O3` と `O0` で測る。`--profiles` の 4 条件は、命令数と最大 RSS を測る。レポート第 2 版の計測（実行時間は既定条件と `-O0`）と同じ範囲にした。4 条件の差は命令数で判定できるので、試行の時間を延ばす時間の計測は足していない。
- **D4（要素数）**: 足した 48 グループは、調査と同じ要素数で測る（`-O0` は `-O3` の 1/4。`--quick` は 1,000 要素・2 反復）。PX08 の 26 グループの要素数は変えていない。時間は、命令数と同じ要素数で測る。
- **D5（N と 2N で測るグループ）**: チケットが挙げる `push-append`・`format-fold`・`fuse-pick` に、`fuse-prefix` を足した。`fuse-prefix/map-take` も、先頭の 16 要素だけを使うのに配列全体を写像し、1 反復あたりの命令数が N に比例するため。要約の `per_visit_growth` が、2N の値を N の値で割った比になる。
- **D6（`--merge`）**: 受け入れ条件の「独立 3 試行の範囲比較と整合する JSON」を、試行ごとの要約（`--json`・`--metrics`）と、3 つ以上の要約を集計する `--merge` で満たした。判定は「基準」「同等」「差あり（比の幅）」「完走しない」「ノイズ以下」の 5 つで、ビルド条件と指標ごとの分布と幾何平均も出す。幅の重なりの判定（`rangesOverlap`）と幾何平均（`geometricMean`）は `benchmarks/metrics.mjs` に置いた。
- **D7（記録のキー）**: `--profiles` の条件の記録は、suite を `styles-<条件>` にする。2N の記録は、workload を `<グループ>-x2` にする。PX01 の記録は、suite・workload・variant・opt・metric が同じ記録を 1 つにまとめるので、条件と要素数をキーで区別する。
- **D8（記録の規約 9 と採否基準）**: ツールチェーンの固定を「記録の規約」の 9 番目に足した。基準にする値は、配布物に同梱するツールチェーンと同じ LLVM 21 系列の Clang で測る。採否基準には、チケットの 3 条件に加えて「命令数が減っても、時間が 3 回の試行の幅で増えた変更は採用しない」「時間の比較が同等であることは不採用の理由にしない」を書いた（親 PW33 の D2: 時間の比較は、独立した 3 回の試行の中央値の幅で行う）。

## 実装と検証（2026-12-31）

### 実装

- **Phase 1（FP-N01）**: `benchmarks/styles` に 10 プログラム（`hof`・`lists`・`maps`・`strings`・`tree`・`lazy`・`records`・`multi`・`fn2`・`fuse`、合計 1,579 行）を足し、`cases.mjs` に 48 グループ・関数型の書き方 114 個を登録した。既存の 9 プログラムと合わせて、19 プログラム・74 グループ・181 個になる。どのプログラムも `tsuzuri fmt --check` を通る。`format-fold`・`push-append`・`fuse-prefix`・`fuse-pick` は要素数 N と 2N で測り、要約に `per_visit_growth` を出す。
- **Phase 2（FP-N02・FP-N03・FP-N10）**: `run-styles.mjs` に、`--profiles trapinfo,debug,ltofull,ltothin`、`--time`、`--json`、`--merge` を足した。`--time` は、反復 1 回のチェックサムを基準と照合してから、入力を作るモードの時間を引いた時間が約 300 ms になる反復の回数を求め、`--samples` 回の中央値を記録する。`--merge` は、3 つ以上の要約から、試行ごとの中央値の幅で「同等」と「差あり」を判定する。中央値は `benchmarks/metrics.mjs` の `median` で求める。`metrics.mjs` には、`rangesOverlap`・`geometricMean`・`timeRun` を足した。
- **Phase 3（FP-N04・FP-N12）**: `docs/benchmarks.md` に、「書き方の対のベンチマーク（PX08・PX09）」の節（指標、6 つのビルド条件、`--time` の手順、`--merge` の判定、記録のキー）、「1% 未満の改善の採否基準（PX09）」、記録の規約 9（ツールチェーンの固定）を書いた。`README.md` のランナーとテストの説明も更新した。
- **テスト**: `tests/benchmark_styles.mjs` に、グループの表の検査（74 グループ・181 個、`inConditionMatrix` の 70 グループ・174 個、N と 2N で測る 4 グループ）、オプションの解析、`--merge` の判定（基準、同等、差あり、完走しない、ノイズ以下、時間を測らない条件）、`--quick --time --profiles` の実行と PX01 形式の記録の検査を足した。速度のしきい値は足していない。

### 検証

| コマンド | 結果 |
| --- | --- |
| `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri` | 成功（`Paired style benchmarks: tables, arguments, classification, merge and quick runs verified`。スロットの待ち時間を除いて約 1 分 30 秒） |
| `target/debug/tsuzuri fmt --check benchmarks/styles/<10 プログラム>/Main.tz` | 差分なし |
| `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen --test suite_frontend -E 'test(pruning_keeps_the_ir_of_every_project_valid) \| test(corpus_is_idempotent_and_semantically_unchanged)'` | 4 件を実行して 4 件が成功（`benchmarks/` のプログラムを読むコーパスのテスト） |
| `node scripts/check-pr-ready.mjs --base origin/main` | 7 項目のうち 6 項目が成功。`links` は、このチケットを `_completed/` へ移したので、親の PW33 と `_perfs/README.md` からのリンク 4 個が切れて失敗する。この 2 ファイルは、トレインの統合のときに親が更新する |

### 計測（`PW33-after`）

`main` の `bc6d547fc664` からビルドした release ビルド（`tsuzuri 2026.12.30+stable.2`、SHA-256 `fb3289410c80d9d37b14b814a3cb9fe3a7cbbde028af2bcafd0706ad629e0971`、Apple clang 21.0.0）で、74 グループを独立した 3 回の試行で測った。計測機は Apple M3（8 コア、macOS 27.2.1）で、ほかの作業ツリーのビルドとテストが同時に動いていた（負荷平均は 5〜42）。値とメタデータは、`docs/benchmarks.md` の「Wave 33（`PW33`）の書き方の対の基準記録（`PW33-after`）」に書いた。生データは `target/perf/PW33-after` にある。

- 74 グループの基準はすべて完走し、完走した関数型の書き方のチェックサムは基準と一致した。
- 完走しない書き方は、`lists-owned/map-rec`（6 条件のすべて）、`sum-recursion/nontail` と `lists-owned/sum-rec`（`-O0`）、`list-scaling/ref-pattern`（要素数 1,000,000 の `-O3` と `-O0`）で、どれもスタックオーバーフローで停止する。
- 174 個の `-O3` の命令数の比は、基準より速い書き方が 27 個、同等が 55 個、1.05〜2 倍が 39 個、2〜10 倍が 39 個、10〜100 倍が 9 個、100 倍以上が 2 個、完走しない書き方が 1 個、ノイズ以下が 2 個で、幾何平均は 1.66 だった。ほかの条件の幾何平均は、`-O0` が 4.26、`--trap-info` が 1.99、`-g` が 2.03、`--lto full` が 1.75、`--lto thin` が 1.81 だった。
- 3 回の試行の幅の中央値は、命令/要素が 0.24%（`-O3`）、実行時間が 76%（`-O3`）だった。この記録の実行時間は、負荷が高いので変更前後の比較に使えない。負荷のない計測機で測り直す。
- `format-fold/format-fold`・`push-append/append-fold`・`fuse-prefix/map-take`・`fuse-pick/map-index` は、要素数を 2 倍にすると 1 要素（または 1 反復）あたりの命令数が 1.80〜1.98 倍になる。

### 残した課題

- `push-append` と `fuse-pick` は、要素数 N の基準の命令数（反復全体で 49 万〜72 万）が、入力を作るモードの命令数の幅以下になる試行があり、`-O3` の比が「ノイズ以下」になった。この 2 グループの比は 2N の値で比べる。反復の回数を書き方ごとに変える変更は、このチケットに含めていない。
- `fuse-len/iter-count` と `lists/fold-back` は、ビルド条件で命令/要素が大きく変わる（`fuse-len/iter-count` は `-O3` で 22.0、`--trap-info` と `-g` で 1.75。`lists/fold-back` は `-O3` で 65.7、`-g` と `--lto full` で 15.7）。原因は調べていない。
