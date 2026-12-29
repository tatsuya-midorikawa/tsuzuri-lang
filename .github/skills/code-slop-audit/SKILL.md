---
name: code-slop-audit
description: "Audit Tsuzuri compiler (Rust), standard library (Tsuzuri), VS Code extension (TypeScript), and scripts/benchmarks (JavaScript) for AI Slop code patterns — hallucinated identifiers, stringly-typed enum/IR/JSON hacks, extract-without-replacing clones, manual state-copy drift, hot-path recomputation, no-op round-trips, warning-suppression crutches, broken comment splices, and customization mirror drift. Use when asked to check, audit, review, or clean up AI Slop code, before opening a pull request, or after a multi-file refactoring wave."
argument-hint: "[--diff [BASE]] [--strict] [--json] [report-only | fix]"
---

# Tsuzuri AI Slop コード監査・改善スキル

コンパイラ（`src/`・`crates/`）、標準ライブラリ（`std/`）、VS Code 拡張（`vsc/`）、およびスクリプト・ベンチマーク（`scripts/`・`benchmarks/`）を対象に、AI が混入させやすい低品質コード（AI Slop）を機械スキャンと差分精査の 2 段階で検出し、根拠付きで報告または修正する。

## 実行モードと基本原則

- **モード判定**:
  - `report-only`: 利用者が「監査」「チェック」「確認」「レビュー」のみを求めた場合、または `report-only` を指定した場合は、検出箇所（ファイルパス・行番号・問題点・修正方針）の報告のみで完了し、ファイルを書き換えない。
  - `fix`: 利用者が「改善」「修正」「リファクタリング」まで求めた場合（または `fix` 指定時）は、検出した問題を修正し、対象領域のテストで動作を検証する。
- **仕様と公開 API の維持**: 数値演算の境界動作・評価順序・所有権・借用・`std/` の引数順序（`tests/std_argument_order.rs`）・標準ライブラリ名台帳（`tests/std_name_ledger.rs`）・生成コードの決定論性を変更しない。
- **予防ルールとの連携**: 日常のコード生成時の禁止事項は [no-ai-slop.instructions.md](../../../.github/instructions/no-ai-slop.instructions.md)（Antigravity は [no-ai-slop.md](../../../.agents/rules/no-ai-slop.md)、Claude Code は [no-ai-slop.md](../../../.claude/rules/no-ai-slop.md)）で定義されている。本スキルはその遵守状況を検証する。

---

## Step 1. 自動スキャナの実行

リポジトリルートから同梱の読み取り専用スキャナ [audit-slop.mjs](./scripts/audit-slop.mjs) を実行する。

```sh
# 現在のブランチが origin/main から変更したファイルとカスタム設定ミラーを検査し、違反があれば終了コード 1 を返す
node .claude/skills/code-slop-audit/scripts/audit-slop.mjs --diff origin/main --strict

# リポジトリ全体を検査して JSON で取得する
node .claude/skills/code-slop-audit/scripts/audit-slop.mjs --json
```

スキャナ自身の単体テストは次のコマンドで検証する。

```sh
node --test .claude/skills/code-slop-audit/scripts/audit-slop.test.mjs
```

---

## Step 2. 決定論的違反と構造ホットスポットの判定

`audit-slop.mjs` は、必ず 0 件に保つ機械的違反（`violations`）と、変更時に目視で共通化・平坦化の要否を判断する監視項目（`watches`）を出力する。

### 機械的違反一覧

| 違反 ID | 検査対象 | 検出内容 | 修正方針 |
| --- | --- | --- | --- |
| `crlf_line_endings` | 全ソース・設定ファイル | CRLF（`\r\n`）改行の混入 | LF（`\n`）へ統一する |
| `customization_mirror_drift` | `.agents/`・`.github/`・`.claude/` | Custom Instructions / Skills ミラー間の不一致・欠落 | 3 系統のミラーをバイト単位で一致させる |
| `stringly_builtin_dispatch` | `src/`・`crates/`（非テスト） | `Builtin` に対する `.name().starts_with(...)` 等の文字列分岐 | `Builtin` の網羅的メソッドまたは `match` / `matches!` に置換する |
| `hallucinated_tz_type_name` | `src/`・`crates/` | 存在しない Tsuzuri 型名リテラル（`"u8char"` 等）の参照 | `crate::numeric::primitive` 等の単一定義を呼び出す |
| `double_map_lookup` | `src/`・`crates/`（非テスト） | `map.contains_key(k)` 直後の `map[k]` / `map.get(k)` 二重検索 | `if let Some(v) = map.get(k)` または `entry` API に一本化する |
| `tz_noop_roundtrip` | `std/`（結合生成物を除く） | `Vec.to_array (Vec.of_array ...)`・`Maybe.get x \|> Maybe.Some` 等の往復変換 | 不要な中間変換を除去する |
| `tz_zero_arg_space_unit` | `std/`（結合生成物を除く） | 0 引数定義に対する F# 風の `Vec.empty ()`・`Default.default ()` 呼び出し（`E1006`） | 空白なしの `Vec.empty()`・`Default.default()` に修正する |
| `ts_unsafe_double_cast` | `vsc/src/`（非テスト） | `as unknown as T` による型検査バイパス | 全必須フィールドを検証する型ガード関数を定義する |
| `duplicate_benchmark_median` | `benchmarks/` | `metrics.mjs` 以外での `function median(` 再定義 | `benchmarks/metrics.mjs` の `median` を import する |
| `cheerleader_comment` | 全ソースコード | `// Zero-edit exact match!` 等の感嘆符付き実況・会話調コメント | 削除するか、不変条件の事実のみを記述する |
| `std_doc_syntax_drift` | `scripts/gen-docs.mjs` | `std/` 関数抽出での `io def` や先頭 `@属性` 行の取りこぼし | 最新の関数修飾子・属性構文と一致させる |

### 構造ホットスポット監視項目

- `intra_file_exact_clone`: 同一ファイル内で非テストの実コード 28 行以上が完全一致して重複している箇所。ヘルパ抽出後の元コード消し忘れ、または同一 `impl` 内の重複メソッドがないか確認する。
- `std_hover_internal_citation`: `std/` の公開 `///` ドキュメントコメント内に内部チケット番号・決定番号（`PR89`・`D-66` 等）が含まれている箇所。新規追加分であれば通常の `//` 実装コメントへ移す。
- `loop_regexp_or_readfile`: `scripts/` や `vsc/src/` のループ直下で `new RegExp(` または `readFileSync(` を呼んでいる箇所。ループ外への巻き上げやキャッシュ化を検討する。

---

## Step 3. 機械スキャンでは判定できない意味的 AI Slop の精査

自動スキャナを通過した後、変更差分（`git diff origin/main`）または対象モジュールを読み、正規表現だけでは判定できない次の 6 項目を精査する。

1. **既存の単一定義の無視と識別子の捏造**:
   - `crate::numeric::primitive`・`Builtin`・`Checksum.crc32`・`Bytes.find`・`Array.blit` など既存の関数や型判定があるのに、手書きの文字列配列やスカラループを再実装していないか確認する。
   - Tsuzuri の型パラメータ構文（`<'a>`・`<const N: i64>`）を Rust 風の `<T>` と取り違えていないか確認する。
2. **構造化データへの文字列スライス・部分置換ハック**:
   - LLVM IR の SSA レジスタ名を `.replace("%1", "%begin")` のような部分文字列置換で書き換えて `%10` を壊していないか確認する。
   - Tsuzuri のシグネチャや JSONL レコードを、ダミー文字列連結や `line.contains(...)` で場当たり的に処理していないか確認する。
3. **共通化後の残骸と手動フィールド同期漏れ**:
   - 新しい経路向けにヘルパ関数を切り出した際、既存経路の 30〜100 行のインライン実装を置換し忘れていないか確認する。
   - パーサのチェックポイント保存や状態スナップショットで、構造体フィールドを個別に列挙して新規フィールドのコピー漏れを起こしていないか確認する（`let Self { ... } = self;` で網羅分解させる）。
4. **ホットパスでの全体再計算・不要なクローン・移行後の 1 行ラッパ**:
   - 組み込み関数 1 個ごとや要素 1 個ごとにモジュール全体の解析・固定ストライド配列確保・UTF-8 多重変換・100 MB バッファコピーを実行していないか確認する。
   - API 移行後に別関数をそのまま呼ぶだけの 1 行ラッパ関数（旧 `*_with` 等）が呼び出し元ゼロまたは内部専用なのに残っていないか確認する。
5. **深いネスト・警告隠し・到達不能ガード**:
   - 単一ケース `match` の多段ピラミッドやエラーフラグ引き回しループになっていないか確認し、早期 `return` とタプルパターンで平坦化する。
   - `let _ = expr` や `void key;` で必要な戻り値（型パラメータ等）や I/O エラーを捨てて警告だけ消していないか、また直前の条件分岐で到達不能な重複ガードを足していないか確認する。
6. **編集継ぎ目の破損コメントと取り残されたドキュメントコメント**:
   - 部分編集によって文の前後が噛み合わなくなった `///` コメント、関数挿入で別の関数の上に取り残されたドキュメントコメント、削除した処理を残っていると説明する古いコメントがないか確認する。

---

## Step 4. 修正後の検証とミラー同期

1. コードを修正した場合は、`AGENTS.md` の検証ティアに従い、`node scripts/slot.mjs --` 経由で `cargo fmt --all -- --check`・`cargo clippy`・変更領域の単体テストおよび統合テストを実行する。
2. `.claude/`・`.agents/`・`.github/` 配下の Custom Instructions または Skills を更新した場合は、3 系統へ同一内容を反映し、`audit-slop.mjs --strict` で `customization_mirror_drift` が 0 件であることを確認する。
3. PR 作成前の最終確認として `node scripts/check-pr-ready.mjs` を実行する。
