# A64: `pure def` と対称な直接実行 `io def` 宣言・`io (...)` 関数型・呼び出し境界検査の導入

| 項目 | 内容 |
| --- | --- |
| ID | A64 |
| 分類 | 機能（関数宣言・型とエフェクト検査・コンピュテーション式期待型伝播） |
| 優先度 | P1（遅延クロージャ `IO<T>` のサンク確保・借用制約・`IO<Result<T, E>>` の 2 層ネストを解消しつつ、関数シグネチャ上で外部入出力の有無を静的に可視化・強制する） |
| 規模 | L |
| 依存 | ([A63](A63-must-consume-linear-resource-attributes.md)) |
| 後続 | [E40](E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md), [E41](E41-tooling-doc-api-diff-kg-lsp-for-io-def.md), [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 関連 | [A19](A19-pure-functions.md)・[A20](A20-effect-attributes.md)・[E15](E15-capabilities-and-audit.md)・[GD38](GD38-implicit-ce-control-only-bind-and-return-bang.md) |
| 親 | [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 状態 | done |
| 起票 | 2026-12-29（Rust・Blood・Tsuzuri のエラーハンドリング比較および `IO<Result<T, E>>` サンクコスト監査から起票） |
| 承認 | 承認済み: D1（文脈修飾子 `io def` / `io fn` と関数型 `io (...)` の構文および 3 段階関数エフェクト階層 `pure <: 通常 <: io`）、D2（`io def` の厳格な呼び出し許可境界と通常 `def` からの呼び出し拒否 `E1029`）、D3（暗黙 `std::Result` / `std::Maybe` 本体における外側期待エラー型の伝播統一） |
| 主な影響ファイル | `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/formatter.rs`, `src/check.rs`, `src/check/checker_expr.rs`, `src/computation.rs`, `src/effects.rs`, `src/polymorph.rs`, `src/polymorph/classes.rs`, `src/llvm/emitter_expr.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `docs/language/01-overview-and-declarations.md`, `docs/language/02-io-trap-debug-test.md`, `docs/language/04-computation-and-concurrency.md` |

## 実装者向け早見

- **範囲**:
  1. **Phase 1（構文・型表現・直接呼び出しコード生成）**: `pure def`（`Function.is_pure` / `TypeExprKind::Pure`）と完全に対称な文脈キーワード `io def`（相互再帰 `and`・型クラス `io def`・`instance` の `io fn`・`@cpu` 各版を含む）と関数型 `io (A -> B)`（`TypeExprKind::Io`）を追加する。新しい予約語は追加しない（`let io = 1` 等の識別子はそのまま有効）。実行時表現と ABI は通常の `def`（`A -> B`）と 1 ビット単位で同一とし、`IO<B>` クロージャレコードは一切生成しない。
  2. **Phase 2（呼び出し境界検査と関数型の弱め規則）**: `io def` および `io (...)` 関数値の呼び出しを、`io def` 本体・`io (...)` ラムダ本体・エントリポイント（`def main` / トップレベル）・`tzroutine { ... }`・明示遅延ブロック `IO { ... }`・`test`・`bench` の内部でのみ許可し、`pure def` および通常の `def` からの直接呼び出しを `E1029` で拒否する。関数値の変換は `pure (A -> B) -> (A -> B) -> io (A -> B)` の単方向のみ許可する。
  3. **Phase 3（`io def` 本体のコンピュテーション式と暗黙 `Result` / `Maybe` 期待型伝播）**: `io def` 本体では既存の遅延 `IO<T>` アクションも `do!` / `let!` で直接実行でき、かつ関数の戻り値が `Result<T, E>`（または `Maybe<T>`）である暗黙ビルダー本体では、明示 `Result { ... }` と同じゼロクロージャ直接展開および外側の期待エラー型 `E`（匿名共用体 `(E1 | E2)` を含む）の伝播を行う。
- **最初に読む**: `src/parser.rs`（`pure` の関数宣言・関数型パース L4623 付近）、`src/check.rs`・`src/effects.rs`（`pure def` の段階別エフェクト検査）、`src/computation.rs`・`src/check/checker_expr.rs`（直接実行 `IO` と明示／暗黙 `Result` の展開差）。

## 目的

1. `def load :: own string -> IO<Result<Config, (Os.Error | Json.Error)>>` のような `IO<Result<...>>` 2 層ネストを `io def load :: string -> Result<Config, (Os.Error | Json.Error)>` の 1 層へ簡素化する。
2. サンク `{ work: unit -> R }` のヒープ環境確保と間接呼び出しを構造上ゼロにし、`io def` で共有借用 `ref T`・排他借用 `ref mut T`・`Drop` 型（`ref Context`）・`@no_alloc` 属性をすべて制限なく使えるようにする。
3. 未実行のファーストクラス遅延アクションが必要な箇所だけを明示 `IO { ... }` に分離し、「遅延を必要とする箇所だけがクロージャ確保コストを払う」ゼロコスト原則を徹底する。

## 着手条件と停止条件

### 着手条件

- D1〜D3 が承認されていること。
- [PW30](../../_perfs/_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) の [A63](A63-must-consume-linear-resource-attributes.md) が先にマージされている場合は `src/syntax_codec.rs` の `FRONTEND_FORMAT` をその次番号へインクリメントする。

### 停止条件

- `io def` を使用しない既存のモジュールで型検査結果・生成 LLVM IR・特殊化消費数が 1 つでも変化した場合。
- `Parser::type_primary` のスタックフレームが増大し、2 MiB スタックのネスト上限テスト（`bounds_recursive_and_flat_expression_depth`）が失敗した場合（補助関数を `#[inline(never)]` で分離する）。

## 現状

1. 現行の標準 OS API（`File.read_all` 等）は外部入出力を型で表すために遅延クロージャ `record IO<'a> { work: unit -> 'a }` を返しており、① 16 B の `string` や複数引数を捕捉するたびにヒープ確保が発生する、② `ref mut` スライスや `Drop` 型（`Context`）を引数に取れない、③ 失敗可能なすべての操作が `IO<Result<T, E>>` の 2 層ネストになる、という 3 つの構造的負担がある。
2. 一方、`File.read_into`・`File.write_slice`・`Net.*_ctx`・`BufIo.*` はゼロ確保と借用のために `IO<...>` を外した通常の `def` として定義されており、シグネチャだけを見ると外部 I/O を行う関数かローカル計算関数かが区別できない状態になっている。
3. また、明示 `Result { let! buf = Result.map_err (\e -> e) raw; ... }` では関数戻り値の期待エラー型 `(Os.Error | Json.Error)` が各 `let!` 右辺へ伝播して匿名共用体注入が機能するのに対し、ビルダー名を省略した暗黙 `Result` 本体（`= \path -> let! buf = ...`）では `Result.Bind` の汎用解決を経由するため同じコードが `E1003` で拒否される不整合がある。

## 変えてはいけない意味

- `io` を予約語にしない。既存の変数名・フィールド名・引数名・モジュール内識別子としての `io` はすべて従来どおり受理する。
- `pure def` および `pure (...)` の既存の検査規則・段階境界規則・`memory(none)` 最適化条件を一切弱めない。
- `std/IO.tc` の `IO<'a>` 型および `IO { ... }` 明示コンピュテーション式の遅延評価セマンティクス（構築しただけでは実行されない性質）を維持する。
- `export def` / `extern def` の外部 C / WASM ABI 制約（`E1008`）を緩めない（`export io def` は通常の `export def` と同一の ABI 検査を受けたうえで I/O 実行境界となる）。

## 仕様

### 1. 構文とフォーマッタ（Phase 1）

- **関数宣言**: `[private] [export] io def [rec] name ...` および相互再帰 `and io name ...`（または先頭宣言の修飾継承規則を `pure def` と同一にする）、型クラス内の `io def method :: ...`、インスタンス内の `io fn method ...`を受理する。`pure` と `io` の同時指定は構文エラー `E0002`（`conflicting_function_effect_modifiers`）とする。
- **関数型**: `type_primary` において、`pure (...)` と同じ先読み条件（識別子 `"io"` の直後が `(`）で `io (A -> B)` を `TypeExprKind::Io` として解析する。`io` の対象が関数型でない場合（例: `io (i64)`）は `pure (i64)` と同じく型検査で拒否する。
- **多段階カリー化境界**: `pure def` と同じ段階規則に従う。`io def f :: A -> B -> C` は `A` と `B` の全引数が揃って本体を実行する段階が `io` エフェクトを持ち、部分適用 `f a` の返却型は `io (B -> C)` となる。ファクトリ段階自体は純粋で返るコールバックだけが `io` を持つ場合は `def make :: A -> io (B -> C)` と記述する。
- **`tsuzuri fmt`**: `io def`・`io fn`・`io (...)` を正規形としてそのまま整形出力する。

### 2. 3 段階の関数エフェクト階層と呼び出し境界（Phase 2）

- 関数型のエフェクト水準を **`Pure` < `Normal`（無修飾） < `Io`** の全順序とする。
  - 関数値・関数参照 `#f`・ラムダ・高階関数引数では、より強い純粋保証を持つ関数をより広い許容水準へ単方向に弱められる（`pure (A -> B)` は `A -> B` にも `io (A -> B)` にも渡せ、`A -> B` は `io (A -> B)` に渡せる）。
  - 逆向き（`io (A -> B)` を無修飾 `A -> B` や `pure (A -> B)` が期待される位置へ渡すこと）は `E1003` / `E1029` で拒否する。
- **直接呼び出しの許可境界**:
  - `io def` 関数、`io (...)` 型の関数値、および `extern def`（`@trusted pure` でない外部関数は従来互換を維持するか、`io` 水準との関係は下記参照）のうち、`io` 水準の呼び出しが許されるのは次のコンテキストのみとする：
    1. `io def` / `io fn` の宣言された実行段階の本体、および期待型または推論型が `io (...)` であるラムダ式の本体
    2. アプリケーションのエントリポイント（`def main` およびトップレベル式）
    3. `tzroutine { ... }` ブロックの本体（および `Routine.scope` / `Job.spawn` に渡すクロージャのうち呼び出し元が I/O 許可境界にあるもの）
    4. 明示的な遅延アクション構築ブロック `IO { ... }` の本体（**遅延サンク化境界**: `IO { load path }` と書くと `load path` はその場では実行されず、`IO` の遅延サンク内部に閉じ込められるため、外側の通常 `def` や `pure def` からも未実行 `IO<R>` 値を安全に構築して返せる！）
    5. `test "..." { ... }` および `bench "..." { ... }` の本体
  - 無修飾の通常 `def`（`main` を除く）や通常 `A -> B` ラムダから `io def` / `io (...)` を呼び出した場合は `E1029`（新 kind `io_call_requires_io_def`、メッセージ `"cannot call io function '<name>' from a non-io function; declare the caller as 'io def' or defer the call inside 'IO { ... }'"`）で拒否する。`pure def` からの呼び出しも `E1029` で拒否する。
  - `Tsuzuri.toml` の `[capabilities]`（`fs`・`net`・`env`・`process`・`random`・`stdio`・`time`・`ffi`・`gpu`）と `tsuzuri audit` は、既存の型付き IR コールグラフ解析のまま `io def` および `IO { ... }` 経由の到達先をすべて集計する。

### 3. コンピュテーション式との統合と暗黙 `Result` / `Maybe` 期待型伝播（Phase 3）

- **暗黙 `std::Result` / `std::Maybe` 本体の期待型伝播統一**:
  - 関数の戻り値型（`def`・`pure def`・`io def` 共通）が `std::Result<T, E>` または `std::Maybe<T>` に確定しているビルダー名省略本体（`let!`・`match!`・`return!`・`return` を含む本体）を、明示 `Result { ... }` / `Maybe { ... }` と同じインライン直接展開経路へ統一する。
  - これにより、外側の戻り値エラー型 `E`（例: `(Os.Error | Json.Error)`）が各 `let! x = Result.map_err (\e -> e) step` および `return! Result.map_err (\e -> e) step` へトップダウン伝播し、明示 `Result { ... }` で囲まなくても匿名共用体注入とゼロクロージャ展開が機能する。
- **`io def` 内での既存遅延 `IO<T>` 値の直接実行**:
  - 戻り値型がコンピュテーション式ビルダーを持たない `io def`（例: `io def greet :: string -> unit`）では、`def main` と同じく `let! x = io_action` / `do! io_action` で遅延 `IO<T>` アクションをその場で直接実行できる。
  - 戻り値型が `Result<T, E>` や `Maybe<T>` である `io def` においても、値位置でない制御文中の `do! io_action`（既存の GD38 D2 規則）はそのまま直接実行でき、遅延 `IO<T>` の値を取り出したい場合は `IO` モジュールまたは `[E40]` 移行後の直接 `io def` 呼び出しを使用する。

## 設計

### 前提とする他チケットのインターフェース

- **[A63](A63-must-consume-linear-resource-attributes.md)**（弱依存）: `Function` / `TypeExprKind` の AST シリアライズ（`src/syntax_codec.rs`）で `FRONTEND_FORMAT` を更新するため、マージ順に応じてフォーマット番号を連番維持する。

### 他チケットへの提供インターフェース

- **[E40](E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md)**: 標準ライブラリの `File`・`Dir`・`Env`・`Process`・`Time`・`Random`・`Net`・`IO` の各公開関数を `io def` として宣言できる基盤を提供する。
- **[E41](E41-tooling-doc-api-diff-kg-lsp-for-io-def.md)**: `Function` / `FnScheme` / `Type::Function` 上の `FnPurity`（`Pure` / `Normal` / `Io` の 3 値 enum への拡張）を公開し、`docgen`・`api_diff`・`kg_capture`・`find`・`lsp` から参照可能にする。

## 実装手順

### Phase 1: `FnEffect` 3 値化（`Pure` / `Normal` / `Io`）とパーサ・フォーマッタ・コーデック

1. **変更**: `src/syntax.rs`、`src/parser.rs`、`src/syntax_codec.rs`、`src/formatter.rs`
2. **内容**: 従来の `is_pure: bool` を 3 値の `FnPurity`（`Pure` / `Normal` / `Io`）へ一般化し（または `TypeExprKind::Io(Box<TypeExpr>)` を追加し）、`io def`・`and`・クラス `io def`・インスタンス `io fn`・`io (...)` の構文解析・バイナリキャッシュ読み書き・`tsuzuri fmt` 出力を実装する。識別子としての `io`（`let io = 42`、レコードフィールド `io: i64`、関数呼び出し `io x`）が一切影響を受けないことを単体テストする。
3. **確認**: `cargo nextest run --locked --test parser` および `cargo nextest run --locked --test formatter` を実行する。

### Phase 2: 型検査・関数値の単方向弱め・呼び出し境界検査（`E1029`）

1. **変更**: `src/check.rs`、`src/check/checker_expr.rs`、`src/effects.rs`、`src/polymorph.rs`、`src/polymorph/classes.rs`、`crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`
2. **内容**: `Type::Function` の純粋性フラグを `FnPurity` へ拡張する。単一化・期待型強制アダプタで `Pure <= Normal <= Io` の単方向弱めを実装する。`effects.rs` および関数呼び出し検査で、`Io` 水準の呼び出しが許可境界（`io def`・`io (...)` ラムダ・`main`/トップレベル・`tzroutine`・`IO { ... }`・`test`・`bench`）の外にある場合に `E1029`（`io_call_requires_io_def`）を報告し、`IO { ... }` が内側の `io` 呼び出しエフェクトを遅延サンク内に封じ込める規則を実装する。あわせて匿名共用体の要素順序比較（`01-overview-and-declarations.md` L1985: 純粋性のみが異なる関数型は `anonymous_union_indistinct_members`）が `Io` 水準でも同様に区別不能組として `E1041` になるよう揃える。
3. **確認**: `cargo nextest run --locked --test effects` および `cargo nextest run --locked --test anonymous_unions` を実行する。

### Phase 3: 暗黙 `Result` / `Maybe` 期待型伝播とコード生成検証

1. **変更**: `src/computation.rs`、`src/check/checker_expr.rs`、`src/llvm/emitter_expr.rs`
2. **内容**: 戻り値型が `std::Result` / `std::Maybe` のビルダー省略本体に明示ブロックと同一の期待型伝播と直接展開を適用する。`io def` がサンクを作らず通常の LLVM 関数として出力され、`@no_alloc`・`ref`・`ref mut`・`Drop` 型引数・保証された末尾呼び出しと併用できることを確認する。
3. **確認**: `cargo nextest run --locked --test computation`、`cargo nextest run --locked --test ownership`、および 2 MiB スタック上限回帰テスト 3 件を実行する。

## テスト計画

- `io def` から `io def` の呼び出し、`main` / `tzroutine` / `test` / `bench` からの呼び出し、`IO { io_fn x }` を `pure def` および通常 `def` から未実行のまま構築・返却するテスト（構築時点では副作用が走らず、境界で実行した回数だけ走ること）。
- 通常 `def` および `pure def` から `io def` を直接呼んだ際の `E1029`（`io_call_requires_io_def`）、`io (i64 -> i64)` を `i64 -> i64` 引数へ渡した際の拒否、逆に `pure (i64 -> i64)` と `i64 -> i64` を `io (i64 -> i64)` 引数へ渡せることの検証。
- `io def` で `ref string`・`ref mut [ubyte..]`・`Drop` 型引数を受け取り、`--allocator counting` でサンク確保が **0 回** であること（`@no_alloc` を付けた `io def` が通ること）。
- 暗黙 `Result<Config, (Os.Error | Json.Error)>` 本体で `Result { ... }` を書かずに `let! buf = Result.map_err (\e -> e) ...` が通り、native / wasm32 / wasm64（`-O0` / `-O3`）で一致すること。

## ドキュメント

- `docs/language/01-overview-and-declarations.md`（`io def` と 3 段階エフェクト階層）、`docs/language/02-io-trap-debug-test.md`（直接実行 `io def` と遅延 `IO<T>` の使い分け）、`docs/language/04-computation-and-concurrency.md`（暗黙 `Result`/`Maybe` 期待型伝播）を更新する。
- `tsuzuri-docs` の関数・入出力・コンピュテーション式の該当ページを同期する。

## 落とし穴

- **匿名共用体との相互作用**: `(i64 -> i64)` と `pure (i64 -> i64)` は「純粋な関数値は通常関数型としても使えるため区別できない組（`E1041`）」と規定されている。`io (i64 -> i64)` も通常・純粋関数値を受け入れられるため、純粋性水準のみが異なる関数型の組はすべて `E1041`（`anonymous_union_indistinct_members`）として統一する。
- **`Parallel.*` コールバックとの相互作用**: `Parallel.map` 等のコールバックは `io (...)` を受け取らない（通常の `A -> B` 仮引数であるため、`io def` を渡すと型不一致で静的に拒否され、並列チャンク内への無秩序な I/O 混入も自然に防げる。純粋性報告 `--report parallel` とも整合する）。

## 対象外

- 型構文の記号糖衣（`T?` / `T ! E`）および `let!` での `Result.map_err` 省略（暗黙エラー型拡大）。
- 標準ライブラリの既存 `IO<Result<...>>` 関数のシグネチャ切り替え（後続の [E40](E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md) で実施する）。

## 決定事項

- **D1（要承認）**: 文脈修飾子 `io def` / `io fn` および関数型 `io (...)` を導入し、クロージャを作らない直接呼び出し ABI と `Pure <: Normal <: Io` の 3 段階関数エフェクト階層を採用する。
- **D2（要承認）**: `io` 水準の呼び出しは `io def`・`io (...)` ラムダ・`main`/トップレベル・`tzroutine`・明示 `IO { ... }`・`test`・`bench` のみで許可し、無修飾の通常 `def` からの直接呼び出しは `E1029`（`io_call_requires_io_def`）で拒否する。
- **D3（要承認）**: 戻り値が `std::Result` / `std::Maybe` に確定した暗黙コンピュテーション式本体に、明示 `Result { ... }` / `Maybe { ... }` と同一の外側期待型伝播とゼロクロージャ展開を適用する。

## 受け入れ条件

- [x] `io def` がヒープ確保 0 回・間接呼び出し 0 回の直接関数呼び出しにコンパイルされ、`ref`・`ref mut`・`Drop` 型引数および `@no_alloc` と併用できる。
- [x] 許可境界外（`pure def`・通常 `def`）からの `io def` / `io (...)` 呼び出しが `E1029` で拒否され、`IO { ... }` で包んだ場合は遅延サンクとして構築できる。
- [x] 識別子 `io` を使う既存コードおよび `io def` 未使用プログラムの生成 IR が 1 バイトも変わらない。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト全件が通過する（バッチトレイン統合時に共有合成チェックと T2 を実施）。

## 実装と検証（2026-12-28）

- **実装した Phase**: Phase 1（3 値 `FnPurity`・構文・コーデック・フォーマッタ）、Phase 2（型検査・単方向弱め・エフェクト多相クラスインスタンス・`E1029` 境界検査・RAII `Drop` 境界・匿名共用体 `E1041`）、Phase 3（暗黙 `std::Result` / `std::Maybe` 期待型伝播統一・`io def` 直接実行コード生成検証）。
- **フォーマット番号の更新**: `FRONTEND_FORMAT` `66 -> 67`、`DISK_ROOT_FORMAT` `3 -> 4`、`SUMMARY_FORMAT` `5 -> 6`、`TypeExprKind` タグ `21`（`Io`）および `FnPurity` タグ（`0..=2`）を追加。
- **検証結果**:
  - `cargo fmt --all -- --check`: PASS
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: PASS
  - `cargo nextest run --locked --lib syntax_codec`: 27/27 passed
  - `cargo nextest run --locked --test suite_frontend -E 'test(parser) | test(formatter) | test(computations) | test(explain::pages_have_the_required_shape)'`: 103/103 passed
  - `cargo nextest run --locked --test suite_types -E 'test(effects) | test(anonymous_unions)'`: 290/290 passed（新規 `effects_io` 7 件を含み、native / wasm32 / wasm64 の `-O0`・`-O3` および `--allocator counting` 0 確保を検証）
  - `cargo nextest run --locked --test suite_ownership`: 521/521 passed (1 skipped)
  - `cargo nextest run --locked bounds_recursive_and_flat_expression_depth`: 1/1 passed
  - `cargo nextest run --locked honors_the_exact_specialization_limit`: 1/1 passed
- **更新した仕様書章**: `docs/language/01-overview-and-declarations.md`、`docs/language/02-io-trap-debug-test.md`、`docs/language/04-computation-and-concurrency.md`（共有合成 `docs/language.md`・`_features/README.md` はバッチトレイン統合段階へ先送り）。
