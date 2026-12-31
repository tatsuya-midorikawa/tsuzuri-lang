# PS06: 共用体・レコード・タプル格納クロージャ、関数合成、ローカル分岐関数束縛、および標準ライブラリへの関数値渡しの特殊化拡張

| 項目 | 内容 |
| --- | --- |
| ID | PS06 |
| 分類 | 実行速度（クロージャ脱仮想化・呼び出し特殊化の到達範囲拡大と `IO` CE 高階コールバック直呼び出し化） |
| 優先度 | P1（レコードの戦略フィールド・`Maybe`/`Result` ラップ関数・`>>`/`<<` 合成・`if`/`match` 選択関数・`Array.map f xs` の変数経由関数渡しでの間接呼び出しと環境確保を除去する） |
| 規模 | L |
| 依存 | ([PS05](_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md)) |
| 後続 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-C04〜FP-C09、FP-C11、FP-C22、FP-C23）・[PR55](_completed/PR55-generic-pipeline-callback-specialization-and-uncurried-apply.md)・[PR70](_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md) |
| 親 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 担当提案 ID | FP-C04, FP-C05, FP-C06, FP-C07, FP-C08, FP-C09, FP-C11, FP-C22, FP-C23 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（言語仕様を変えない内部簡約・特殊化・コード生成改善） |
| 主な影響ファイル | `src/call_specialization.rs`, `src/llvm_simplify.rs`, `src/llvm_io_direct.rs`, `src/llvm/emitter_expr.rs`, `tests/suite_codegen.rs`, `tests/computations.mjs` |

## 実装者向け早見

- `PS05` の基盤の上に、関数値がデータ構造・ローカル束縛・合成演算子を経由した際にも間接呼び出しを残さず直接呼び出し／融合へ到達させる 9 項目を実装します。
  1. **FP-C04**: `Maybe<A -> B>`・`Result<A -> B, E>`・単一関数ペイロードのユーザー定義新タイプ共用体に入った既知クロージャの定数伝播・脱仮想化。
  2. **FP-C05**: `if cond then f else g`／`match tag with ...` で選ばれる有限個の既知クロージャ束縛（`let op = if ...`）を、ループ内呼び出し時にタグ分岐＋直接呼び出し（またはループ外分岐へのホイスト候補）へ展開しクロージャ値構築を省く。
  3. **FP-C06**: レコード／タプルフィールドに格納された関数群（Strategy／Vtable 風レコード `{ step = \x -> ..., done = ... }`）を受け取る高階関数のフィールド単位特殊化。
  4. **FP-C07**: `f >> g`・`f << g` の多段関数合成チェインを簡約パスで単一ラムダ `\x -> g (f x)` へ正規化し、中間合成クロージャの連続生成をゼロにする。
  5. **FP-C08**: `let step = \acc x -> ... in Array.fold step 0 xs` のようにローカル変数束縛やヘルパ経由で標準ライブラリ関数・融合対象ビルトインに渡された関数値をインライン正規化して `fusion_law.rs` に到達させる。
  6. **FP-C09 / FP-C11**: トップレベル関数および無キャプチャラムダを関数値として渡す際の静的シングルトン記述子共有（ヒープ確保 0 回・間接ロード最小化、FP-C09）と、高階関数チェーンをまたぐクロージャ引数の 2〜3 段推移特殊化（FP-C11）。
  7. **FP-C22 / FP-C23**: 同一呼び出し箇所で 2〜3 種の既知クロージャに絞られる場合のポリモーフィック・インライン展開（PIC 風タグ比較＋直接呼び出しフォールバック、FP-C22）と、`io { ... }` 計算式を受け取る高階ヘルパの `llvm_io_direct.rs` 直接状態無し関数への特殊化（FP-C23）。

## 目的

1. `let f = ... in xs |> Array.map f |> Array.sum` や `xs |> Array.map (f >> g)` が直書きラムダと完全に同じ単一融合ループへ変換されるようにする。
2. レコードに関数フィールドを持たせた抽象化（Visitor／Strategy パターン）や `io` 計算式コンビネータのクロージャ間接呼び出しコストを除去する。

## 現状と計測

- `hof/compose5`・ローカル関数変数経由のパイプライン・レコード格納コールバックでは、ラムダ直書きなら効く簡約や融合が関数変数・フィールド参照の境界で止まるケースがある。
- `llvm_io_direct.rs` は直接呼び出される `io` 関数をゼロ確保化するが、高階コンビネータ（`retry`・`List.traverse_io` 風）へ渡される `IO<'a>` アクションはクロージャ表現にフォールバックしている。
- `callback/param-direct` と `table/let-capture` は、`--lto full` のほうが `--lto thin` より命令数が多い（`param-direct` は 201.0M と 71.3M、`let-capture` は 32.3M と 19.3M。[PB58](_completed/PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md) の計測）。単一モジュールでは、IPSCCP の関数特殊化がインライナより先に実行され、汎用のループに間接呼び出しが残る。関数値の特殊化を変えるときは、`--lto full` でも計測する。
- `src/llvm/emitter_expr.rs` の `collect_specialized_callbacks` にある、フィールドパスの `BorrowOperand` の検査は、型の条件から到達しない（コードの読解による。テストでは確認していない）。同じ関数を変更するときに削除を検討する。

## 変えてはいけない意味

- 関数値構築時のキャプチャ評価順序と副作用発生回数を変えないこと（例: `let f = make_fn (side_effect ())` を呼び出し箇所へ複製して副作用を増やさない）。
- 特殊化コードサイズ予算（PR73、および `PS07` の重み付き予算）を超過する爆発的展開を行わないこと。

## 進め方

### Phase 1: 関数合成・ローカル関数束縛・無キャプチャ静的記述子の正規化（FP-C07、FP-C08、FP-C09）
- `llvm_simplify.rs` で純粋な `>>`／`<<` 合成と単一代入のローカルラムダ変数を呼び出し・ビルトイン引数位置へ伝播し、`fusion_law.rs` の対象になるようにする。
- 無キャプチャ関数値の定数静的記述子化を徹底する。

### Phase 2: レコード／共用体格納クロージャ・分岐選択クロージャ・多段推移・`IO` 高階特殊化（FP-C04、FP-C05、FP-C06、FP-C11、FP-C22、FP-C23）
- `call_specialization.rs` を拡張してレコードフィールド内関数・`Maybe`/`Result` ラップ関数・2〜3 段の高階受け渡しを追跡特殊化する。
- 有限候補の分岐選択クロージャ直接ディスパッチ（FP-C05、FP-C22）と `llvm_io_direct.rs` の高階 `IO` コールバック特殊化（FP-C23）を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_stdlib`
- `node tests/computations.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] ローカル変数束縛・`>>` 5 段合成・レコード格納関数フィールド・分岐選択クロージャのプローブすべてで間接呼び出しとクロージャヒープ確保が **0 回**になる。
- [x] 高階 `io` コンビネータ（`repeat_io`／`for_each_io` 等）のループ内で `IO` サンク確保が 0 回になり、`computations.mjs` が通過する。

## 完了の記録

- `src/llvm_simplify.rs`:
  - `Maybe<A -> B>`・`Result<A -> B, E>`・単一関数ペイロードの新タイプ共用体（`ref` 借用経由を含む）に格納された既知クロージャを `env_ctor_known` で追跡し、`match` 分岐を直接呼び出しへ簡約した（FP-C04）。
  - `if`／`match` で 2〜4 種の既知クロージャから選択されるローカル束縛および直接呼び出し（`(if c then f else g) x`）を、`KnownChoice` によるタグ分岐と直接呼び出しへ展開し、クロージャ構築を除去した（FP-C05、FP-C22）。
  - レコードおよびタプルの関数フィールド（`ref` 借用・分解 `match`・`env_pure_agg` による不要コピー除去を含む）の伝播・インライン展開を拡張した（FP-C06）。
  - ローカル関数束縛の読み取り専用キャプチャ（`KnownArg::ReadOnlyLocal`）と HOF 引数スコープキャプチャ（`KnownArg::ScopedLocal`）を追加し、`>>`／`<<` 多段合成やローカル関数変数経由の標準ライブラリ・融合対象ビルトイン呼び出しが正規化されるようにした（FP-C07、FP-C08、FP-C11）。
  - インライン展開後に現れる `IO.run (IO.thunk work)` および `IO.run (direct_fn args)` を、`watches`／`drops_unseen` のドロップ順序条件を保ちつつ直接呼び出しへ変換した（FP-C23）。
- `src/call_specialization.rs`・`src/llvm/emitter_expr.rs`・`src/llvm_io_direct.rs`:
  - タプル内コールバック・ブロック内ローカル別名・`IO` 戻り値クロージャ借用への特殊化対応、レコード／タプル束縛時の `known_field_closures` 登録、無キャプチャ関数値の静的記述子 `{ ptr @tz.desc..., ptr null }` 出力（FP-C09）、および到達不能だった `BorrowOperand` 検査の削除を反映した。
  - `llvm_io_direct.rs` の `IO.run (IO.thunk work)` 直接化と、特殊化済み高階 `IO` コンビネータ内の `IO.run (f args...)` 直接呼び出し（`try_emit_direct_io_call`、FP-C23）を追加した。
- `tests/call_specialization.rs`: `ps06_compose5_local_bindings_and_transitive_spec_zero_alloc_zero_indirect`、`ps06_wrapped_union_record_tuple_and_branch_chosen_closures`、`ps06_higher_order_io_combinators_zero_thunk_alloc` の 3 件の回帰・境界テスト（Native / Wasm32、`-O0` / `-O3`）を追加した。
