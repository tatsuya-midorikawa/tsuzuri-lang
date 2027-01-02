# PW46: Wave 46: AI エージェント向け MCP 性能警告（`perf`・`stack_escape`）、文書検査スクリプトの古いコンパイラ防止、およびローカル Node 26／Python 3.9 互換（3 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW46 |
| 分類 | Wave（実装単位の親チケット。承認不要かつコンパイラバックエンド／標準ライブラリとファイル競合しない AI エージェント MCP 拡張・ローカル T2 検証スクリプト改善 3 件の独立編成） |
| 優先度 | P3（生成コードには影響しないが、MCP 利用エージェントが `W1016`・`W1015` を取得できない制限 `GE32`、T2 手順の直接実行時に古い `target/release/tsuzuri` を黙って使って大量エラーを出す問題 `GE33`、および手元の Node.js 26・Python 3.9 環境で T2 スイートが失敗する問題 `GE36` を解消し、日常の開発・検証速度を引き上げる） |
| 規模 | M（子チケット 3 件：`GE32` S・`GE33` S・`GE36` S。全件承認不要） |
| 依存 | [GE32](../../_features/_completed/GE32-mcp-check-perf-and-stack-escape-arguments-and-workflow-guide.md), [GE33](../../_features/_completed/GE33-doc-check-scripts-default-to-a-stale-release-compiler.md), [GE36](../../_features/_completed/GE36-local-node-suites-fail-on-node-26-and-old-python.md) |
| 後続 | – |
| 関連 | [GE20](../../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md)・[A61](../../_features/_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md)・[PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 子チケット | GE32, GE33, GE36 |
| 状態 | done |
| 起票 | 2027-01-02（Wave 33〜35 の実装・最終 T2 検証中に検出された承認不要の開発体験・MCP ツール改善 3 件を、他 Wave と競合しない即時実行可能 Wave として起票） |
| 承認 | 不要（3 件すべて承認不要。`tools.json` への省略可能キー追加は `_docs/stability.md` の後方互換範囲内であり、残る 2 件は開発・テスト用スクリプトの互換性と診断性の改善） |
| 主な影響ファイル | `src/mcp/check.rs`, `src/mcp/tools.json`, `vsc/package.json`, `vsc/src/test/ai.test.ts`, `guide/workflow.md`, `scripts/gen-docs.mjs`, `scripts/check-cli-docs.mjs`, `scripts/check-docs.mjs`, `scripts/check-guide.mjs`, `scripts/conformance.mjs`, `tests/mcp.rs`, `tests/guide.rs`, `tests/gen_docs.mjs`, `tests/check_cli_docs.mjs`, `tests/ai_cost.mjs`, `tests/integer_format_reference.py`, `tests/display_parse_reference.py`, `README.md`, `AGENTS.md` |

## 実装者向け早見

- Wave 33〜35 の実装および最終 T2 検証で見つかった、**AI エージェント・開発者向けツールとローカル検証スクリプトの 3 件（`GE32`・`GE33`・`GE36`）** を束ねる独立 Wave です。
- 本 Wave には次の 2 つの特徴があります。
  1. **全件承認不要・先行着地可能**: 3 件とも仕様承認を必要とせず、かつ `PW41`〜`PW43` の変更ファイルと一切重なりません（`PW44`・`PW45` とも `README.md` 以外のコード重複が 0 件です）。そのため Wave 番号順を待たず、任意のタイミングで独立したバッチトレイン PR として先行実装・マージできます。
  2. **以降の全 Wave のローカル T2・エージェント検証効率を改善**:
     - `GE32`: MCP の `tz_check`（および `vsc/package.json` の `languageModelTools`）に `perf`（`W1016`）と `stack_escape`（`W1015`）の省略可能 boolean 引数を追加し、`guide/workflow.md`（上限 2,990 文字以内）に `--warn perf` の案内を追加する。
     - `GE33`: `gen-docs.mjs`・`check-cli-docs.mjs`・`check-docs.mjs`・`check-guide.mjs`・`conformance.mjs` の 5 本でコンパイラバイナリの解決処理を単一モジュールへ共通化し、古い `target/release/tsuzuri` の誤用防止とソースより古いバイナリへの警告出力を追加する。
     - `GE36`: `tests/ai_cost.mjs` の Node.js 26 対応（12,000 段ネスト JSON が例外にならない環境での不正応答検査の安定化）と、`tests/integer_format_reference.py`・`tests/display_parse_reference.py` の Python 3.9 対応（`hasattr(sys, "set_int_max_str_digits")` ガード）を行う。

## 目的

1. MCP 経由で作業するエージェントが CLI と同一の `W1016`・`W1015` 診断を取得でき、`tsuzuri guide --topic workflow` から `--warn perf` を参照できるようにする（`GE32`）。
2. T2 検証で文書・適合性検査スクリプトを直接実行した際に、古い release バイナリによる無関係な大量エラーが発生しないようにし、重複していたバイナリ解決式を単一定義へ集約する（`GE33`）。
3. Node.js 20〜26 および Python 3.9 以降の手元開発環境で `ai_cost.mjs`・`integer_format.mjs`・`display_parse.mjs`（および `compact_strings_modes.mjs`）が一貫して通過するようにする（`GE36`）。

## 着手条件と停止条件

- **着手条件**: すべての前提チケット（`GE20`・`A61`）は完了済みであり、承認事項もないため、他 Wave の進捗にかかわらずいつでも着手できる。
- **停止条件**:
  - **S1**: `tz_check` で新規引数を省略した既存呼び出しの結果・所要時間や、ファイル非書き込み・子プロセス非起動の制約が変化した場合、または `guide/workflow.md` が `2,990` 文字／`guide::LIMIT_L1` 上限を超えた場合（`GE32`）。
  - **S2**: `TSUZURI_BIN` または `--bin` を明示した CI（`docs.yml`・`ci.yml`）および `check-pr-ready.mjs` のコンパイラ選択動作が変化した場合、または検査スクリプトが勝手に `cargo` ビルドを起動するようになった場合（`GE33`）。

## 子チケット一覧

| ID | 領域 | 内容 | CI スコープ | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [GE32](../../_features/_completed/GE32-mcp-check-perf-and-stack-escape-arguments-and-workflow-guide.md) | MCP・VS Code・ガイド | `tz_check` への `perf`（`W1016`）・`stack_escape`（`W1015`）引数追加、`vsc/package.json` 同期、`guide/workflow.md` 更新 | `ci:vscode` | P3 | S | 不要 |
| [GE33](../../_features/_completed/GE33-doc-check-scripts-default-to-a-stale-release-compiler.md) | 文書・適合性検査スクリプト | 5 検査スクリプトの既定コンパイラ解決関数の共通化と、ソースより古いバイナリ使用時の警告・パス表示 | `ci:targets`（`conformance.mjs`） | P3 | S | 不要 |
| [GE36](../../_features/_completed/GE36-local-node-suites-fail-on-node-26-and-old-python.md) | ローカルテスト互換性 | `tests/ai_cost.mjs` の Node.js 26 互換化と Python 参照値生成スクリプト 2 本の Python 3.9 互換化 | `ci.yml` | P3 | S | 不要 |

## 仕様・レーン構成（G70）

プルリクエストのレビュー収束後は `ci:vscode` と `ci:targets`（`scripts/conformance.mjs` 変更分）を付与して 1 回だけ CI を実行します。

- **Lane 1（MCP・ガイド・文書検査スクリプト）**: `GE32` → `GE33`（`README.md` を共有するため直列；`src/mcp/check.rs`, `src/mcp/tools.json`, `vsc/package.json`, `vsc/src/test/ai.test.ts`, `guide/workflow.md`, `scripts/{gen-docs,check-cli-docs,check-docs,check-guide,conformance}.mjs`, `AGENTS.md`）
- **Lane 2（Node 26／Python 3.9 ローカルテスト互換）**: `GE36`（`tests/ai_cost.mjs`, `tests/integer_format_reference.py`, `tests/display_parse_reference.py` — 全リポジトリの他未着手チケットと完全非重複）

## 決定事項

- **D1（他 Wave の親依存を持たない独立編成）**: `PW46` は `PW41`〜`PW45` のいずれの成果物にも依存せず、むしろ先行着地させることで他 Wave 作業中のローカル T2 誤失敗（`GE33`・`GE36`）を防げるため、親チケットの `依存` に前 Wave を入れず独立着地可能とする。

## テスト計画

- `cargo nextest run --locked --test suite_tooling`（`mcp`・`guide`）、`cd vsc && npm run check-types && npm run lint && npm run test:unit`、`TSUZURI_BIN=target/debug/tsuzuri node scripts/check-guide.mjs`、`node tests/gen_docs.mjs`、`node tests/check_cli_docs.mjs`、`node tests/check_pr_ready.mjs`、`node tests/ai_cost.mjs`、`node tests/integer_format.mjs target/debug/tsuzuri`、`node tests/display_parse.mjs target/debug/tsuzuri`、および `node scripts/check-pr-ready.mjs` を実行する。

## 受け入れ条件

- [x] 全子チケット（`GE32`・`GE33`・`GE36`）が完了し、`_features/_completed/` へ移動されている。
- [x] `tz_check` の `perf`・`stack_escape` スキーマと診断出力が CLI `--warn` および `vsc/package.json` と一致し、`guide/workflow.md` が文字数上限内で通過する。
- [x] 5 本の検査スクリプトが共通関数でコンパイラパスを解決し、古いバイナリ警告とパス付きエラー表示が `tests/gen_docs.mjs` で検証されている。
- [x] `tests/ai_cost.mjs`（Node.js 24／26）および Python 参照値スクリプト 2 本（Python 3.9／3.11+）が通過する。
- [x] `node scripts/check-pr-ready.mjs`・対象 CI ワークフロー（`ci.yml`・`ci:vscode`・`ci:targets`）が通過する。
