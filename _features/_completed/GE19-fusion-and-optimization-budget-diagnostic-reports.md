# GE19: `--report fusion` の新設、`--report specialization` の予算外対象外理由出力、および内部最適化上限到達の一覧通知

| 項目 | 内容 |
| --- | --- |
| ID | GE19 |
| 分類 | 機能（コンパイラ診断レポート。ループ融合不成立理由・特殊化対象外理由・内部最適化予算上限到達の可視化） |
| 優先度 | P1（後続 Wave のループ融合・特殊化・大規模関数の性能改善とデグレ調査で、最適化不成立の原因を即座に特定する基盤となる） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-N07、FP-N09、FP-M08、FP-M09）・[PR73](../../_perfs/_completed/PR73-per-function-specialization-budget-and-refusal-report.md) |
| 親 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N07, FP-N09（および FP-M08・FP-M09 のレポート通知部） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 委任済み（バッチトレインの実装者へ委任。出力形式は「決定事項」に記録した。`docs/language/07-diagnostics.md`・`README.md` を同じコミットで更新し、`check-cli-docs.mjs` は通過する。`tsuzuri-docs` の同期対象は「文書更新」に列挙した） |
| 主な影響ファイル | `src/optimization_report.rs`（新規）, `src/main.rs`, `src/specialization_report.rs`, `src/fusion_law.rs`, `src/call_specialization.rs`, `src/llvm/emitter_expr.rs`, `src/last_use.rs`, `src/ranges.rs`, `src/ranges_entry.rs`, `src/llvm_recursive.rs`, `src/llvm_simplify.rs`, `src/llvm.rs`, `docs/language/07-diagnostics.md`, `README.md` |

## 実装者向け早見

- PR73 で導入された `tsuzuri check --report specialization` はコールバック特殊化の予算上限到達を報告しますが、ループ融合が不成立となった理由を調べる手段がなく、また特殊化でも `BorrowOperand`（`own` なし読み取りコールバック）やエスケープ判定による対象外が出力されません（FP-N07）。
- さらに `last_use`（100,000 ステップ）、範囲解析、自己末尾再帰走査、セル再利用（4,000 IR 行）、簡約パスのラムダ生成数・インライン上限、ループ融合ラウンド数の内部予算上限に到達して最適化が打ち切られても通知が出ません（FP-N09、FP-M08、FP-M09）。
- `--report fusion` および `--report budgets` を追加し、`--report specialization` に予算外の対象外理由を拡充します（`--report all` は追加しない。決定事項 1）。

## 目的

1. パイプラインや `for` 走査がループ融合されなかった箇所と拒否条件（エフェクト `E3`〜`E5`、エイリアス `E6`、複数回参照 `E1`、`Drop` 要素 `E2`、未対応コンシューマ／プロデューサなど）を `--report fusion` で一覧出力できるようにする。
2. `--report specialization` に、予算打ち切りだけでなく `BorrowOperand` や内側ラムダキャプチャ・エスケープによる特殊化対象外理由を出力する。
3. 内部最適化パスの固定予算上限に到達してフォールバックが発生した関数名・パス名・上限値・実測値を `--report` で出力できるようにする。

## 現状と計測

- `src/specialization_report.rs` は `call_specialization.rs` の予算超過のみを記録しており、`src/llvm/emitter_expr.rs:7962-7964` の `BorrowOperand` 除外（`table/read-capture` で 13,000 倍超の速度差を生んだ原因）は出力されない。
- `src/last_use.rs:20`（`BUDGET = 100_000`）、`src/ranges_entry.rs:23-25`（モジュール 8,000,000 ノード・関数 1,024 か所）、`src/ranges.rs:22`（65,536 ノード）、`src/llvm_recursive.rs:1949`（`MAX_REUSE_IR_LINES = 4,000`）、`src/llvm_simplify.rs`（4,096 ラムダ・関数ごとの追加ノード数）、`src/fusion_law.rs`（1 関数 8 回）と `src/llvm.rs`（12 ラウンド）はいずれも超過時に無通知で最適化を打ち切る。
- 起票時の記述の訂正（実装時に確認）: `src/self_tail.rs` の 1,000,000 ノードの上限（`kg_capture::FUNCTION_NODES`）は Knowledge Graph の記録（`plan_for_kg`）だけに適用され、コード生成の最適化は打ち切らないため、報告の対象から外した。簡約パスの 256 ノード（`INLINE_BODY_NODES`）と深さ 32（`MAX_DEPTH`）は呼び出しごとの判定基準で、予算の打ち切りではないため報告しない。12 ラウンドの上限は `src/fusion_law.rs` ではなく `src/llvm.rs` の `lower_std_builders` にある。
- 統合順による訂正: PS05 が先に統合され、`own` のない引数へ渡したコールバックも特殊化されるようになった。`BorrowOperand` を理由とする除外はなくなったため、`borrowed` の理由は出力しない（決定事項 4）。

## 変えてはいけない意味

- `--report` 未指定時の通常ビルド・`tsuzuri check` のコンパイル速度、生成 IR、および既存の警告・エラー出力を変えないこと（レポート収集は `--report` 指定時のみ有効化する）。
- JSON 出力モード（`--json`）との組み合わせでも構造化された決定的な順序（ファイル名・行・列順）で出力すること。

## 進め方

### Phase 1: `--report specialization` の対象外理由拡充と `--report fusion` の実装
- `src/fusion_law.rs` に `--report fusion` 有効時のみ動作する拒否理由トレースを追加し、プロデューサ候補とコンシューマ候補の位置および最初に不成立となった条件コードを収集する。
- `src/specialization_report.rs` に `BorrowOperand`・エスケープなどの非予算除外理由を追加する（コールバック特殊化に「再帰制限」による除外は存在しなかったため、PS05 の統合後に残る 3 種類を出力する。決定事項 4）。

### Phase 2: 内部最適化予算上限到達レポート（`--report budgets`）と CLI ドキュメント同期
- `last_use`・`ranges`・`ranges_entry`・`llvm_recursive`・`llvm_simplify`・`fusion_law`（および `llvm.rs` のラウンド上限）の上限到達イベントを収集して一覧出力する（`self_tail` は対象外。「現状と計測」の訂正を参照）。
- `docs/language/07-diagnostics.md`（起票時の `07-tooling-and-cli.md` は存在しないため、`--report` を記述している章へ訂正）を更新して `node scripts/check-cli-docs.mjs` を通過させる。`docs/language.md` の再生成（`node scripts/gen-docs.mjs`）はバッチトレインの統合時に 1 回だけ実行する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_concurrency`（起票時の `suite_tooling` は `--report` のテストを含まない。`--report` の CLI テストは `tests/specialization_report.rs`（`suite_codegen`）と `tests/parallel_report.rs`（`suite_concurrency`）にある）
- `node scripts/check-cli-docs.mjs`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [x] `tsuzuri check --report fusion` が非融合パイプラインの位置と該当条件を決定的な順序で出力する。（`fusion_report_lists_unfused_producers_with_the_failed_condition` が `E1`・`consumer`・`E2`・`E3`・`E5`・`E6` の 6 件を位置順に検証し、同じ入力の 2 回の出力が一致することも検証する）
- [x] `tsuzuri check --report specialization` が `own` なしコールバック（`BorrowOperand`）およびエスケープによる対象外理由を出力する。（PS05 の統合後、`own` のない引数へ渡したコールバックは特殊化される。特殊化されずに残るのは、破棄時にコードを実行する値をキャプチャした一時的なクロージャで、`captures` として出力する。`reports_callbacks_excluded_for_another_reason_than_the_budget` が `escape` 1 件・`captures` 2 件・`mutated` 1 件を検証する）
- [x] 各内部予算上限に到達したテストケースで、到達した関数名・パス名・上限値がレポートに出力される。（9 種類のうち 7 種類は CLI のテスト、`ranges-entry module-nodes` と `fusion rounds` は上限を引数で渡す単体テストで検証した。対応表と、CLI のテストにしなかった理由は「実装と検証」に記録した）
- [x] `--report` 未指定時のビルド時間と既存テスト出力が変化せず、`check-cli-docs.mjs` が通過する。（生成 IR は変更前後で一致し、コンパイル時間の差は計測のばらつきの範囲内である。数値は「実装と検証」の「`--report` 未指定時の確認」に記録した）

## 決定事項

1. **`--report` の値**: `fusion` と `budgets` を追加し、`all` は追加しない。標準出力への 1 回の出力を 1 つのスキーマ（`tz-report-*/1`）に対応させ、「`--report` は 1 回だけ」の既存規則を維持する。複数の報告が必要なときは、報告ごとに `check` を実行する。
2. **出力形式**: 既存の `parallel`・`specialization` と同じく、テキストは要約行と 1 件 1 行、`--json` は要約行から始まる JSON Lines とする。
   - `fusion`: 要約行 `fusion report: N unfused producers` と、行 `PATH:LINE:COLUMN: unfused: producer in FUNCTION keeps its collection (CODE: 説明)`。コンシューマが同じファイルにあるときは行末に `; consumer at LINE:COLUMN` を付ける。JSON は `tz-report-fusion/1`（要約行 `schema`・`unfused`、エントリ `kind`・`check`・`reason`・`function`・`path`・`span` と、コンシューマがあるときの `consumer`）。
   - `budgets`: 要約行 `budget report: N limits reached` と、行 `PATH:LINE:COLUMN: limit: PASS NAME reached VALUE (observed V) in FUNCTION`（`(observed V)` は実測値があるときだけ）。モジュール全体の上限は位置を持たず、`limit: PASS NAME reached VALUE in the module` とする。JSON は `tz-report-budgets/1`（要約行 `schema`・`reached`、エントリ `kind`・`pass`・`limit`・`value` と、実測値があるときの `observed`、関数の上限のときの `function`・`path`・`span`）。
   - `specialization`: 要約行と `refused` の行は変えず、その後に `excluded` の行を追加する。行は `PATH:LINE:COLUMN: excluded: callback of CALLEE in FUNCTION keeps closure calls (REASON: 説明)`、`escape` だけは `excluded: callback parameter of CALLEE keeps closure calls (escape: 説明)`。JSON は `kind` が `excluded` のオブジェクト（`function`・`callee`・`reason`・`path`・`span`）で、スキーマ名は `tz-report-specialization/1` のままにする（エントリ種別の追加だけで、既存の行とキーは変わらない）。
3. **融合の `CODE`**: 融合則の検査順（E5 → E4 → E5 → E6 → E3 → E4）で最初に成立しなかった条件を出力する。融合則が最初に判定する `E7`（上限付きの WebAssembly ヒープでは、容量を自動拡張するビルダを残す）は、報告が既定のネイティブ構成のコード生成の結果であり（決定事項 8）、その構成では判定されないため、`CODE` に含めない。`E1`（結果を 2 回以上読む）と `E2`（要素の型がデストラクタを持つ）は融合の試行より前に判定されるため、専用の記録関数（`report_unconsumed`・`report_drop_elements`）で出力する。読み手が 1 つで、ループ・内包表記・位置による読み取りのどれでもない場合は、E 番号を持たない `consumer` とする。同じプロデューサへの試行が複数回あるときは最後の結果を残し、後の試行で融合したプロデューサは報告から消える。
4. **特殊化の対象外理由**: `mutated`（後続の引数がクロージャを書き換えるか解放する可能性がある）・`captures`（キャプチャした値を貸し出せない）・`escape`（呼び出し先がコールバックを値として使う）の 3 種類とする。起票時の「再帰制限」による除外はコールバック特殊化に存在しなかった。起票時の `BorrowOperand`（引数に `own` がない）による除外は、PS05 が `own` のない引数へ渡したコールバックを特殊化の対象にしたため、なくなった。PS05 の後も特殊化されない、破棄時にコードを実行する値をキャプチャした一時的なクロージャは、`captures` に含める。`mutated`・`captures` は、呼び出し地点で呼び出されるクロージャが特定できているものだけを出力する（特定できないコールバックは特殊化の候補にならないため）。`escape` は呼び出し先の引数の位置に 1 行だけ出力する。
5. **予算の一覧**: `last-use visits`・`ranges nodes`・`ranges-entry module-nodes`・`ranges-entry sites`・`cell-reuse ir-lines`・`simplify added-nodes`・`simplify lambdas`・`fusion passes`・`fusion rounds` の 9 種類とする。`observed` は、パスが実測値を持つ `ranges-entry sites`（地点数）と `cell-reuse ir-lines`（IR 行数）だけに付ける。ほかのパスは上限に達した時点で数えるのをやめるため、実測値を持たない。`cell-reuse ir-lines` は、行数だけが理由でセルを再利用しない関数に限って記録する。条件は、行数以外の再利用の条件（共用体のレイアウト、解放・複製の関数の生成中でないこと、関数の種類、`try` の対象と `Domain.run` の呼び出しがないこと）が成立し、`match` で分解した値のセルを再利用の候補にできること（`eligible_scrutinees` が空でない）である。同じ関数と上限の組は 1 行にまとめ、値が複数あるとき（`simplify added-nodes`）は最大の値を出力する。
6. **記録の方式**: `src/optimization_report.rs` にプロセス全体で 1 つの記録（`Records`）を置き、`collect` の実行中だけ有効にする。各最適化パスの差分は記録関数の呼び出しだけにした。記録が無効のとき、記録関数はアトミック変数を 1 回読んで戻る。パスの引数や戻り値へ記録用の値を通す方式は、他チケットが同時に変更する `src/llvm.rs`・`src/call_specialization.rs`・`src/llvm_simplify.rs` の差分が大きくなるため採用しなかった。
7. **対象と順序**: 利用者の関数のソースに位置を持つ記録だけを出力し（標準ライブラリ内部と、コンパイラが生成した位置のないコードは除く）、（パス・位置）の昇順に並べる。ラムダ式の記録は、そのラムダ式を書いた関数の名前で出力する。`fusion` は、展開できない関数（再帰関数や `@inline(never)` の関数）の呼び出しへ引数として直接書いたプロデューサを対象外とする（融合則がプロデューサとして扱う前に処理をやめるため）。
8. **ビルド構成による融合の停止は報告しない**: 報告は `specialization` と同じ既定のネイティブ構成のコード生成 1 回の結果で、`-g`・`--coverage`・`--overflow-report`・`--trap-info`・`-O0` などで融合が止まる理由は出力しない。`--target` も報告のためのコード生成の構成を変えない（`--target` が変えるのは、検査の対象になる `[sources]`・`@cfg` の宣言だけである）。停止を判定している箇所は、`src/llvm.rs` の `lower_std_builders`（`instrumentation.coverage`・`instrumentation.simplify`・`instrumentation.debug`・`overflow::active()`）と `src/fusion_law.rs` の `can_expand_fn`（`options.traps && inherits_trap_span(f)`）である。PB57・PB58 がこれらの条件を外すときに、残る条件を報告へ追加できる。

## 実装と検証（2026-12-31）

### 実装内容

- **Phase 1（`excluded` と `--report fusion`）**
  - `src/optimization_report.rs` を追加した。`FusionCheck`（`E1`〜`E6` と `consumer`）・`Exclusion`（3 種類）・`Budget`（9 種類）の列挙型、記録関数、利用者のソースへの絞り込み、テキストと JSON Lines の整形を持つ。
  - `src/fusion_law.rs` に `FusionTrace` を通した。`try_execute_fusion` は検査の区切りごとに `trace.checking(…)` を呼び、形式 1〜3 の呼び出し側が `trace.finish(プロデューサの位置, 融合したか)` で結果を記録する。コンシューマが見つからない分岐は `report_unconsumed`、要素がデストラクタを持つ分岐は `report_drop_elements` で記録する。
  - `src/llvm/emitter_expr.rs` の `collect_specialized_callbacks` は、後続引数による変更と、`can_borrow` の不成立または PS05 の一時的なクロージャの条件で特殊化を見送る分岐から `report_excluded_callback` を呼ぶ。`own` のない引数へ渡したコールバックは、借用の中のクロージャ（PS05 の `callback`）を記録する。`src/call_specialization.rs` は、エスケープで候補から外す引数を `escaping_callback` で記録する。
  - `src/specialization_report.rs` は `excluded` の行を出力する。JSON の `span` は、手書きの整形をやめて既存の `diagnostic::span_json` を呼ぶようにした（出力は変わらない）。
- **Phase 2（`--report budgets` と CLI 文書）**
  - `last_use.rs`・`ranges.rs`・`ranges_entry.rs`・`llvm_recursive.rs`・`llvm_simplify.rs`・`fusion_law.rs`・`llvm.rs` の上限到達の分岐へ、`optimization_report::budget`（関数の上限）または `module_budget`（モジュールの上限）の呼び出しを追加した。
  - `src/llvm.rs` の `lower_std_builders` は、ラウンド数の上限を引数 `rounds` で受け取る。コード生成の 2 つの呼び出し元は定数 `FUSION_ROUNDS`（12）を渡し、単体テストは 1 を渡す。
  - `optimization_report::collect` は、同時に 1 つの収集だけを実行する（`cargo test` は単体テストを 1 つのプロセスのスレッドで実行するため、収集するテストどうしが記録を上書きしないようにする）。
  - `src/main.rs` は `--report fusion|budgets` を受け付け、4 種類の報告の文字列を `report_text` で作る。使用方法・ヘルプ・エラーメッセージの値の一覧を 4 種類へ更新した。

### 検証コマンドと結果

検証は、統合順（PS05 と PS04 の後）へ載せ直したブランチで実行した。

- `cargo fmt --all -- --check`: 差分なし。
- `cargo build`: 警告なし。`cargo clippy --workspace --lib --bins --test suite_codegen --test suite_concurrency -- -D warnings`: 警告なし。`cargo clippy --lib --profile test -- -D warnings`（単体テストのコード）: 警告なし。
- `cargo nextest run --locked --no-fail-fast --test suite_codegen --test suite_concurrency`: 562 件実行、562 件成功（`tests/specialization_report.rs` の GE19 のテスト 5 件と、メッセージを更新した `tests/parallel_report.rs` を含む）。載せ直す前のブランチ（PS04 の直後）では、`--test suite_stdlib` を加えた 990 件が成功した。
- `cargo nextest run --locked --no-fail-fast --lib -E 'test(ge19_the_last_fusion_round_records_its_limit) | test(node_budget_falls_back_to_no_facts) | test(/report/)'`: 30 件成功。記録を収集する 2 件（`ge19_the_last_fusion_round_records_its_limit`・`node_budget_falls_back_to_no_facts`）は、`cargo test --locked --lib` で 1 つのプロセスのスレッドとして同時に実行しても成功した。
- `cargo nextest run --locked --bin tsuzuri -E 'test(parses_report_parallel)'`: 1 件成功。
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs`: `check-cli-docs: 4 checks, 0 failed`。
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/gen-docs.mjs --check`: `docs/language.md` と `docs/architecture.md` が章ファイルと異なることだけが報告される（統合時に再生成する）。

上限とテストの対応は次のとおりである。期待する行番号・列番号は、生成するソースの構成から数えた値である。

| 上限 | テスト | 上限に達する入力 |
| --- | --- | --- |
| `last-use visits`・`ranges nodes` | `budgets_report_lists_the_limits_that_passes_reached` | 14,000 文の関数 `big` |
| `ranges-entry sites` | 同上、`budgets_report_lists_the_fusion_pass_and_the_module_lambda_limits` | 1,100 か所から呼ばれる `many`（`observed 1100`）、4,200 か所から呼ばれる `call`（`observed 4200`） |
| `cell-reuse ir-lines` | `budgets_report_lists_the_limits_that_passes_reached`、`budgets_report_names_the_cell_reuse_limit_only_where_a_cell_could_be_reused` | 1,500 文の後でセルを作り直す再帰関数 `bump`（報告される）。`match` を持たない `make` と、相互再帰の共用体を作り直す `hop`（どちらも報告されない） |
| `simplify added-nodes` | 同上 | クロージャの展開で本体が 4 倍に達する `grows` |
| `simplify lambdas` | `budgets_report_lists_the_fusion_pass_and_the_module_lambda_limits` | 既知のクロージャをキャプチャするクロージャ 4,200 個 |
| `fusion passes` | 同上 | `Array.map` を 30 段入れ子にした `chain` |
| `ranges-entry module-nodes` | 単体テスト `ranges::tests::node_budget_falls_back_to_no_facts` | 予算 1 を渡した `entry_table_within`（8,000,000 ノードのプログラムは CLI のテストで作らない） |
| `fusion rounds` | 単体テスト `llvm::unit_tests::tests::ge19_the_last_fusion_round_records_its_limit` | ラウンド数 1 を渡した `lower_std_builders`（1 ラウンド目で融合するパイプライン 1 個。12 を渡すと記録されないことも検証する） |

### `--report` 未指定時の確認

- **生成 IR**: 統合順へ載せ直す前のブランチで、変更前（PS04 のコミット時点）と変更後のコンパイラで `tsuzuri build Main.tz --emit llvm` の出力を比較した。`tests/fixtures/fusion_traps`・`tests/fixtures/compact_strings`・`tests/fixtures/fusion_order` の `-O0`・`-O3` と、下の表の生成プログラム 2 本の `-O3` で、すべて一致した。
- **コンパイル時間**: Apple M3、macOS、dev プロファイルのコンパイラで `tsuzuri build Main.tz --emit llvm -O3` を変更前後で交互に実行し、中央値を比べた。差は 1% 以内で、計測のばらつき（最小値と最大値の差）より小さい。

| 入力 | 回数 | 変更前 | 変更後 |
| --- | --- | --- | --- |
| `tests/fixtures/compact_strings/Main.tz` | 9 | 0.186 秒 | 0.185 秒 |
| `tests/fixtures/fusion_traps/Main.tz` | 9 | 0.088 秒 | 0.089 秒 |
| 14,000 文の関数と 1,100 か所の呼び出しを持つ 15,114 行のプログラム（IR 6.9 MB） | 5 | 0.799 秒 | 0.793 秒 |
| `pass_and_lambda_limit_source` と同じ 2,110 行のプログラム（IR 2.4 MB） | 5 | 0.793 秒 | 0.795 秒 |

- **`--report` 指定時**: 250 個の `let` で `Array.map` をつないだ関数では、`--report budgets` が 1.51 秒、`--report fusion` が 1.48 秒、`--report specialization` が 1.67 秒（変更前の `--report specialization` は 1.72 秒）で、記録による増加は観測されなかった。
- **既存テスト**: `--report` を使わない既存のテストは変更していない。変更した既存の期待値は、`--report` の値の一覧を含むエラーメッセージ（`tests/parallel_report.rs` の 2 行と `src/main.rs` の単体テスト）だけである。

### CLI のテストで到達しない上限

`fusion rounds`（簡約とストリーム融合の繰り返し 12 ラウンド）は、到達するテストプログラムを作れなかったため、ラウンド数を引数で渡す単体テストで検証した。1 ラウンドの中で 1 関数あたり 8 回まで融合が反復され、1 回の反復が独立したパイプラインをまとめて融合するため、12 ラウンドのすべてで融合が発生する入力には 88 回を超える連続した反復が必要になる。次の入力では到達しなかった。

| 入力 | 結果 |
| --- | --- |
| `Array.map` を 120 段入れ子にした式（構文の入れ子上限は 128） | `fusion passes` は到達、`fusion rounds` は未到達 |
| `Array.map` と `Array.filter` を交互に 120 段入れ子にした式 | `fusion passes` は到達、`fusion rounds` は未到達 |
| `let` で `Array.map` を 250 個・400 個・600 個つないだ関数 | `fusion passes`・`fusion rounds` とも未到達（すべて融合） |
| `Array.map` を 1 段ずつ追加する関数を 120 個つないだもの | `fusion passes`・`fusion rounds` とも未到達（融合しないプロデューサが `E1`・`E6` で残る） |
| 独立したパイプライン 200 個を持つ関数 | `fusion passes`・`fusion rounds` とも未到達（すべて融合） |

記録の呼び出しは `src/llvm.rs` の `lower_std_builders` にあり、`simplify lambdas` と同じ記録関数（`module_budget`）を使う。位置のない行の整形は、`simplify lambdas` の CLI のテストで検証している。

### レビュー指摘の修正

統合前のセルフレビューで見つかった 2 件と、章ファイルの更新漏れ 1 件を修正した。

1. **`cell-reuse ir-lines` の記録条件**: `src/llvm_recursive.rs` の `can_reuse_cell` は、行数の判定と記録を、共用体のレイアウトなどの条件と再利用の候補の有無（`eligible_scrutinees`）より前に実行していた。そのため、4,000 行を超える関数が再帰共用体の値を作るか解放するたびに記録され、セルの再利用がもともと適用されない関数（`match` を持たない関数、相互再帰の共用体を扱う関数）にも行が出力された。行数を超えたときは、報告を収集している場合に限って行数以外の条件（`reuses_cells_of`）と候補の有無を判定し、どちらも成立するときだけ記録するようにした。報告を収集していないときの判定の順序と結果は変えていないため、生成 IR は変わらない。
2. **融合レポートの `E7`**: 報告のコード生成はネイティブ構成に固定されており（決定事項 8）、`E7` の判定は上限付きの WebAssembly ヒープのときだけ実行されるため、`E7` の行は出力されることがなかった。`FusionCheck::WasmHeap` とその文面、`try_execute_fusion` の `trace.checking(FusionCheck::WasmHeap)` を削除し、`docs/language/07-diagnostics.md` の `CODE` の表から `E7` の行を削除した。同じ段落に、`--target` を指定しても報告のためのコード生成は既定のネイティブ構成で実行されることを追記した。
3. **`docs/language/01-overview-and-declarations.md`**: 依存パッケージの検査を省かずに常に全体を解析する実行の一覧が `--report parallel` だけを挙げていた。実装（`src/main.rs` の `plain_analysis` は `--report` の値にかかわらず偽になる）に合わせて、`check --report` の 4 種類すべてへ修正した。

修正後の検証結果は次のとおりである。

- `cargo fmt --all -- --check`: 差分なし。`cargo clippy --workspace --lib --bins --test suite_codegen --test suite_concurrency -- -D warnings` と `cargo clippy --lib --profile test -- -D warnings`: 警告なし。
- `cargo nextest run --locked --no-fail-fast --test suite_codegen --test suite_concurrency`: 563 件実行、563 件成功（追加した `budgets_report_names_the_cell_reuse_limit_only_where_a_cell_could_be_reused` を含む）。
- `cargo nextest run --locked --no-fail-fast --lib -E 'test(ge19_the_last_fusion_round_records_its_limit) | test(node_budget_falls_back_to_no_facts) | test(/report/)'`: 30 件成功。`cargo nextest run --locked --bin tsuzuri -E 'test(parses_report_parallel)'`: 1 件成功。
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs`: `check-cli-docs: 4 checks, 0 failed`。`node scripts/gen-docs.mjs --check`: 統合時に再生成する `docs/language.md` と `docs/architecture.md` だけが報告される。
- 生成 IR: レビューの再現プログラム 10 本と `tests/fixtures/fusion_traps`・`compact_strings`・`fusion_order` を、修正前後のコンパイラで `tsuzuri build Main.tz --emit llvm` の `-O0`・`-O3` で出力し、24 個の IR がすべて一致した。
- 報告: 再現プログラム 10 本の 3 種類の報告（テキストと JSON Lines）を修正前後で比べた。変わったのは、`cell-reuse ir-lines` の行がなくなった 2 本（`match` を持たない関数、相互再帰の共用体）の `budgets` だけである。単一の再帰共用体を作り直す関数の行（`observed 12043`）は、修正後も出力される。
- `--target`: `@cfg(os = "macos")` と `@cfg(not(os = "macos"))` の 2 つの定義を持つプログラムでは、`--target wasm32` で検査の対象になる定義が切り替わり、`--report fusion` の行もその定義のものになる。コード生成の構成は、どちらの場合もネイティブである。

### 文書更新

- `docs/language/07-diagnostics.md`: `--report` の値の一覧を 4 種類へ更新し、`excluded` の行、`--report fusion`（`CODE` の表）、`--report budgets`（`PASS NAME` の表）、JSON Lines のスキーマ、対象と順序を追記した。`docs/language.md` の再生成は統合時に `node scripts/gen-docs.mjs` で実行する。
- `README.md`: CLI の使用方法の行とオプション表の `--report` の行を更新した。
- `docs/language/01-overview-and-declarations.md`: `TSUZURI_SIMPLIFY` の不正な値が `E2000` になるコマンドの一覧に `check --report fusion`・`--report budgets` を追加した。常に全体を解析する実行の一覧の `--report parallel` を、`check --report` の 4 種類すべてへ修正した。
- `docs/architecture/01-overview-and-principles.md`: `src/specialization_report.rs` の行を更新し、`src/optimization_report.rs` の行を追加した。`docs/architecture/04-ownership-and-lowering.md`: コールバック特殊化の予算の段落に `excluded` の行への参照を追加した。`docs/architecture.md` の再生成は統合時に実行する。
- `tsuzuri-docs`（このコミットでは変更しない。同期が必要なページ）:
  - `docs/compiler/options.md`: オプション表の `--report parallel` の行を `--report parallel|specialization|fusion|budgets` へ更新する。
  - `docs/compiler/cli.md`: `--report parallel` の節に、`specialization`（PR73 の時点から未記載）・`fusion`・`budgets` の説明、行の書式、JSON Lines のスキーマを追加する。常に全体を解析する実行の一覧（560 行付近）の `--report parallel` を、`check --report` の 4 種類すべてへ修正する。

### 主な変更ファイル

- `src/optimization_report.rs`（新規）、`src/lib.rs`
- `src/main.rs`、`src/specialization_report.rs`
- `src/fusion_law.rs`、`src/llvm/emitter_expr.rs`、`src/call_specialization.rs`
- `src/last_use.rs`、`src/ranges.rs`、`src/ranges_entry.rs`、`src/llvm_recursive.rs`、`src/llvm_simplify.rs`、`src/llvm.rs`、`src/llvm/tests.rs`
- `tests/specialization_report.rs`、`tests/parallel_report.rs`
- `docs/language/07-diagnostics.md`、`docs/language/01-overview-and-declarations.md`、`docs/architecture/01-overview-and-principles.md`、`docs/architecture/04-ownership-and-lowering.md`、`README.md`
