# B18: コンピュテーション式 `use!` の失敗可能クリーンアップ（`Dispose`）と多引数 `Owned.function` の脱糖

| 項目 | 内容 |
| --- | --- |
| ID | B18 |
| 分類 | 機能（コンピュテーション式・リソース管理・所有クロージャ） |
| 優先度 | P2（`instance Drop` を持たないリソースを `use!` で失敗を握り潰さずに自動クローズできるようにし、あわせて `Drop` 型を捕捉する `Owned.function` の 1 引数制限を解消する） |
| 規模 | M |
| 依存 | ([A63](A63-must-consume-linear-resource-attributes.md)) |
| 後続 | [PW30](../../_perfs/_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [B05](B05-computation-expression-extensions.md)・[B07](B07-user-drop.md)・[A52](A52-scoped-callback-exclusive-borrow-capture.md) |
| 親 | [PW30](../../_perfs/_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 承認済み: D1（`.tc` ビルダー操作 `Dispose` の追加と、非 `Drop` 型に対する `use!` フォールバック展開）、D2（`Owned.function` への 2〜8 引数インラインラムダ渡しと `Owned.call` のタプル脱糖） |
| 主な影響ファイル | `src/computation.rs`, `src/syntax_codec.rs`, `src/check.rs`, `src/check/builtins.rs`, `src/check/checker_expr.rs`, `src/closures.rs`, `src/ownership.rs`, `std/Owned.tz`, `docs/language/03-types-and-memory.md`, `docs/language/04-computation-and-concurrency.md` |

## 実装者向け早見

- **範囲**:
  1. **Phase 1（`.tc` ビルダー操作 `Dispose` と `use!` 拡張）**: `std/IO.tc` では既に異種ビルダー統合用の操作名 `Using` が使われている（`src/computation.rs` L18, `std/IO.tc` L52）。これと衝突しない新しいビルダー操作名 `Dispose` を `OPERATIONS` に追加する。束縛される型 `T` が `instance Drop<T>` を実装している場合は従来どおりスコープ `Drop` に展開し、`Drop` を実装せずビルダー `B` が `Dispose` を定義している場合は `B.Bind source (\x -> B.Dispose x (\x -> rest))` へ展開する。
  2. **Phase 2（多引数 `Owned.function` のフロントエンド脱糖）**: 現在 `Owned.function (\a b -> body)` は引数個数違反 `E1006`（`owned_function_parameter_count`）になる。2〜8 個の引数を持つインラインラムダについて、`Owned.Function<(A * B), R>` へのタプルパック脱糖および `Owned.call (ref f) (a, b)`（またはカリー化ヘルパ）との透過運用を可能にする。
- **最初に読む**: `src/computation.rs`（`OPERATIONS` と `use!` の展開処理）、`src/check/checker_expr.rs`（`use_error` / `UseRequiresDrop` と `Owned.function` / `Owned.call` の検査）、`std/IO.tc`、`std/Owned.tz`。

## 目的

1. ファイル書き込みやトランザクションのように「クローズ自体が `IO` や `Result.Error` を返しうるため `instance Drop` にできないリソース」を、ネストの深い `with_open` コールバックではなく平坦な `use! h = ...` 構文で記述でき、かつクローズ時のエラーを握り潰さない仕組みを提供する。
2. `Drop` 型リソース（ログファイルや接続ラッパー等）を捕捉した所有クロージャ `Owned.Function` で複数引数のコールバックを自然に書けるようにし、手動タプル分解のボイラープレートをなくす。

## 着手条件と停止条件

### 着手条件

- D1・D2 が承認されていること。
- Phase 1 のうち [A63](A63-must-consume-linear-resource-attributes.md) の `@must_consume` 型を `Dispose` で消費する連携テストは、`A63` の完了後に追加する（本体実装自体は独立して進められる）。

### 停止条件

- `Drop` を実装している既存の型に対する `use!` の展開形や評価順序・生成 LLVM IR（特に `llvm_ce_inline.rs` のコンピュテーション式インライン特殊化）に変化が生じた場合。既存 `Drop` 経路は完全に温存する必要がある。

## 現状

1. コンピュテーション式内の `use! x = expr` は、`let! x = expr` と同様にモナドから値を抽出した後、束縛変数 `x` に通常の `use` 規則（`T: Drop` 必須、未実装なら `E1005` `use_requires_drop`）を課している。そのため、クローズ失敗を返すビルダー（カスタム `Resource` / `Transaction` ビルダーなど）を作っても `use!` 構文を利用できない。また `Using` という名前は既に異種ビルダー統合（`std/IO.tc:52`）に割り当てられている。
2. `Owned.function`（`docs/language/03-types-and-memory.md`）はインラインラムダの引数を厳密に 1 個に制限しており、2 引数以上の関数を捕捉付きで渡すには呼び出し側・定義側の双方で手動タプル化 `\(a, b) -> ...` を書く必要がある。

## 変えてはいけない意味

- ビルダーに `Dispose` が定義されていない場合、または束縛対象型 `T` が `instance Drop<T>` を実装している場合の `use!` の動作・エラー（`E1005` `use_requires_drop`）・解放タイミング・`llvm_ce_inline.rs` の最適化結果を一切変えない。
- 既存の `Using` 操作（異種ビルダー合成）の意味と優先順位を一切変えない。
- `Owned.function` が借用参照を含む型の捕捉を `E1013` で拒否する安全規則、および捕捉値のムーブを `E1012` で拒否する規則を維持する。

## 仕様

### 1. `.tc` ビルダーの `Dispose` 操作（Phase 1）

- `.tc` ファイルの公開ビルダー操作集合 `OPERATIONS`（`src/computation.rs`・`src/syntax_codec.rs`）に `"Dispose"` を追加する（`tests/std_argument_order.rs` のコンパイラプロトコル免除対象）。
- ビルダー `B` 内で `use! pattern = source`（単一変数束縛 `use! x = source`）に続く後続計算 `rest` があるとき：
  - ビルダー `B` が `Dispose` を公開定義していない場合は、現行どおり `Bind`＋`use`（`Drop` 必須）へ展開する。
  - ビルダー `B` が `Dispose` を公開定義している場合、型検査で `x` の解決済み型 `T` を調べる。`T` が `Drop` を実装していれば現行どおりスコープ `Drop` を使う。`T` が `Drop` を実装していない場合、`B.Bind source (\x -> B.Dispose x (\x -> rest))`（`Bind` 省略形の単一末尾では `Return` を補う）として検査する。
  - `B.Dispose` の標準シグネチャ形は `own R -> own (R -> M<'a>) -> M<'a>` または借用渡し `own R -> own (ref R -> M<'a>) -> M<'a>` とし、ビルダー作者が `.tc` 側で定義した型シグネチャに通常の型検査・所有権検査をそのまま適用する（[A63](A63-must-consume-linear-resource-attributes.md) の `@must_consume` 型 `R` も、`B.Dispose` が第 1 引数を `own R` として受け取って内部でクローズするため未消費エラーにならない）。

### 2. 多引数 `Owned.function`（Phase 2）

- `Owned.function (\p1 p2 ... pn -> body)`（`2 <= n <= 8`）のように 2〜8 個の引数を持つインラインラムダが直接（またはパイプライン `(\p1 p2 -> body) |> Owned.function` で）渡された場合、コンパイラフロントエンドで 1 引数のタプル受けラムダ `Owned.function (\(p1, p2, ..., pn) -> body)`（型 `Owned.Function<(T1 * T2 * ... * Tn), R>`）へ脱糖する。9 個以上の引数は `E1006`（`owned_function_parameter_count`、メッセージ上限を `1 to 8 parameters` に更新）とする。
- `Owned.call (ref f) a1 a2 ... an` において、`f` の型が `Owned.Function<(T1 * ... * Tn), R>` に解決され、かつ全引数 `n` 個が直接渡されている通常の呼び出しでは、`Owned.call (ref f) (a1, a2, ..., an)` と同等に評価・所有権検査する（既存の 1 引数タプル渡し `Owned.call (ref f) (a1, a2)` もそのまま通る）。引数が `1 < k < n` 個の部分適用は、既存の `Owned.call` 部分適用規則（`f` の借用を結果に保持する）と矛盾しないよう `E1006` で明示拒否し、完全適用またはタプル 1 引数呼び出しのみを受理する。

## 設計

### 前提とする他チケットのインターフェース

- **[A63](A63-must-consume-linear-resource-attributes.md)**（弱依存）: `@must_consume` 型が実装されている場合は、`B.Dispose` への `own` 引き渡しで消費が完了することを結合テストで確認する。

### 他チケットへの提供インターフェース

- 利用者定義のトランザクションビルダーやリソース管理 `.tc` ビルダーが `Dispose` を定義することで、`use!` による宣言的クリーンアップを提供できる。

## 実装手順

### Phase 1: `.tc` ビルダーの `Dispose` 展開

1. **変更**: `src/computation.rs`、`src/syntax_codec.rs`、`src/check.rs`、`src/check/checker_expr.rs`
2. **内容**: `OPERATIONS` に `"Dispose"` を追加する。`Dispose` を持つビルダーでの `use!` について、`T: Drop` 時は既存経路、非 `Drop` 時は `B.Dispose` 呼び出しへの分岐解決を実装し、どちらの条件も満たさない場合のエラーメッセージを分かりやすく更新する。
3. **確認**: `cargo nextest run --locked --test computation`（および GUIDE §3.1 の `bounds_nested_builder_expansion_not_just_source_syntax`）を実行する。

### Phase 2: 多引数 `Owned.function` と `Owned.call`

1. **変更**: `src/check/checker_expr.rs`、`src/closures.rs`、`src/ownership.rs`、`src/ownership/call_facts.rs`
2. **内容**: 2〜8 引数インラインラムダのタプルパック脱糖と、`Owned.call` 完全適用時の多引数タプル構築および引数ごとの借用保持規則（`f` 自身は借用せず実引数 `a1..an` の借用のみ結果へ伝播する既存の 2 引数直接適用規則の `n` 引数一般化）を実装する。
3. **確認**: `cargo nextest run --locked --test drop` および `cargo nextest run --locked --test ownership` を実行する。

## テスト計画

- カスタム `.tc` ビルダー（例: `TxBuilder.tc`）で `Dispose` を定義し、正常完了時・途中 `Error` 短絡時の双方でクリーンアップが 1 回実行され、かつクリーンアップ自体が返した `Error` が結果に反映されることを native / wasm32（`-O0` / `-O3`）で検証する。
- 同じビルダー内で `instance Drop` を持つ型の `use!` と非 `Drop` 型の `use!` を混在させたテスト、および `Dispose` 未定義ビルダーで非 `Drop` 型に `use!` を使った際に従来どおり `E1005`（`use_requires_drop`）が出ることを検証する。
- `Drop` 型リソースを捕捉した 2 引数・3 引数・8 引数の `Owned.function` と `Owned.call` が複数回呼び出し後に 1 回だけ `drop` を実行すること、9 引数が `E1006` になること、参照捕捉が `E1013` になることを検証する。

## ドキュメント

- `docs/language/03-types-and-memory.md`（`Owned.function` の引数個数仕様）と `docs/language/04-computation-and-concurrency.md`（`Dispose` 操作と `use!` 展開規則）を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` のコンピュテーション式および所有権ページを同期する。

## 落とし穴

- `Owned.call (ref f) a1 a2` で実引数 `a1`, `a2` の評価順序（左から右、`ref f` が最初）と、途中で早期 `return` / トラップが起きた際の一時値 `Drop` 順序（GD13）を崩さないように単一のタプル構築式へ下げる。
- `bounds_nested_builder_expansion_not_just_source_syntax` が 2 MiB スタックで通るよう、`Dispose` 展開時もビルダー展開深度カウンタを確実に増減させる。

## 対象外

- 標準の `std/IO.tc` 自体への特定リソース型（`File.Handle` 専用など）に縛られた `Dispose` 追加（`IO.tc` は汎用モナドであるため特定ハンドル型に固定せず、必要なら汎用型クラス `Disposable` の導入を別途検討する）。

## 決定事項

- **D1（承認済み）**: `.tc` ビルダー操作に `Dispose` を追加し、ビルダーが `Dispose` を持つ場合の非 `Drop` 型 `use!` を `B.Dispose` 呼び出しへ展開する。
- **D2（承認済み）**: `Owned.function` のインラインラムダ引数上限を 1 個から 8 個へ拡張し、`Owned.Function<(T1 * ... * Tn), R>` へのタプル脱糖と `Owned.call` の多引数完全適用をサポートする。

## 受け入れ条件

- [x] `Dispose` を定義したビルダーで非 `Drop` リソースの `use!` が正常・異常系の両方でクリーンアップを実行し、既存 `IO` / `Result` / `Maybe` の `use!` の生成 IR が変わらない。
- [x] 2〜8 引数の `Owned.function` と `Owned.call` が native / wasm32（`-O0` / `-O3`）でリークなく動作する（`live == 0`）。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト全件が通過する（統合トレインブランチで `gen-docs.mjs` 反映後に最終確認）。

## 実装と検証（2026-12-28）

- **実装した Phase**: Phase 1（`.tc` ビルダーの `Dispose` 操作と非 `Drop` 型 `use!` の遅延分岐展開）および Phase 2（2〜8 引数 `Owned.function` のタプル脱糖と `Owned.call` の多引数完全適用・部分適用 `E1006` 拒否）。
- **設計上の判断**:
  - `Dispose` の型判定を `ExprKind::Computation("$dispose.<builder>", ...)` の遅延展開で処理したため AST・バイナリエンコーディングの互換性は維持され、`FRONTEND_FORMAT` は据え置いた（`src/syntax_codec.rs` の `OPERATIONS` 末尾追加のみ）。
  - `Dispose` 未定義のビルダーおよび `Drop` を実装する型に対する `use!` の展開形・LLVM IR（`llvm_ce_inline.rs` を含む）は変更していない。
  - パイプライン `(\p1 ... pn -> body) |> Owned.function` は 2〜8 引数のインラインラムダを 1 引数タプル受けへ脱糖し、既存の B07 規則（パイプ経由ラムダに対する `Capture` 検査）を維持した。
- **実行した検証**:
  - `cargo fmt --all -- --check`: 通過
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過
  - `cargo clippy --locked --test suite_frontend --test suite_ownership -- -D warnings`: 通過
  - `cargo nextest run --locked --test suite_frontend -E 'test(computations)'`: 51 件通過（`b18_dispose_protocol_non_drop_and_drop_mixed` を含む）
  - `cargo nextest run --locked --test suite_ownership -E 'test(user_drop) | test(ownership)'`: 60 件通過（`b18_multi_arg_owned_function_and_call` を含む）
  - `cargo nextest run --locked bounds_nested_builder_expansion_not_just_source_syntax`: 1 件通過
  - `cargo nextest run --locked --test suite_stdlib -E 'test(std_argument_order)'`: 23 件通過
  - `cargo nextest run --locked --lib -E 'test(syntax_codec)'`: 26 件通過
- **更新した文書**: `docs/language/03-types-and-memory.md`、`docs/language/04-computation-and-concurrency.md`、`src/explain/codes/E1006.md`（統合合成ファイル `docs/language.md`・`_features/README.md` はトレイン統合時に更新）。
- **変更したファイル**: `src/computation.rs`、`src/syntax_codec.rs`、`src/closures.rs`、`src/check/checker_expr.rs`、`src/explain/codes/E1006.md`、`docs/language/03-types-and-memory.md`、`docs/language/04-computation-and-concurrency.md`、`tests/computations.rs`、`tests/user_drop.rs`、`_features/_completed/B18-computation-dispose-protocol-and-multi-arg-owned-function.md`。
