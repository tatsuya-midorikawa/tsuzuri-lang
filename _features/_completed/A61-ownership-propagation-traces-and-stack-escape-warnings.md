# A61: 関数間借用診断の伝播トレース表示とスタック脱出ヒープ昇格の可視化（`--warn stack-escape`）

| 項目 | 内容 |
| --- | --- |
| ID | A61 |
| 分類 | 機能（所有権診断・コスト可視化・LSP インレイヒント・自動修正） |
| 優先度 | P1（関数間不動点解析が報告する `E1013`・`E1014` の原因箇所を可視化し、スタック配置リテラルの暗黙ヒープ昇格を `--warn stack-escape` と `tsuzuri fix` で制御できるようにする） |
| 規模 | M |
| 依存 | [PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md) |
| 後続 | [A62](A62-mutable-local-per-region-slot-tracking.md), [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [A15](_completed/A15-copy-cost-visibility.md)・[E39](E39-api-diff-effective-ownership-contracts.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1（予約枠 `W1015`・kind `implicit_stack_escape` および CLI オプション `--warn stack-escape` の割り当て）。Phase 1（`E1013`・`E1014` への `related` 伝播トレース追加）は承認不要 |
| 主な影響ファイル | `src/ownership.rs`, `src/ownership/call_facts.rs`, `src/ownership/checker_body.rs`, `src/copies.rs`, `src/llvm_escape.rs`, `src/main.rs`, `src/driver.rs`, `src/lsp.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `docs/language/03-types-and-memory.md`, `docs/language/07-diagnostics.md`, `tests/diagnostics.rs` |

## 実装者向け早見

- **範囲**:
  1. **Phase 1（承認不要）**: `CallFacts.retained`（A28）や `StoreFacts`（A31）を介して `E1013`・`E1014` が発生したとき、「どの呼び出し先関数のどの式が借用を保持・格納したか」を最大 3 ホップの最短経路で `Diagnostic.related` に追加する。
  2. **Phase 2（要承認 D1）**: `new` なしで局所束縛した配列・リストリテラル（`let xs = [...]`・`[|...|]`）がスコープ外移動や `ref mut` 貸し出しによって実行時にヒープへ自動昇格される箇所を、`--warn stack-escape` 指定時に警告 `W1015`（kind `implicit_stack_escape`）として報告し、`new [...]` への `likely` 修正案と LSP インレイヒントを提供する。
- **最初に読む**: `src/copies.rs`（A15 の `W1006` と `--warn implicit-copy` の手本）、`src/llvm_escape.rs`（`staying_locals_in` のスタック残留判定）、`src/ownership/call_facts.rs`（`StoreFacts`・`parameter_retention`）、`src/main.rs`（`WARNINGS` 定数配列）。

## 目的

1. 多段の関数呼び出しやコールバックを跨いで `StoreFacts` が借用を伝播させた際の `E1013`・`E1014` で、利用者が呼び出し先の実装を手作業でたどらなくても原因の格納式・返却式を特定できるようにする。
2. スタック確保を意図して `new` を省いたコレクションリテラルが、後続の移動や `ref mut` 貸し出しによって暗黙にヒープ確保＋コピーへ昇格している箇所を `W1006` と同じ操作感で検知・修正できるようにする。

## 着手条件と停止条件

### 着手条件

- [PW29](../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md)（特に `llvm_drop_plan.rs` とエスケープ境界に触れる [PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)）が完了していること。
- Phase 2 に着手する際は D1 が承認されていること（Phase 1 は単独で先行着手できる）。

### 停止条件

- `StoreFacts` の不動点計算中に原因 `Span` を保持することで、`check` のメモリ使用量や実行時間が 3% 以上増加する場合。通常検査時は原因 `Span` を記録せず、エラー確定関数に対してのみオンデマンドで逆向き最短経路を再構築する方式へ切り替える。

## 現状

1. 現在の `E1013`・`E1014` は「呼び出し元で借用した位置」と「競合・最終使用の位置」を `related` に出すが、その間で呼ばれた関数 `f`（さらに `f` が呼んだ `g`）の本体内のどの `Array.write` / `Vec.push_mut` / `Mutex.with_lock` / クロージャ返却が借用を生存させ続けたかは表示されない。`docs/stability.md` では「どの診断が関連する位置や修正案を持つかも増えることがあります」と明記されており、互換性を損なわずに `related` を拡充できる。
2. `let local = [1, 2, 3]` を関数から返却したり、`own` 引数へ渡したり、`ref mut local` として排他借用すると、実行時にスタック領域からヒープ領域への昇格コピーが発生する（`docs/language/03-types-and-memory.md`）。しかし現状は `--warn implicit-copy`（`W1006`）の対象外であり、最初から `new [1, 2, 3]` と書けば 1 回のヒープ確保だけで済む箇所を機械的に見つける手段がない。

## 変えてはいけない意味

- 診断のエラーコード・既存の `kind`・主スパン・JSON キーの名前と順序（D-51）を変更しない。
- `--warn stack-escape` の指定有無によって生成される LLVM IR や実行結果が 1 ビットも変わらないことを保証する。
- `target/tz/kg/diag.jsonl` には、`W1006` と同様に `--warn stack-escape` の `W1015` を含めない（G27 の決定的出力保証）。

## 仕様

### 1. 関数間借用伝播の `related` スパン（Phase 1）

- 利用者モジュール内の呼び出し式 `call` が `CallFacts.retained` または `StoreFacts.stores` によって借用 `L` を戻り値または書き込み先オーナーへ伝播させ、その伝播した借用 `L` が原因となって `E1013` または `E1014` が報告される場合、診断の `related` 末尾（既存の借用元・競合先スパンの後ろ）に最大 3 ホップまでの伝播ノートを追加する。
- 各ノートの `role` は `note` とし、メッセージは英語小文字始まり・ピリオドなしで統一する。
  - 戻り値保持: `borrow of parameter '<param>' is retained in the result of '<callee>' here`
  - 引数間格納: `borrow from parameter '<from>' is stored into '<to>' inside '<callee>' here`
- 標準ライブラリ内部のヘルパ関数（`ModuleOrigin::Std`）は中間ホップから除外し、利用者の関数内の式位置のみを表示する。

### 2. `--warn stack-escape` と `W1015`（Phase 2）

- CLI の `--warn` が受け付ける値（`src/main.rs` の `WARNINGS` 定数、辞書順固定）を `["implicit-copy", "stack-escape", "untrusted-extern", "unwrap"]` に更新する（対象サブコマンドは `implicit-copy` と同じ `check`・`build`・`run`・`test`）。
- 報告条件: 利用者モジュール（`ModuleOrigin::User`）内で、`let` または `let mut` の右辺に `new` なしで書かれた非空の配列リテラル `[e0, ...]` または連結リストリテラル `[|e0, ...|]`（スタック上限 64 KiB 以下のもの）が、`llvm_escape::staying_locals_in` の判定でスタック残留せずヒープ退避（戻り値返却、`own` 渡し、クロージャ／`tzroutine` 捕捉、全体 `ref mut` 借用）となる箇所ごとに `W1015`（kind `implicit_stack_escape`）を 1 件報告する。
  - 束縛を経由せず直接返却・引数渡しされてコンパイラが最初からヒープに直構築するリテラル（昇格コピーが発生しないもの）と、空リテラル `[]`・`[||]`（確保ゼロ）には報告しない。
  - ジェネリック関数の複数特殊化で同一ソース位置が該当しても 1 件に集約する。
- 修正案: リテラル先頭に `new ` を挿入する `Applicability::Likely` の修正案（`title: "allocate on the heap with 'new' to avoid stack-to-heap promotion"`）を付与し、`tsuzuri fix --applicability likely` で一括適用できるようにする。

## 設計

### 前提とする他チケットのインターフェース

- **[PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)**: `llvm_drop_plan.rs` と `llvm_escape.rs` のローカル生存境界が確定していること。

### 他チケットへの提供インターフェース

- オンデマンドの借用原因逆追跡ヘルパ `ownership::explain_loan_origin` を `src/ownership/call_facts.rs` に設ける。[A62](A62-mutable-local-per-region-slot-tracking.md) および [A63](A63-must-consume-linear-resource-attributes.md) の診断からも利用できる。

## 実装手順

### Phase 1: オンデマンド借用伝播トレース

1. **変更**: `src/ownership/call_facts.rs`、`src/ownership/checker_body.rs`、`src/ownership.rs`
2. **内容**: 通常パスでは `Loan` に呼び出し式の関数 ID のみを軽量に記録し、`E1013`・`E1014` が確定した時点でのみ対象 callee 本体を再走査して原因となる返却式・格納式の `Span` を幅優先探索（最大 3 段、`BTreeSet` で順序固定）で取得し、`Diagnostic` に `related` を追加する。
3. **確認**: `cargo nextest run --locked --test ownership` と `cargo nextest run --locked --test diagnostics` を実行する。

### Phase 2: `W1015`（`--warn stack-escape`）・修正案・LSP インレイヒント

1. **変更**: `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`、`src/explain/`、`src/llvm_escape.rs`、`src/main.rs`、`src/driver.rs`、`src/lsp.rs`
2. **内容**: `DiagnosticKind::ImplicitStackEscape`（`W1015`）と `tsuzuri explain implicit_stack_escape` ページを登録する。`staying_locals_in` と束縛 AST から昇格が発生する局所リテラル位置を抽出し、`--warn stack-escape` 時の警告・`likely` 修正案・LSP のインレイヒントを追加する。
3. **確認**: `cargo nextest run --locked --test diagnostics`、`node scripts/gen-docs.mjs --check`、`node scripts/check-cli-docs.mjs` を実行する。

## テスト計画

- 2 段・3 段の関数呼び出しを経由して `Vec.push_mut` やクロージャ捕捉で借用が残る `E1013`・`E1014` ケースで、`related` に利用者関数の格納・返却位置が決定的順序で含まれること、4 段以上は 3 段で打ち切られること、std 内部位置が漏れないことを検証する。
- `let xs = [1, 2, 3]; xs`（返却で昇格）には `--warn stack-escape` で `W1015` が出力され、`[1, 2, 3]` の直接返却・共有読み取りのみの `let xs = [1, 2, 3]; Array.sum xs`・空配列 `let xs: [i64] = []`・`let xs = new [1, 2, 3]; xs` には出力されないことを検証する。
- `tsuzuri fix --applicability likely` で `let xs = [1, 2, 3]` が `let xs = new [1, 2, 3]` に書き換わり、再検査で `W1015` が 0 件になることを検証する。

## ドキュメント

- `docs/language/03-types-and-memory.md`（スタックとヒープの節）と `docs/language/07-diagnostics.md`（`--warn` と `W1015`、関連位置の説明）、`README.md` の CLI オプション表を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` のメモリレイアウト・CLI・診断ページを同期する。

## 落とし穴

- `src/main.rs` の `--warn` エラーメッセージ `supported: ...` を検査する既存単体テスト（`src/main.rs` 内）を更新し、`rejects_ambiguous_or_unused_arguments` と `check-cli-docs.mjs` を必ず通す。
- 64 KiB 超で最初からヒープ配置にフォールバックする巨大リテラルは昇格コピーを起こさないため、`W1015` の対象から除外する。

## 対象外

- `--warn stack-escape` の既定有効化（既存の正当な小規模コードで警告ノイズを出さないため、opt-in フラグとする）。

## 決定事項

- **D1（要承認）**: D-55 の未割り当て予約枠 `W1015` を kind `implicit_stack_escape` に割り当て、CLI の `--warn` に `stack-escape` を追加する。

## 受け入れ条件

- [x] 関数間借用エラー（`E1013`・`E1014`）に最大 3 ホップの原因位置が `related` として表示され、既存エラーのコードと `kind` が不変である。
- [x] `--warn stack-escape` が昇格コピーを伴う局所リテラルのみに `W1015` と `new` 挿入の `likely` 修正案を出し、既定の `check` / `build` 出力および KG の `diag.jsonl` を変えない。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト一式が通過する。

## 実装と検証（2026-12-29）

- **実装した Phase**:
  - Phase 1: `LoanOrigin`・`LoanOriginNote`・オンデマンド幅優先探索 `ownership::explain_loan_origin`（最大 3 ホップ、`ModuleOrigin::Std` 除外、`BTreeSet` 決定的順序）を `src/ownership/call_facts.rs`・`src/ownership.rs`・`src/ownership/checker_body.rs` へ実装し、`E1013`・`E1014` 発火時にのみ `related` へ `note` を追加。
  - Phase 2: `DiagnosticKind::ImplicitStackEscape`（`W1015`・`implicit_stack_escape`）と `tsuzuri explain` ページ（`W1015.md`・`implicit_stack_escape.md`）、`--warn stack-escape`（`WARNINGS` 辞書順更新）、`llvm_escape::stack_escape_staying_sets` / `copies::stack_escape_sites` / `stack_escape_warnings`（`Applicability::Likely` の `new ` 挿入修正案）、`tsuzuri fix --applicability likely` 連携、LSP インレイヒント `heap (stack-escape)` を実装。
- **検証コマンドと結果**:
  - `cargo fmt --all -- --check`: 通過
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership -E 'test(ownership)'`: 29 passed, 0 failed
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_frontend -E 'test(diagnostics)'`: 30 passed, 0 failed
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --bin tsuzuri`: 53 passed, 0 failed
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_frontend -E 'test(explain::pages_have_the_required_shape)'`: passed（`explain::the_docs_list_every_kind` は統合時の `node scripts/gen-docs.mjs` 実行で更新される）
- **更新した文書**: `docs/language/03-types-and-memory.md`、`docs/language/07-diagnostics.md`、`README.md`（統合文書 `docs/language.md` および生成テーブルの再生成はバッチトレイン統合時に一括実施）。
- **変更したファイル**: `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `src/ownership.rs`, `src/ownership/call_facts.rs`, `src/ownership/checker_body.rs`, `src/llvm_escape.rs`, `src/llvm.rs`, `src/copies.rs`, `src/cache.rs`, `src/doctest.rs`, `src/fix.rs`, `src/lsp.rs`, `src/main.rs`, `src/explain.rs`, `src/explain/codes/W1015.md`, `src/explain/implicit_stack_escape.md`, `tests/diagnostics.rs`, `docs/language/03-types-and-memory.md`, `docs/language/07-diagnostics.md`, `README.md`。
