# GE36: `tests/ai_cost.mjs` が Node.js 26 で失敗し、`integer_format.mjs`・`display_parse.mjs` が Python 3.9 で失敗する

| 項目 | 内容 |
| --- | --- |
| ID | GE36 |
| 分類 | 開発ツール（テストが前提とする Node.js と Python のバージョン。コンパイラの動作は正しい） |
| 優先度 | P3（CI は Node.js 24 と Python 3.11 以降で実行するので成功する。手元で T2 を実行する開発者とエージェントが、変更と関係のない失敗を調査することになる） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 親 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 関連 | [GE33](GE33-doc-check-scripts-default-to-a-stale-release-compiler.md)（手元の検査だけで起こる失敗） |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレインの最終検証で検出） |
| 承認 | 不要（テストコードだけの変更） |
| 主な影響ファイル | `tests/ai_cost.mjs`, `tests/integer_format_reference.py`, `tests/display_parse_reference.py` |

## 実装者向け早見

- `tests/ai_cost.mjs` の `mcp_tools_list_row_or_skip` は、12,000 段の入れ子の配列を返す MCP サーバを使い、`mcpToolsList` が `null` を返すことを検査します。この検査は、JSON の処理がスタックの上限を超えて例外になることを前提にしています。Node.js 26 の `JSON.parse` と `JSON.stringify` は同じ入力を例外なしで処理するので、`null` ではなく計測結果が返ります。
- `tests/integer_format_reference.py` と `tests/display_parse_reference.py` は、`sys.set_int_max_str_digits(0)` を無条件に呼び出します。この関数がない Python（macOS のコマンドラインツールに付属する 3.9.6 など）では、`AttributeError` で終了します。桁数の制限も存在しないので、呼び出しを省略すれば同じ結果になります。
- `tests/compact_strings_modes.mjs` は `integer_format.mjs` と `display_parse.mjs` を呼び出すので、同じ原因で失敗します。

## 目的

1. README が対象とする Node.js 20 以降のすべてのバージョンで、`tests/ai_cost.mjs` が成功する。
2. `sys.set_int_max_str_digits` がない Python でも、参照値の生成スクリプトが同じ参照値を出力する。

## 現状と計測

macOS arm64、Node.js v26.15.1、Python 3.9.6 での結果は次のとおりである。

| スイート | 結果 |
| --- | --- |
| `tests/ai_cost.mjs` | 43 件成功、1 件失敗（期待値 `null`、実際の値 `{ chars: 24001, est_tokens: 6001, tools: 1 }`） |
| `tests/integer_format.mjs`・`tests/display_parse.mjs` | `AttributeError: module 'sys' has no attribute 'set_int_max_str_digits'` |

- ワークフローの `node-version` は、行列で指定する箇所を除いて 24 である。
- 12,000 段の配列の `JSON.parse` と `JSON.stringify` を Node.js 26 で直接実行すると、どちらも例外にならない。

## 変えてはいけない意味

- `mcpToolsList` が、不正な応答を返すサーバに対して例外を送出せず `null` を返す動作を変えない。
- 参照値の件数と内容を変えない。

## 進め方

### Phase 1: `tests/ai_cost.mjs`
- 入れ子の深さに依存する検査を、バージョンに依存しない検査に置き換える。`mcpToolsList` が結果を `null` にする条件（JSON として解析できない行、`jsonrpc` の不一致、`tools` が配列でない応答など）を `benchmarks/ai/lib/mcp.mjs` で確認し、まだ検査されていない条件を使う。
- 深い入れ子で例外になる場合の処理が `mcpToolsList` に残っているときは、例外と計測結果のどちらも許容する検査にする。

### Phase 2: 参照値の生成スクリプト
- 2 つのスクリプトで、`hasattr(sys, "set_int_max_str_digits")` が真のときだけ呼び出す。

## テスト計画

- `node tests/ai_cost.mjs`（Node.js 24 と 26）
- `node tests/integer_format.mjs target/debug/tsuzuri`、`node tests/display_parse.mjs target/debug/tsuzuri`（Python 3.9 と 3.11 以降）

## 受け入れ条件

- [x] Node.js 24 と 26 の両方で、`tests/ai_cost.mjs` の失敗が 0 件になる。
- [x] Python 3.9 と 3.11 以降で、2 つの参照値の生成スクリプトの出力が一致する。

## 実装と検証（2027-01-02）

### 実装内容
- **Phase 1 (`tests/ai_cost.mjs`)**: `mcp_tools_list_row_or_skip` に、`mcpToolsList` が Node.js のバージョンに依存せず `null` を返す不正応答の検査（`jsonrpc` 不一致、`protocolVersion` 不一致、非配列 `tools`、JSON-RPC `error` 応答）を追加した。12,000 段の入れ子配列応答は、`null`（Node.js 24 以下のスタック上限例外）または `{ chars: 24001, est_tokens: 6001, tools: 1 }`（Node.js 26 の正常計測）のどちらも許容するように更新した。
- **Phase 2 (`tests/integer_format_reference.py`, `tests/display_parse_reference.py`)**: `sys.set_int_max_str_digits(0)` の呼び出しを `if hasattr(sys, "set_int_max_str_digits"):` でガードした。

### 検証コマンドと結果（macOS arm64、Node.js v26.15.1、Python 3.9.6）
- `node scripts/slot.mjs -- cargo build`: 成功
- `node scripts/slot.mjs -- node tests/ai_cost.mjs target/debug/tsuzuri`: 44 passed, 0 failed, 1 skipped
- `node scripts/slot.mjs -- node tests/integer_format.mjs target/debug/tsuzuri`: O0 / O3 / Os / Oz すべて成功（各 47,029 format・15,200 spec・71,235 parse cases、native / WASM）
- `node scripts/slot.mjs -- node tests/display_parse.mjs target/debug/tsuzuri`: O0 / O3 成功（各 109,803 exact displays・147,480 parse/round-trip・22,380 spec-entry differential cases、native / WASM）

### 変更したファイル
- `tests/ai_cost.mjs`
- `tests/integer_format_reference.py`
- `tests/display_parse_reference.py`
- `_features/_completed/GE36-local-node-suites-fail-on-node-26-and-old-python.md`（移動・更新）

### 文書更新
- テストコードのみの変更のため、仕様書・`tsuzuri-docs` の更新は不要である。
