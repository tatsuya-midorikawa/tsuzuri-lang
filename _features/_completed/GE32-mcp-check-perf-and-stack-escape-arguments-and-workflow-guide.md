# GE32: MCP の `tz_check` に `perf`・`stack_escape` の引数を追加し、`guide/workflow.md` で `--warn perf` を案内する

| 項目 | 内容 |
| --- | --- |
| ID | GE32 |
| 分類 | ツール（AI エージェント向けの入出力。CLI の `--warn` の 5 つの値のうち、MCP の `tz_check` が受け付けるのは `implicit_copy` だけである） |
| 優先度 | P3（CLI では `--warn perf`・`--warn stack-escape` を指定できる。MCP だけを使うエージェントは `W1016`・`W1015` を取得できず、`tsuzuri guide` も `--warn perf` を案内しない） |
| 規模 | S |
| 依存 | [GE20](GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) |
| 後続 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 親 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 関連 | [A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md)（`--warn stack-escape`、`W1015`）・[GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。GE20 の実装報告の起票候補 1・2 と、GE20 の決定事項 D9） |
| 承認 | 不要（`tools.json` へ省略可能な引数のキーを追加する。`_docs/stability.md` は、キーの削除と改名を互換のない変更とし、キーの追加は互換のない変更に含めていない） |
| 主な影響ファイル | `src/mcp/check.rs`, `src/mcp/tools.json`, `vsc/package.json`, `guide/workflow.md`, `tests/mcp.rs`, `tests/guide.rs`, `vsc/src/test/ai.test.ts`, `README.md` |

## 実装者向け早見

- CLI の `--warn` は、`implicit-copy`・`perf`・`stack-escape`・`untrusted-extern`・`unwrap` の 5 つの値を受け付けます。MCP の型検査ツール `tz_check` の引数は `path`・`warnings`・`implicit_copy` の 3 つで、`implicit-copy` 以外の opt-in の警告を取得できません。
- GE20 は、A61 の `stack-escape` も MCP に追加されていないことを理由に、`perf` を追加しませんでした（決定事項 D9）。このチケットで 2 つを同時に追加します。
- `guide/workflow.md`（`tsuzuri guide --topic workflow` の本文）には `--warn implicit-copy` の行だけがあります。文字数の上限は 2,990 で、現在は 2,812 文字です。`--warn perf` の案内は、残りの 178 文字に収めます。
- `tz_check` の引数の定義は 3 か所にあります: `src/mcp/tools.json`、`src/mcp/check.rs` の `run`、`vsc/package.json` の `languageModelTools`。`vsc/src/test/ai.test.ts` が、VS Code のスキーマと `tools.json` の一致を検査します。

## 目的

1. MCP だけを使うエージェントが、`W1016`（2 乗時間になる箇所）と `W1015`（スタックからヒープへ昇格する箇所）を `tz_check` で取得できるようにする。
2. `tsuzuri guide --topic workflow` を読んだエージェントが、`--warn perf` の用途を把握できるようにする。

## 現状と計測

- 再現: `tsuzuri mcp` の `tools/list` で `tz_check` のスキーマを見る。`inputSchema` の `properties` は `path`・`warnings`・`implicit_copy` で、`additionalProperties` は `false` である（`src/mcp/tools.json`）。`perf`・`stack_escape` に相当する引数はない。
- `src/mcp/check.rs` の `run` は、`implicit_copy` が真のときに `crate::copies::warnings(&module)`（`W1006`）を診断へ追加する。`copies::quadratic_warnings`（`W1016`）と `copies::stack_escape_warnings`（`W1015`）は呼び出さない。
- `vsc/package.json` の `languageModelTools` の `tz_check` に相当するツールも、`implicit_copy`（「Also report W1006 implicit array/list copies.」）だけを持つ。
- CLI（`src/main.rs`）は、`--warn` の値を D-55 の固定順（`implicit-copy`・`perf`・`stack-escape`・`untrusted-extern`・`unwrap`）で受け付ける。
- GE20 の決定事項 D9: 「MCP の `check` ツールの引数は `implicit_copy` だけで、A61 の `stack-escape` も追加されていないので、`perf` も追加しない。`guide/workflow.md` は変更していない（文字数の上限 2,990 に対して現在 2,812 文字）。」
- `guide/workflow.md` の「Performance and debugging」の節には、「`tsuzuri check . --warn implicit-copy` shows hidden O(n) copies (W1006).」の行がある。`--warn perf`・`--warn stack-escape` の行はない。上限は `src/guide.rs` の `CHAPTER_LIMITS`（`("workflow", 2_990)`）で定義されている。`tests/guide.rs` の `guide_sizes_stay_within_the_limits` は、章ごとの上限に加えて、全章を合わせた文字数の上限（`guide::LIMIT_L1`）も検査する。
- `_docs/stability.md` は、`tsuzuri mcp` の安定性の対象を「ツールの名前、引数のキーと値、`structuredContent` のキー（キーは増えることがあります）」とし、「`tools.json` のキーを消す・改名するのは互換のない変更です」と書いている。
- `W1016` の解析は、`-O3` と同じ簡約・融合・昇格をモジュールに対して実行する（GE20 の決定事項 D1 の理由 1）。`tz_check` の所要時間が、`perf` を指定したときにどれだけ増えるかの計測値は、報告にない。

## 変えてはいけない意味

- `tz_check` の既存の引数（`path`・`warnings`・`implicit_copy`）のキー、既定値、結果を変えない。追加する引数の既定値は `false` で、指定しない呼び出しの結果と所要時間を変えない。
- 追加する引数が返す診断は、同じ入力に対する CLI の `tsuzuri check --warn perf --json`・`--warn stack-escape --json` の診断（コード、位置、メッセージ、`help`、修正）と一致する。
- `tsuzuri mcp` はファイルを書かず、子プロセスを起動しない（`README.md` の MCP の説明）。`perf` の解析がコード生成を実行しても、成果物を書き出さない。
- `guide/workflow.md` は 2,990 文字（Unicode のコードポイント数）以内に収め、全章を合わせた文字数も `guide::LIMIT_L1` 以内に収める。上限の値と、既存の行の内容を変えない。

## 進め方

### Phase 1: `tz_check` の引数
- `src/mcp/tools.json` の `tz_check` に、`perf`（`W1016`）と `stack_escape`（`W1015`）の `boolean` の引数（既定値 `false`）を追加する。`untrusted-extern`・`unwrap` を同じ変更で追加するかどうかを決め、追加しない場合は理由をこのチケットに記録する。
- `src/mcp/check.rs` の `run` で、引数が真のときに `copies::quadratic_warnings`・`copies::stack_escape_warnings` の結果を診断へ追加する。CLI（`src/main.rs`）が警告を集める処理と同じ関数を呼び出し、順序と重複の除去を CLI と同じにする。
- `vsc/package.json` の `languageModelTools` に同じ引数を追加し、`vsc/src/test/ai.test.ts` の一致の検査を通す。
- `perf` を指定した `tz_check` の所要時間を、`benchmarks/` の中規模のプロジェクトで計測し、このチケットに記録する（共有 CI のしきい値にはしない）。

### Phase 2: 案内の文書
- `guide/workflow.md` の「Performance and debugging」の節に、`--warn perf`（`W1016`）の行を 1 行追加する。2,990 文字を超える場合は、`--warn implicit-copy` の行と 1 行にまとめる。
- `README.md` の MCP の節と、`tsuzuri-docs` の MCP のページ・CLI のページに、追加した引数を記載する。

## テスト計画

- `cargo nextest run --locked --test suite_tooling`（`mcp`、`guide`）
- `cargo nextest run --locked -p tsuzuri --lib`
- `node scripts/check-guide.mjs`（`TSUZURI_BIN=target/debug/tsuzuri` を指定する）
- `node scripts/check-cli-docs.mjs`
- `vsc` のユニットテスト（`vsc/src/test/ai.test.ts`）と型検査

## 受け入れ条件

- [x] `tsuzuri mcp` の `tools/list` が返す `tz_check` のスキーマに、`perf` と `stack_escape` の `boolean` の引数（既定値 `false`）がある。
- [x] `perf: true` を指定した `tz_check` が、`tests/diagnostics.rs` の `ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form` と同じ入力に対して、CLI の `--warn perf --json` と同じ `W1016` の診断（種類 3 つ、位置、件数）を返すことを、`tests/mcp.rs` のテストが検査する。
- [x] `stack_escape: true` を指定した `tz_check` が、CLI の `--warn stack-escape --json` と同じ `W1015` の診断を返す。
- [x] 引数を指定しない `tz_check` の結果が、変更の前後で一致する。
- [x] `vsc/src/test/ai.test.ts` の「VS Code languageModelTools schemas match MCP tools.json constraints」が通過する。
- [x] `guide/workflow.md` に `--warn perf` と `W1016` の記載があり、`tests/guide.rs` の `guide_sizes_stay_within_the_limits` が、上限の値を変更せずに通過する。
- [x] `perf` を指定したときと指定しないときの `tz_check` の所要時間が、このチケットに記録される。

## 実装と検証（2027-01-02）

### 設計判断
- **`untrusted_extern`・`unwrap` を本チケットで追加しない理由**: `untrusted-extern`（`W1013`）と `unwrap`（`W1014`）は性能解析ではなく安全性・監査向けの検査であり、`untrusted-extern` はマニフェストの信頼ポリシー検証エラー（`Result`）を返す経路を持つ。本チケットでは `tz_check` の追加引数を性能・メモリ解析系の 3 項目（`implicit_copy`・`perf`・`stack_escape`）に統一し、`tools/list` のトークン消費増を最小限に抑えた。
- **警告収集の共通化**: `src/copies.rs` に `collect_opt_in_warnings` を追加し、D-55 の固定順（`implicit-copy` → `perf` → `stack-escape`）で警告を収集して、`src/mcp/check.rs` が `module.warnings` のソート後に連結して `DiagnosticSet::from_diagnostics(..., 0)` へ渡すことで CLI（`src/main.rs`）と順序・重複除去を一致させた。

### 計測結果（`tz_check` の所要時間）
macOS arm64、dev バイナリ（`target/debug/tsuzuri`、`TSUZURI_CACHE_DIR=""`、ウォームアップ 1 回 + 5 回計測の中央値）:

| プロジェクト | ファイル数 | `perf` 省略（中央値） | `perf: true`（中央値） | 差分 |
| --- | --- | --- | --- | --- |
| `benchmarks/ai/corpus/shop` | 6 | 0.9 ms | 1.0 ms | +0.1 ms |
| `benchmarks/apps` | 1 | 2.3 ms | 2.5 ms | +0.2 ms |
| `benchmarks/algorithm/deflate/tsuzuri_fp` | 2 | 5.0 ms | 5.0 ms | +0.0 ms |

### `guide/workflow.md` の文字数
- 変更後: 2,906 文字（上限 2,990 文字、残り 84 文字）。`tests/guide.rs` の `guide_sizes_stay_within_the_limits` および `scripts/check-guide.mjs` を上限変更なしで通過した。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: 成功
- `cargo clippy --workspace --all-targets -- -D warnings`: 警告 0 件で成功
- `cargo build`: 成功
- `cargo nextest run --locked --test suite_tooling -E "test(/^mcp::/) | test(/^guide::/)"`: 全件通過
- `cargo nextest run --locked -p tsuzuri --lib`: 全件通過
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-guide.mjs`: `Guide: 9 checked examples, 17 native runs (O0/O3), 2 test projects.`
- `cd vsc && npm run check-types && npm run lint && npm run test:unit`: 61 passed, 0 failed

### 変更したファイル
- `src/copies.rs`
- `src/mcp/tools.json`
- `src/mcp/check.rs`
- `vsc/package.json`
- `vsc/src/test/ai.test.ts`
- `guide/workflow.md`
- `README.md`
- `tests/mcp.rs`
- `_features/_completed/GE32-mcp-check-perf-and-stack-escape-arguments-and-workflow-guide.md`（移動・更新）

### 文書更新（`tsuzuri-docs` 同期メモ）
- `README.md` の `MCP サーバー (tsuzuri mcp)` 節へ `tz_check` の `implicit_copy`・`perf`・`stack_escape` 引数を追記した。
- 伴走リポジトリ `tsuzuri-docs` の `docs/compiler/mcp.md`（`tz_check` の引数表）と `docs/compiler/cli.md` への同期が必要である。
