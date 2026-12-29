# E41: `doc`・`api-diff`・`kg`・`find`・LSP・VS Code 拡張における `io def` / `io (...)` 対応

| 項目 | 内容 |
| --- | --- |
| ID | E41 |
| 分類 | 機能（開発ツール・ドキュメント生成・公開 API 差分・知識グラフ・言語サーバー・エディタ支援） |
| 優先度 | P1（[A64](A64-direct-style-io-def-and-io-effect-boundaries.md) で追加される `io def` と `io (...)` 関数型を全開発ツールで正確に表示・検索・互換性検証できるようにする） |
| 規模 | M |
| 依存 | [A64](A64-direct-style-io-def-and-io-effect-boundaries.md), ([E39](E39-api-diff-effective-ownership-contracts.md)) |
| 後続 | [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 関連 | [A19](A19-pure-functions.md)・[G25](G25-type-search-and-typed-holes.md)・[G27](G27-kg-schema-and-builder.md)・[E38](E38-api-diff-and-doc-read-only-the-host-target.md)・[E39](E39-api-diff-effective-ownership-contracts.md) |
| 親 | [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 状態 | done |
| 起票 | 2026-12-29（[A64](A64-direct-style-io-def-and-io-effect-boundaries.md) とファイル非重複で並列実装できる開発ツール連携チケットとして分離起票） |
| 承認 | 承認済み: D1（`tsuzuri api-diff` における `pure def` ↔ `def` ↔ `io def` 間の互換・非互換判定規則） |
| 主な影響ファイル | `src/docgen.rs`, `src/api_diff.rs`, `src/kg_capture.rs`, `src/find.rs`, `src/lsp.rs`, `src/guide.rs`, `vsc/syntaxes/tsuzuri.tmLanguage.json`, `docs/stability.md`, `tests/api_diff.rs`, `tests/docs.rs` |

## 実装者向け早見

- **範囲**: [A64](A64-direct-style-io-def-and-io-effect-boundaries.md) が導入する `FnPurity::Io`（`io def` / `io fn` / `io (...)`）について、`tsuzuri doc`・`tsuzuri api-diff`・`tsuzuri kg`・`tsuzuri find`・`tsuzuri lsp`（ホバー／補完／セマンティックトークン）・`tsuzuri guide`・VS Code TextMate 文法（`vsc/`）を `pure def` と同水準で対応させる。
- **最初に読む**: `src/docgen.rs`（`pure def` のシグネチャ出力箇所）、`src/api_diff.rs`（`is_pure` の比較箇所）、`src/kg_capture.rs`、`src/find.rs`、`vsc/syntaxes/tsuzuri.tmLanguage.json`。

## 目的

公開 API ドキュメント、破壊的変更チェッカ、知識グラフ、型検索、IDE ホバーのすべてにおいて、関数が `pure def`・通常 `def`・`io def` のどのエフェクト階層に属するかを欠落なく提示し、エフェクト階層の変更による呼び出し側コンパイルエラーを公開前に `api-diff` で検知できるようにする。

## 着手条件と停止条件

### 着手条件

- [A64](A64-direct-style-io-def-and-io-effect-boundaries.md) が完了していること、および D1 が承認されていること。
- [PW30](../../_perfs/_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) の [E39](E39-api-diff-effective-ownership-contracts.md) が `src/api_diff.rs` を編集するため、`E39` マージ後にリベースまたは連続着手する。

### 停止条件

- `vsc` の単体テスト（キーワード／モジュール整合テスト `npm run test:unit`）で `io` が予約語リストへ誤登録され、識別子としての `io` のハイライトが崩れた場合（`pure` と同じく `def` / `fn` / `(` の直前のみにマッチさせる）。

## 現状

`docgen.rs`・`api_diff.rs`・`kg_capture.rs`・`find.rs`・`lsp.rs`・`vsc/syntaxes/tsuzuri.tmLanguage.json` は `pure def` / `pure (...)` と通常 `def` の 2 値のみを扱っており、`FnPurity::Io` の表示および互換性比較規則が存在しない。

## 変えてはいけない意味

- `io def` / `io (...)` を含まない既存パッケージに対する `doc`・`api-diff`・`kg export`・`find` の JSON スキーマ必須キーおよび出力文字列を変えない。

## 仕様

1. **`tsuzuri doc` と `tsuzuri lsp`**:
   - 関数宣言ヘッダおよびホバー表示で `io def name :: ...`（型クラスインスタンスは `io fn`）および関数型 `io (A -> B)` を出力する。
2. **`tsuzuri api-diff` の互換性マトリクス（D1）**:
   - A64 の単方向弱め規則 `Pure <: Normal <: Io`（呼び出し制約の強さは逆順：公開関数が `Pure` であるほど呼び出し元が多く、`Io` であるほど呼べる場所が制限される）に従い、公開関数の宣言エフェクト変更を次のように判定する：
     - **非互換（`breaking: true`）**: `pure def` → `def`、`pure def` → `io def`、`def` → `io def`（従来 `pure def` や通常 `def` から呼べていた呼び出し元が `E1029` で壊れるため）。また公開高階関数のコールバック引数型における `io (A -> B)` → `(A -> B)` → `pure (A -> B)` への厳格化も非互換とする。
     - **互換（`breaking: false`）**: `io def` → `def`、`io def` → `pure def`、`def` → `pure def`（既存のすべての呼び出し元および関数値渡し先で引き続きそのまま動作するため）。コールバック引数型の `(A -> B)` → `io (A -> B)` への緩和も互換とする。
3. **`tsuzuri kg` と `tsuzuri find` と `tsuzuri guide`**:
   - `kg_capture.rs` の関数ノード属性／表示シグネチャに `io def` を反映する。
   - `tsuzuri find --result` / `--takes` で `io (...)` を含む型クエリと `Pure <: Normal <: Io` を考慮した候補検索に対応する。
   - `tsuzuri guide` の組み込みガイドテキストに `io def` の要点と `pure def` / `IO { ... }` との使い分けを追記する。
4. **VS Code 拡張（`vsc/`）**:
   - `tsuzuri.tmLanguage.json` で `pure\s+def` と同じ文脈パターンとして `\bio(?=\s+(?:def|fn)\b|\s*\()` を修飾キーワードとしてハイライトし、通常の変数名 `io` は一般識別子のままとする。

## 実装手順

1. **変更**: `src/docgen.rs`、`src/api_diff.rs`、`src/kg_capture.rs`、`src/find.rs`、`src/lsp.rs`、`src/guide.rs`
   - **内容**: `FnPurity::Io` のフォーマット出力、`api-diff` でのエフェクト昇格／降格の `breaking` 判定、`kg`・`find`・`lsp`・`guide` の対応を実装する。
   - **確認**: `cargo nextest run --locked --test api_diff`、`cargo nextest run --locked --test docs`、`cargo nextest run --locked --test kg`、`cargo nextest run --locked --test lsp` を実行する。
2. **変更**: `vsc/syntaxes/tsuzuri.tmLanguage.json`（および `vsc/` の単体テスト）
   - **内容**: `io def` / `io fn` / `io (...)` の文脈ハイライトルールとテストケースを追加する。
   - **確認**: `(cd vsc && npm run check-types && npm run lint && npm run test:unit)` を実行する。

## テスト計画

- `api-diff` で `def` → `io def` が `breaking`（終了コード 1）、`io def` → `def` および `io def` → `pure def` が互換変更（終了コード 0）になること、コールバック引数の反変方向も正しく判定されることをテストする。
- `doc`・LSP ホバー・`kg show`・`find` で `io def` と `io (string -> Result<i64, Os.Error>)` が欠落なく表示・検索されることをテストする。
- VS Code 文法テストで `io def load` の `io` がキーワードスコープになり、`let io = 1` の `io` が変数スコープのままであることを検証する。

## ドキュメント

- `docs/stability.md`（「公開 API の差分」の互換／非互換変更一覧に `pure def` / `def` / `io def` の遷移規則を追加）および `docs/language/01-overview-and-declarations.md` を更新する。

## 決定事項

- **D1（承認済み）**: `tsuzuri api-diff` で公開関数のエフェクト範囲拡大（`pure def` → `def` → `io def`）を非互換（`breaking: true`）、縮小（`io def` → `def` → `pure def`）を互換（`breaking: false`）と判定する。

## 受け入れ条件

- [x] `doc`・`api-diff`・`kg`・`find`・`lsp`・`guide`・`vsc` の全テストが通過する。
- [x] 合成ホットスポットを除く全静的分析・書式・lint チェックが警告 0 件で通過する（統合ブランチでの最終 `check-pr-ready.mjs` はバッチトレイン合流時に実施）。

## 実装と検証（2026-12-29）

- **実装内容**:
  - `src/docgen.rs`: `TypeExprKind::Pure` / `TypeExprKind::Io` の関数型フォーマットで二重括弧を除去し、`io (A -> B)`・`pure (A -> B)` を出力。
  - `src/semantic.rs`・`src/semantic_api.rs`・`src/lsp.rs`: `io def`・`io fn`（型クラスインスタンス実装）・`io (A -> B)` のホバー表示、LSP 補完への文脈キーワード `io` 追加（予約語リストへは未追加のため識別子・リネームを維持）、`ResolvedApi::purity_obligations` の分離。
  - `src/api_diff.rs`: 3 段階エフェクト（`Pure <: Normal <: Io`）および変性対応の関数型比較（コールバック引数の反変・戻り値関数型の共変・`io def` 段階境界・`--effective` モードの純粋性証明義務緩和）を実装。
  - `src/kg_capture.rs`・`src/kg/model.rs`・`src/kg/store.rs`・`src/kg/query.rs`・`src/kg/brief.rs`・`src/kg/impact.rs`: `io` 属性を非 `io` ノードの JSON を変えずに追加（`io == true` のみ出力）、`kg show`・brief・`kg impact` へ反映。
  - `src/kg/find.rs`: `io (...)` / `pure (...)` 関数型クエリと `Pure <: Normal <: Io` 変性検索（全体型・`--takes`・`--result`）を実装。
  - `guide/language.md`: `io def`・`pure def`・`IO { ... }` の使い分けを追記（8,445 文字、上限 8,500 文字以内）。
  - `vsc/syntaxes/tsuzuri.tmLanguage.json`・`vsc/src/editor.ts`・`vsc/src/test/grammar.test.ts`: `io def` / `io fn` / `io (... -> ...)` の文脈ハイライトと単体テストを追加。
  - `docs/stability.md`・`docs/language/01-overview-and-declarations.md`: `pure def` / `def` / `io def` の互換性マトリクスとツール対応を追記。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 警告 0 件で通過
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib -E 'test(kg::find) | test(kg::impact) | test(api_diff)'`: 32 passed, 0 failed
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_tooling -E 'test(api_diff) | test(docs) | test(kg) | test(lsp) | test(find) | test(guide)'`: 384 passed, 0 failed
  - `(cd vsc && npm run check-types && npm run lint && npm run test:unit)`: 51 passed, 0 failed
