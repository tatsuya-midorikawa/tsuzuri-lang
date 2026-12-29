# A63: 型属性 `@must_consume` と `@consumes` による opt-in 線形リソース消費検査

| 項目 | 内容 |
| --- | --- |
| ID | A63 |
| 分類 | 機能（型システム・所有権検査・外部リソースおよびハンドルの閉じ忘れ静的防止） |
| 優先度 | P1（失敗しうるクローズ処理やホスト解放関数を持つため `instance Drop` を使えないハンドル・トランザクションの閉じ忘れを、新しい予約語や汎用ジェネリクス汚染なしでコンパイル時に防止する） |
| 規模 | L |
| 依存 | [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md), [PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md), [A62](A62-mutable-local-per-region-slot-tracking.md) |
| 後続 | [B18](B18-computation-dispose-protocol-and-multi-arg-owned-function.md), [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [B07](_completed/B07-user-drop.md)・[E12](_completed/E12-ffi-extensions.md)・[E15](_completed/E15-trust-boundary-and-capabilities.md)・[A60](_completed/A60-zero-cost-refinement-types-and-static-contracts.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1〜D3（宣言属性 `@must_consume`・`@consumes` の構文と意味論、無制約ジェネリック型変数への単一化禁止による `Discard` 境界非導入、`tsuzuri bindgen --consume` との連携） |
| 主な影響ファイル | `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/frontend_cache.rs`, `src/formatter.rs`, `src/check.rs`, `src/ownership.rs`, `src/ownership/checker_body.rs`, `src/ownership_control.rs`, `src/api_diff.rs`, `src/docgen.rs`, `src/bindgen.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `docs/language/01-overview-and-declarations.md`, `docs/language/03-types-and-memory.md`, `docs/language/07-diagnostics.md` |

## 実装者向け早見

- **範囲**:
  1. `record`・`union`・所有 `extern type`（修飾子なし・`local`・`main`。`extern type copy` は除外）に付与できる属性 `@must_consume` を追加する。
  2. `extern def` に付与して所有ハンドル引数をホスト側で解放・消費することを示す属性 `@consumes`（複数引数時は `@consumes(1, 2)` の 1 始まり引数番号または仮引数名）を追加する。
  3. `@must_consume` 型（およびそれをフィールド・バリアント・タプル要素・`Maybe`・`Result` ペイロードとして直接内包する複合型）の値が、未ムーブのままスコープ終端・早期ジャンプ・`_` ワイルドカード・上書き代入・式文破棄で暗黙に捨てられる実行経路を `E1012`（kind `must_consume_value_dropped`）で拒否する。
- **最初に読む**: `src/parser.rs`（`attributes` と `@newtype` / `@packed` の属性検査）、`src/syntax_codec.rs`（`FRONTEND_FORMAT` 更新）、`src/ownership/checker_body.rs` と `src/ownership_control.rs`（`State::moved_always` とスコープ脱出検査）、`src/bindgen.rs`（`--consume` オプション）。
- **絶対条件**: 新しい予約語を追加しない（`must_consume`・`consumes` は属性位置以外では通常の識別子として使える）。既存の標準ライブラリやジェネリック関数に `Discard` / `?Discard` のような境界構文を導入しない。実行時のメモリ表現や生成 LLVM IR には 1 ビットのタグも追加しない（完全ゼロコストのコンパイル時検査のみ）。

## 目的

Tsuzuri の通常のアフィン所有権は「最大 1 回ムーブでき、未使用ならスコープ終端で自動破棄される」ため、次の 2 種類のリソースで閉じ忘れをコンパイル時に検出できない課題を解決する。

1. クローズ処理が `IO<Result<unit, Error>>` などの失敗やエフェクトを返すため、同期・失敗なしの `instance Drop` で暗黙解放できないリソース（トランザクション、ライタフラッシュ、明示クローズ型ハンドル）。
2. `extern type` で宣言されたホスト所有ハンドル（`docs/language/01-overview-and-declarations.md` で「明示的なクローズを怠った場合はホストリソースのメモリリークとなります」と記載されている対象）。

## 着手条件と停止条件

### 着手条件

- [PW29](../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md)（特に `frontend_cache.rs` を触る [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md) と `llvm_drop_plan.rs` を触る [PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)）および先行レーンの [A62](A62-mutable-local-per-region-slot-tracking.md) が完了していること。
- D1〜D3 が承認されていること。

### 停止条件

- `FRONTEND_FORMAT` を上げた際に既存の `.tzlib`（正規化ソースアーカイブ）の互換性に影響が出ないかを確認し、`.tzlib` 形式自体（`TZLIB\0\0\x01`）の変更が必要に見えた場合は停止して報告する（`.tzlib` はソース文字列格納なので本来不要であるはず）。

## 現状

- Blood は真の線形型 `linear` を持つ代わりに、すべてのジェネリック型パラメータへ暗黙の `Discard` 制約と `?Discard` 緩和構文を導入しており、`Shared<T>` や `Vec` の API 全体が線形対応版に分岐する記述負荷を抱えている。
- Tsuzuri では `use name = value` が `Drop` 実装型専用であり、`extern type` ハンドルや結果型を返すクローズ対象リソースに対して「消費関数の呼び忘れを静的に拒否する」仕組みが存在しない。

## 変えてはいけない意味

- `@must_consume` を付与していない既存のすべての型（既存の `std/File.Handle` や既存の `extern type` を含む）の意味・`Copy` 判定・ABI・診断を一切変えない。
- トラップ（パニック）発生時の非アンワインド仕様（`docs/language/03-types-and-memory.md`）を変えない。`@must_consume` は通常の制御フロー（終端到達・`return`・`break`・`continue`・`?` / `Result` 分岐）での消費を静的に保証するものであり、実行時トラップ時の巻き戻しコードは生成しない。

## 仕様

### 1. 宣言構文と配置規則

```text
@must_consume
record Tx { id: i64 }

@must_consume
extern type SqliteStmt

@consumes
extern "sqlite3_finalize" def finalize :: SqliteStmt -> i32
```

- `@must_consume` は `record`・`union`・`extern type`（`copy` 修飾を除く）の直前にのみ記述できる（`@cfg` との順不同併用可）。それ以外の宣言や `extern type copy` への付与、重複指定は `E0002`（kind `invalid_must_consume_attribute`）とする。
- `@must_consume` 型（またはそれを内包する型）に対して `instance Drop<T>` を宣言すること、および `deriving` で `Default` を自動実装することは `E1016` / `E1025`（kind `must_consume_cannot_implement_drop`）で拒否する。
- `@consumes`（引数なし、または `@consumes(1, 3)` のような 1 始まりの整数リテラル列）は `extern def` にのみ付与できる。指定された仮引数（引数なしの場合は `@must_consume` な `extern type` を値渡しで受け取る唯一の仮引数。0 個または 2 個以上なら `E0002`）は値渡しの `@must_consume` な `extern type`（または `Maybe<H>`）でなければならず、違反時は `E1008`（kind `invalid_consumes_target`）とする。

### 2. 型の性質とジェネリクス境界（`Discard` 汚染の回避）

- **推移的線形性（`is_must_consume`）**: `@must_consume` が宣言された型、および `is_must_consume` な型をフィールド・バリアントペイロード・タプル要素として持つ `record`・`union`（標準の `Maybe<T>`・`Result<T, E>` を含む）・タプル・匿名共用体は、すべて `is_must_consume = true` となる。
- **非 `Copy`・非 `Capture`**: `is_must_consume` な型は内部構成にかかわらず常に非 `Copy` であり、再利用可能な関数値（クロージャ・部分適用）および `Owned.function` への環境捕捉は `E1005`（kind `must_consume_closure_capture`）で拒否する（クロージャ自体が呼ばれずに破棄されると未消費になるため）。一方、必ず 1 回開始される `tzroutine { ... }` 本体へのムーブ捕捉は許可し、その本体内で消費検査を行う。
- **無制約型変数への単一化禁止**: `is_must_consume` な具体型は、組み込みの `Maybe<'a>`・`Result<'a, 'e>`（およびコンパイラが認識する透過ラッパー）の型引数を除き、ジェネリック関数・ジェネリック型（`Array<'a>`・`Vec<'a>`・`HashMap<'k, 'v>`・`Rc<'a>`・`Arc<'a>` 等）の型変数 `'a` へ単一化できないものとし、違反時は呼び出し・具体化位置で `E1005`（kind `must_consume_in_generic_type`）を報告する。これにより既存の標準ライブラリ関数の型シグネチャを 1 行も変更せずに要素暗黙破棄の抜け穴を完全に塞ぐ。

### 3. 消費（終端）規則と未消費エラー

`is_must_consume` な型の値を持つ束縛または一時値は、すべての到達可能な制御フロー出口までに次のいずれかで消費されなければならない。

1. 他の関数（`@consumes` 付き `extern def` を含む）の `own` 仮引数へのムーブ渡し、または現在の関数の戻り値としての返却。
2. 複合値（レコード構築・共用体コンストラクタ・タプル）へのムーブ格納（その複合値自体が新たな消費追跡対象になる）。
3. **`@must_consume` を宣言した同一モジュール内**でのレコードパターン分解・共用体全バリアント分解・フィールド個別ムーブ（これによりモジュール内の `commit` / `rollback` / `close` 関数だけが内部表現を取り出してリソースを終了できる。モジュール外でも `private` フィールドがなければ分解自体は可視性規則に従うが、通常はオペークまたは `private` フィールドと組み合わせる）。`Maybe<H>` や `Result<H, E>`、タプルの `match` / `let` 分解では、`H` を持つアームの束縛変数が引き続いて消費検査を受ける（`None` や `Error e` アームでは `H` が存在しないため消費完了となる）。

以下の操作は `E1012`（kind `must_consume_value_dropped`）として拒否する。

- 未ムーブ（または一部経路でのみムーブ、すなわち `!State::moved_always`）のままブロック終端・関数終端・`return`・`break`・`continue` に到達すること。
- ワイルドカードパターン `_` や先頭 `_name` でも束縛直後に捨てられるパターン（`| Some _ ->` を含む）で受けること、および `ignore` 相当へ渡すこと。
- `let mut x = ...` で未ムーブの旧値を残したまま `x = next` と上書き再代入すること。
- `is_must_consume` な戻り値を返す関数呼び出しを束縛せずに式文として捨てること。

## 設計

### 前提とする他チケットのインターフェース

- **[PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md)**: `CheckedRecord`・`CheckedUnion`・`ExternType` のメタデータをディスク永続ヘッダにシリアライズする箇所へ `must_consume: bool` を追加する。
- **[PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)**: `is_must_consume` 型は早期解放の対象外（そもそも未ムーブ破棄自体がコンパイルエラー）であることを `llvm_drop_plan.rs` の不変条件と整合させる。
- **[A62](A62-mutable-local-per-region-slot-tracking.md)**: `ownership_control.rs` の分岐・ループ合流状態と直列に統合する。

### 他チケットへの提供インターフェース

- [B18](B18-computation-dispose-protocol-and-multi-arg-owned-function.md) の `.tc` ビルダー `Dispose`（`use!`）展開が、`@must_consume` なハンドルを `Dispose` 関数へ `own` ムーブ渡しすることで未消費エラーにならずスコープ管理できるように連携する。

## 実装手順

### Phase 1: 属性構文・コーデック・フォーマッタ・`api-diff` 対応

1. **変更**: `src/syntax.rs`、`src/parser.rs`、`src/syntax_codec.rs`、`src/formatter.rs`、`src/docgen.rs`、`src/api_diff.rs`、`crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`
2. **内容**: `@must_consume` と `@consumes` の構文解析、`FRONTEND_FORMAT` のインクリメント、`tsuzuri fmt` の出力、`tsuzuri api-diff`（公開型への `@must_consume` 追加は呼び出し側の破棄を禁じるため `breaking: true`、削除は `breaking: false`）を実装する。
3. **確認**: `cargo test --locked parser`、`cargo nextest run --locked --test formatter`、`cargo nextest run --locked --test api_diff` を実行する。

### Phase 2: 型検査（推移判定・非 `Copy`・型変数単一化制限）

1. **変更**: `src/check.rs`、`src/check/checker_expr.rs`、`src/frontend_cache.rs`
2. **内容**: 型の推移的 `is_must_consume` 判定（再帰型での無限ループ防止メモ付き）、`Drop` との排他検査、クロージャ捕捉禁止、`Maybe`・`Result` 以外のジェネリック型変数への単一化拒否（`must_consume_in_generic_type`）を実装する。
3. **確認**: `cargo test --locked check` を実行する。

### Phase 3: 所有権チェッカーでの全経路消費検査と `bindgen --consume` 連携

1. **変更**: `src/ownership.rs`、`src/ownership/checker_body.rs`、`src/ownership_control.rs`、`src/bindgen.rs`、`src/explain/`
2. **内容**: 束縛・一時値・パターンマッチ・ループ・早期ジャンプ・上書き代入における `moved_always` 検査を実装し、未消費経路で `E1012`（`must_consume_value_dropped`、束縛位置または未消費分岐を `related` に添付）を報告する。あわせて `tsuzuri bindgen` で `--consume F:P` が指定されたオペークハンドル解放関数がある場合に `@consumes` を出力できるよう連携する。
3. **確認**: `cargo nextest run --locked --test ownership` および `cargo nextest run --locked --test bindgen` を実行する。

## テスト計画

- `record`・`union`・`extern type`（通常・`local`・`main`）それぞれの正常消費（関数への `own` 渡し、同一モジュール内分解、`@consumes` 外部関数渡し、`Result.Ok h` / `Result.Error e` の分岐ごとの完全消費、ループ内での毎反復生成と消費）が通ることを検証する。
- 片方の `if` / `match` 分岐だけ消費忘れ、早期 `return` / `break` による飛び越し、`let _ = make ()`、`| Some _ ->`、`let mut h = make (); h = make ()`、無束縛呼び出し `make ();`、`Array` / `Vec` への格納、クロージャ捕捉がすべて対応する診断コード・`kind` で拒否されることを検証する。
- `must_consume` と `consumes` をローカル変数名や関数名として使った既存コードが構文エラーにならないことを検証する。
- native / wasm32 の `-O0` / `-O3` で E2E 実行し、タグや追加メモリ確保が一切発生しない（`live == 0`）ことを検証する。

## ドキュメント

- `docs/language/01-overview-and-declarations.md`（属性一覧・`extern type` と `@consumes`）、`docs/language/03-types-and-memory.md`（`@must_consume` の線形消費規則）、`docs/language/07-diagnostics.md`（新しい `kind`）、`docs/stability.md`（`api-diff` 規則）を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` の所有権・FFI・診断ページを同期する。

## 落とし穴

- ループ先頭より前で宣言された `@must_consume` 変数をループ本体内で消費する場合、ループが 0 回実行される可能性がある（`while cond` や空スライスの `for`）ため、合流後は「一部経路でのみムーブ」となる。0 回実行パスで未消費になり、2 回以上実行パスで `use_after_move` になる両方が既存の `State` 追跡と矛盾なく `E1012` になることを確かめる。
- `FRONTEND_FORMAT` を必ず 1 増やし（GUIDE-LITE §7）、フロントエンドキャッシュの古いバイナリを誤読しないようにする。

## 対象外

- 既存の `std/File.Handle` への `@must_consume` 直接付与（現在 `File.Handle` を `Copy` として複数回 `File.read handle` に渡している既存コードを壊すため、破壊的変更は行わない。スコープ付き安全クローズは既存の `File.with_open` および [B18](B18-computation-dispose-protocol-and-multi-arg-owned-function.md) で提供する）。
- Blood の `?Discard` のような汎用コンテナ（`Vec` 等）への線形要素格納サポート（必要になった段階で専用メソッドまたは別チケットとして検討する）。

## 決定事項

- **D1（要承認）**: 新しい予約語を追加せず、型宣言属性 `@must_consume` と外部関数属性 `@consumes` を導入する。未消費エラーは既存の所有権エラーコード `E1012` の新 kind `must_consume_value_dropped` として報告する。
- **D2（要承認）**: 標準ライブラリのシグネチャへ `Discard` 制約を波及させないため、`is_must_consume` 型は `Maybe`・`Result` を除く汎用型変数 `'a` へ単一化できない規則（`E1005` `must_consume_in_generic_type`）とする。
- **D3（要承認）**: `tsuzuri bindgen` で `--consume FUNCTION:PARAMETER` が指定された `extern def` に `@consumes(...)` を出力する（ハンドル型自体への `@must_consume` 自動付与は、既存 `--consume` 利用コードの未クローズ箇所をエラーに変えるため、`--strict-handles` 等の明示指定を足すか出力しないかを実装時に確認し、既定では `extern def` 側の `@consumes` 出力のみとして後方互換を保つ）。

## 受け入れ条件

- [x] `@must_consume` 型の全未消費パス（分岐漏れ・早期ジャンプ・ワイルドカード・上書き代入・式文破棄）がコンパイル時に `E1012`（`must_consume_value_dropped`）で拒否される。
- [x] ジェネリックコンテナへの混入やクロージャ捕捉による暗黙破棄の抜け穴が `E1005` で拒否され、`Maybe` / `Result` / タプル経由の正常消費はゼロコストで動作する。
- [x] `@must_consume` を使わない既存プログラムの型検査・生成 IR・ABI が 1 バイトも変わらない。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト全件が通過する。

## 実装と検証（2026-12-29）

- **Phase 1（構文・コーデック・フォーマッタ・docgen・`api-diff`・診断）**:
  - 新規予約語を追加せず文脈属性 `@must_consume`（`record`・`union`・非 `copy` の `extern type`、`@cfg` と順不同併用可）と `@consumes` / `@consumes(1, 3)`（`extern def` 対象）を `src/syntax.rs`・`src/parser.rs` へ実装。
  - `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs` へ 6 種の `DiagnosticKind`（`invalid_must_consume_attribute`・`must_consume_cannot_implement_drop`・`invalid_consumes_target`・`must_consume_closure_capture`・`must_consume_in_generic_type`・`must_consume_value_dropped`）を登録し、`src/explain/must_consume_value_dropped.md` と `src/explain/codes/E1012.md` を追加。
  - `src/syntax_codec.rs` へシリアライズと golden 更新・往復テストを追加し、`FRONTEND_FORMAT` を `66 -> 67`、`DISK_ROOT_FORMAT` を `3 -> 4` へ更新（`SUMMARY_FORMAT` は AST・レコード詳細を保持しないため `5` のまま据え置き）。
  - `src/formatter.rs`・`src/docgen.rs`・`src/api_diff.rs`（公開型への `@must_consume` 追加は `breaking: true`、削除は `breaking: false`、1 引数 `@consumes` と `@consumes(1)` は正規化）を更新。
- **Phase 2（型検査・早期解放）**:
  - `src/recursive.rs`（`TypeFact::MustConsume`）と `src/check.rs` へサイクル防止メモ付き推移 `is_must_consume` 判定、`Copy`/`Capture` 除外、`Drop` インスタンスおよび `deriving (Default)` の拒否（`E1016`）、`@consumes` 対象検証（`E0002` / `E1008`）、再利用クロージャ・`Owned.function` 捕捉拒否（`E1005` `must_consume_closure_capture`、`tzroutine` ムーブ捕捉は許可）、透過 `Maybe` / `Result` 以外のジェネリック型・関数・コンテナ拒否（`E1005` `must_consume_in_generic_type`）を実装。
  - `src/llvm_drop_plan.rs` で `is_must_consume` 型を早期解放最適化から除外。
- **Phase 3（所有権全経路消費検査・`bindgen --consume`）**:
  - `src/ownership.rs`・`src/ownership/checker_body.rs`・`src/ownership_control.rs`・`src/control.rs` へ `State::moved_places_always` と `check_must_consume_dropped` / `is_place_consumed` を実装し、全出口（ブロック・関数・`return`・`break`・`continue`・例外エッジ・マッチアーム・一時値・上書き代入・ワイルドカード・0 回実行ループ・`tzroutine` 本体）で未消費破棄を `E1012`（`must_consume_value_dropped`、一部経路消費時は `related` 付き）として検出。
  - `src/bindgen.rs` で `--consume FUNCTION:PARAMETER` 指定時に `@consumes(...)` を出力（`extern type` へは後方互換のため `@must_consume` を自動付与しない）。
- **ドキュメント・検証**:
  - `docs/language/01-overview-and-declarations.md`、`docs/language/03-types-and-memory.md`、`docs/language/07-diagnostics.md`、`docs/stability.md` を更新。
  - 検証結果: `cargo fmt --all -- --check` 通過、`cargo clippy --locked --workspace --lib --bins -- -D warnings` 警告 0 件、`syntax_codec` 27 passed、`suite_tooling (api_diff)` 66 passed、`suite_ffi (bindgen)` 93 passed、`suite_frontend (formatter | diagnostics | explain)` 84 passed、`suite_ownership` 525 passed（1 skipped、native / wasm32 ゼロコスト決定論 IR および native `-O0` / `-O3` 実行を含む）。
