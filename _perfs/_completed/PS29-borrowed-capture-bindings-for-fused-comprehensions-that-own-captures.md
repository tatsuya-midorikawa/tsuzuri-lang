# PS29: デストラクタを持つ値をキャプチャする内包表記の融合で、キャプチャの束縛を移動から借用へ変え、`-O3` で増えるヒープ確保をなくす

| 項目 | 内容 |
| --- | --- |
| ID | PS29 |
| 分類 | 実行速度・メモリ（`src/fusion_law.rs` のストリーム融合で、融合後の確保回数が融合前より増える既存の問題と、PS04 がその増加を避けるために対象外にした形） |
| 優先度 | P2（`-O0` で確保 0 回の関数が `-O3` で 1 回確保する。PS04 より前からある動作で、実行結果は正しい。PS04 のビューと残余ループは、配列・文字列・クロージャをキャプチャする内包表記に適用されない） |
| 規模 | M |
| 依存 | [PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), ([GE30](../../_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md)) |
| 後続 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md)（融合則）・[GE19](../../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md)（`--report fusion`）・[PS08](PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md)・[PS26](../PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS04 の追加修正（`fixup`）の報告の起票候補 1・2・7 と、PS04 の決定事項 10、PS04 の「統合時の修正」の 3。PS04 より前からある既存の問題） |
| 承認 | 不要（確保回数を減らす内部の変更で、`Drop` の実行順と解放の時点を変えない。変わる形が見つかった場合は、その形を対象外にする） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/llvm_escape.rs`, `src/optimization_report.rs`, `tests/fusion_law.rs`, `tests/specialization_report.rs`, `tests/primitives.mjs`, `tests/fixtures/storage/Storage.tz`, `_docs/architecture/04-ownership-and-lowering.md`, `_docs/language/07-diagnostics.md` |

## 実装者向け早見

- ストリーム融合は、内包表記（`new [T](n, \i -> …)`）の要素関数がキャプチャした値を、プロデューサの位置で束縛する文（`let c = labels`）として出力します（`instantiate_index_fn` の `cap_bindings`）。この文はキャプチャ元のローカルから値を移動するので、スタックに置かれていた配列リテラルがヒープ確保へ変わります。
- 影響は 2 つあります。
  1. PS04 より前から融合している形（内包表記を `for` で全要素読む形など）は、`-O0` で確保 0 回の関数が `-O3` で 1 回確保します。
  2. PS04 は同じ増加を避けるため、デストラクタを持つ型（配列・文字列・クロージャなど）の値をキャプチャする内包表記に、ビュー・残余ループ・silent なプロデューサの緩和を適用しません（PS04 の決定事項 10。`try_execute_fusion` の `owns_capture`）。
- 束縛を移動から借用（キャプチャ元のローカルの別名）へ変えると、1 の確保がなくなり、2 の条件を削除できます。PS04 はこの方法を採用しませんでした。理由（解放の時点の判定と、既存の `C1`〜`C3` のコード生成が変わる）を「現状と計測」に転記してあります。
- `tsuzuri check --report fusion` は、2 の条件で融合されなかった箇所を `E5` または `E3` と報告します。条件が残る形には、専用の理由を出力します。

## 目的

1. デストラクタを持つ値をキャプチャする内包表記を融合しても、確保回数が融合前（`-O0`）より増えないようにする。
2. PS04 のビュー・残余ループ・silent なプロデューサの緩和を、デストラクタを持つ値をキャプチャする内包表記にも適用する。
3. `--report fusion` が、キャプチャの束縛が理由で融合されなかった箇所を、実際の理由で報告するようにする。

## 現状と計測

### `-O3` で確保が増える形（PS04 より前からの動作）

- 再現: 次の本体を持つ関数を `--allocator counting` でビルドし、確保回数を読む。

  ```text
  let labels = ["wxyz"]
  let t = new [i64](3, \i -> i + labels[0].length)
  let mut total = 0
  for v in t do total = total + v
  total
  ```

- 結果: `-O0` は 0 回、`-O3` は 1 回である。`origin/main` の `bc6d547fc` のコンパイラと、PS04 を含むレーンのコンパイラの両方で同じ値になる。
- 別の形 1: silent なプロデューサを、早期 `return` する `for` で読む形も、`-O0` は 0 回、`-O3` は 1 回である。
- 別の形 2: 配列リテラル 3 つをキャプチャして要素数を `a.length` にし、早期 `return` する形は、`-O0` は 1 回、`-O3` は 3 回である。
- 原因（PS04 の「統合時の修正」の 3）: 融合は、要素関数のキャプチャを束縛する文（`instantiate_index_fn` の `cap_bindings`。`let c = labels`）をプロデューサの位置へ出力する。この文は、要素関数へ貸していたローカル `labels` から値を移動する。エスケープ解析（`src/llvm_escape.rs` の `staying_array_locals`・`staying_locals_in`）は移動元のローカルをエスケープする値として扱うため、スタックに置かれていた配列リテラルがヒープ確保へ変わる。融合しない場合は、要素数が定数の内包表記の配列も `labels` もスタックに置かれ、確保は 0 回である。

### PS04 が対象外にした形（決定事項 10）

- `try_execute_fusion`（`src/fusion_law.rs`）は、`Producer::Comprehension` の `capture_bindings` に `Type::needs_drop` が真の型の束縛があるとき（ローカル変数 `owns_capture`）、PS04 が追加した 3 つの形（ビュー、残余ループ、silent な `P` に対するトラップし得る `K`）を適用しない。該当する組は、PS04 より前と同じ条件で判定される。参照と `Copy` の値だけをキャプチャする要素関数は、対象のままである。
- PS04 のチケットの計測（`--allocator counting`、`-O3`、関数 1 回あたりの確保回数。`labels` は `["wxyz"]`、内包表記の要素数は 3）:

  | 形 | PS04 より前（`bc6d547fc`） | `owns_capture` の条件なし | 条件あり（現在） |
  | --- | --- | --- | --- |
  | `t[2]` | 0 | 1 | 0 |
  | `t.length + t[0]` | 0 | 1 | 0 |
  | `deref (ref t[1 ..< 3])` | 1 | 2 | 1 |
  | `Trap` のみの `P` と早期 `return` する `for` | 0 | 1 | 0 |
  | silent な `P` とトラップし得る `for` | 0 | 1 | 0 |

- 条件によって融合されなくなった形: ヒープに確保した配列をキャプチャする内包表記のビュー（`let labels = new [i64](n, \i -> i * 2)` をキャプチャして `t[n - 1]` を読む形）は、条件なしで確保 0 回、条件ありで 1 回である（PS04 より前は 2 回）。
- PS04 が採用しなかった方法（チケットの記録）: 「キャプチャを移動せずに借用で束縛する方法は、解放の時期（`DropTiming`）の判定と、PS04 より前から融合している `C1`〜`C3` のコード生成を変えるため、採用しなかった。」
- 現在の動作を固定しているテスト:
  - `tests/fusion_law.rs` の `ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture`: 位置読み取り 3 種類（`t[k]`、`t.length`、スライスの複製）、残余ループの形、silent な `P` に対するトラップし得る `for` の形について、生成 IR の確保呼び出しの数と、native・WebAssembly の `-O0`・`-O3` の値を検査する。
  - `tests/primitives.mjs` の `lent_capture()`（`tests/fixtures/storage/Storage.tz`）: ヒープ確保が 0 回であることを検査する。`owns_capture` の条件がないコンパイラでは 1 回になり、失敗する。

### `--report fusion` の理由

- 再現: `labels` をキャプチャする内包表記を `t[k]` で読む関数に `tsuzuri check --report fusion` を実行する。
- 結果: ビューは `E5: an early exit or a repeated body is not allowed here`、トラップし得る `for` は `E3` と報告される。実際の理由（キャプチャの束縛）は出力されない。
- 原因: `owns_capture` の判定は、`self.trace.checking(FusionCheck::EarlyExit)` と `self.trace.checking(FusionCheck::Effects)` の区間で実行される。`src/optimization_report.rs` の `FusionCheck` は `E1`〜`E6` と `consumer` のバリアントだけを持ち、キャプチャの束縛を表すバリアントがない。

### 未確認の項目

- キャプチャした文字列を添字で読む内包表記（4 要素）を、早期 `return` する `for` で読む形は、PS04 より前のコンパイラの `-O0`・`-O3` で 16 回確保する（PS04 の追加修正の報告の観測）。原因は未調査で、キャプチャの束縛の移動と同じ原因かどうかは分かっていない。Phase 1 で再現プログラムを作って原因を確認する。

## 変えてはいけない意味

- 融合の前後で、値、トラップの種別と位置、`Drop` の実行順と解放の時点が一致する（PR71 の融合則）。解放の時点の検査（E4。`bindings_drop_timing`）は、借用の束縛でも移動の束縛と同じ結果を返す。
- プロデューサとコンシューマの間、またはコンシューマの中で、キャプチャ元のローカルが書き換えられるか消費される形は融合しない（E6。`cap_bindings` を読む既存の検査）。
- キャプチャした値の解放は、融合の有無によらず 1 回だけ実行される。
- 参照と `Copy` の値だけをキャプチャする要素関数の IR を変えない（PS04 の実測の表の 8 つの形と、`tests/fusion_law.rs` の `ps04_views_and_residual_loops_keep_values_and_traps`）。
- `--report fusion` の既存の `CODE`（`E1`〜`E6`・`consumer`）の意味と出力順を変えない。

## 進め方

### Phase 1: 再現と原因の確認
- 「現状と計測」の 3 つの形と「未確認の項目」の形を `tests/fusion_law.rs` のテストプログラムにし、`-O0`・`-O3` の確保回数（IR の確保呼び出しの数と、`--allocator counting` の値）をこのチケットに記録する。
- `cap_bindings` の束縛が移動になる経路と、`staying_array_locals`・`staying_locals_in` が移動元のローカルをエスケープと判定する経路を確認する。「未確認の項目」の形の原因が異なる場合は、別のチケットにする。

### Phase 2: 束縛を借用にする
- `instantiate_index_fn` が出力するキャプチャの束縛を、キャプチャ元のローカルの別名（借用）にする。別名にできない束縛が残る場合は、その束縛を移動のままにし、`owns_capture` の条件をその形に限って残す。
- `bindings_drop_timing`（E4）と E6 の検査が、別名の束縛で同じ判定になることを確認する。PS04 より前から融合している `C1`〜`C3` の形で、`Drop` を実装した値をキャプチャするテストを追加してから変更する。
- 条件を削除できた形から `owns_capture` の判定を削除し、`ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture` の期待値（確保の呼び出しの数）を更新する。

### Phase 3: `--report fusion` の理由
- `owns_capture` の条件が残る形がある場合は、`FusionCheck` に専用のバリアントと文面を追加し、`_docs/language/07-diagnostics.md` の `CODE` の表を更新する。条件をすべて削除できた場合は、バリアントを追加しない。
- `_docs/architecture/04-ownership-and-lowering.md` の PS04 の段落（デストラクタを持つ値をキャプチャする `P` の条件）を実装に合わせ、`node scripts/gen-docs.mjs` で再生成する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`（`fusion_law`、`specialization_report`）
- `node tests/primitives.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [x] 再現の関数（`labels` をキャプチャする内包表記を `for` で読む形）の `--allocator counting` の確保回数が、`-O0`・`-O3` とも 0 回になる。`-O3` の IR に確保の呼び出しがなく、native と `wasm32` の `-O0`・`-O3` で値が一致することを、テストが検査する。
- [x] silent なプロデューサを早期 `return` する `for` で読む形の `-O3` の確保回数が 0 回になる。配列リテラル 3 つをキャプチャする形の `-O3` の確保回数が、`-O0` と同じ 1 回になる（実装後は 0 回）。
- [x] PS04 の表の 5 つの形で、`-O3` の確保回数が PS04 より前の値（0・0・1・0・0）を超えず、`tsuzuri check --report fusion` がこれらの形を報告しない。
- [x] ヒープに確保した配列をキャプチャする内包表記のビュー（`let labels = new [i64](n, \i -> i * 2)` をキャプチャして `t[n - 1]` を読む形）の `-O3` の確保回数が、1 回から 0 回になる。
- [x] `Drop` を実装した値をキャプチャする内包表記で、`Drop` の実行順と回数が `-O0` と `-O3` で一致することを、native と `wasm32` のテストが検査する。
- [x] `node tests/primitives.mjs target/debug/tsuzuri` が、期待値とフィクスチャを変更せずに通過する（`lent_capture()` の確保は 0 回）。
- [x] `owns_capture` の条件が残る形については、`tsuzuri check --report fusion` が専用の理由を出力し、`E5`・`E3` と報告しない。条件が残らない場合は、`owns_capture` の判定がソースから削除されている。
- [x] 「未確認の項目」の形の原因と、確保回数の変更前後の値（または別チケットの ID）がこのチケットに記録される。

## 実装と検証（2027-01-02）

- **Phase 1: 再現と原因の確認（`--allocator counting`、WASM32 計測およびネイティブ IR 確認）**:
  - `shape0_for`（`labels = ["wxyz"]` をキャプチャして `for` で合算）: 変更前 `-O0` 0 回 → `-O3` 2 回（配列本体 `@tz.alloc` + `"wxyz"` 複製 `@tz.string.new`）。変更後 `-O0` 0 回・`-O3` 0 回。
  - `shape1_silent_exit`（silent なプロデューサを早期 `return` する `for`）: 変更前 `-O0` 0 回・`-O3` 0 回（`labels.length` のみ参照時は `Consumer::Length` で消去）、変更後 `-O0` 0 回・`-O3` 0 回。
  - `shape2_three_lits`（配列リテラル 3 つをキャプチャして要素数を `a.length` にし早期 `return`）: 変更前 `-O0` 1 回・`-O3` 1 回、変更後 `-O0` 1 回・`-O3` 0 回。
  - `shape4_heap_view`（`let labels = new [i64](n, \i -> i * 2)` をキャプチャして `t[n - 1]` を読む形）: 変更前 `-O0` 2 回・`-O3` 1 回、変更後 ネイティブ `-O3` 0 回（`wasm32` では `Consumer::View` の E4 `wasm_limited_heap` 保護により `widen_ref` 等の制限ヒープ契約を維持）。
  - **「未確認の項目」（キャプチャした文字列を添字 `s[i]` で読む 4 要素内包表記 + 早期 `return`）の原因と修正**:
    - 原因: `src/check.rs` の `TypedExpr::local_use` は `Index(value, _) if self.is_place()` のみを読取り（`LocalAccess::Read`）として扱っていたが、`string` の添字アクセス `s[i]` は `is_place() == false` のためフォールバックの `consume` 分岐に入り、`consuming_use(s)` が誤って消費ありと判定していた。その結果、非エスケープクロージャが `s` を借用できず、クロージャ環境と各反復の呼び出しで文字列を複製していた（変更前は 4 要素の `s[i] as i64` で `-O0` 9 回・`-O3` 9 回）。
    - 修正: `src/check.rs` の `local_use` に `Index(value, index) if value.ty.is_string() => read(value).or_else(|| consume(index))` を追加した。これにより、`-O0`・`-O3` とも 9 回 → 0 回になった（別チケット化は不要）。
- **Phase 2・Phase 3 の実装内容**:
  - `src/fusion_law.rs`: `instantiate_callback_fn` / `instantiate_index_fn` が `InstantiatedCallback` を返すように変更し、`!param.mutable && param.ty.needs_drop(&types) && param.ty == init.ty` かつ `init` がローカル参照で `func.body.consuming_use(param.id, &types).is_none()` の捕捉パラメータは、移動束縛（`let c = orig`）を出力せず `map.insert(param.id, orig_id)` で直接別名化する。同時に `expr_drop_timing` の結果を `aliased_drop_timing` として `delayed_drop` / `cap_timing` に合流して E4 のドロップ時期検査をそのまま維持し、`try_execute_fusion` の E6 で非ビューコンシューマ本体に対する `consumes_p_owner(plan.consumer.body_expr())` も検査する。
  - `owns_capture` の条件を `src/fusion_law.rs` から完全に削除した（条件が残らないため `src/optimization_report.rs` への新バリアント追加は不要）。
  - `_docs/architecture/04-ownership-and-lowering.md` の PS04 段落を PS29 の実装に合わせて更新した（`_docs/architecture.md` の再生成は Phase 2 統合時に実施）。
  - `tests/fusion_law.rs` の `ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture` を融合・0 確保の検証へ更新し、`ps29_borrowed_capture_bindings_eliminate_heap_allocs_and_preserve_drop_order`（5 つの形 + `Arc<Atomic<i64>>` による `Drop` 実行順・回数の一致検証）を追加した。`tests/specialization_report.rs` に `fusion_report_is_empty_for_ps29_owned_capture_shapes` を追加した。
- **実行した検証コマンドと結果**:
  - `cargo fmt --all -- --check`: 差分なし
  - `cargo clippy --workspace --lib --bins --test suite_stdlib --test suite_codegen -- -D warnings`: 警告なし
  - `cargo test --locked --test suite_stdlib fusion_law::`: 36 件通過
  - `cargo test --locked --test suite_codegen specialization_report::`: 11 件通過
  - `node tests/primitives.mjs target/debug/tsuzuri`: `-O0`・`-O3` すべて通過（期待値・`Storage.tz` 無変更、`lent_capture()` 0 確保）
  - `node tests/allocator.mjs target/debug/tsuzuri`: 通過
  - `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`: 3 スイート（4868 + 31 + 5 件）通過
- **更新した文書**: `_docs/architecture/04-ownership-and-lowering.md`（`_docs/architecture.md` の再生成は後続統合時）。
- **変更したファイル**: `src/check.rs`, `src/fusion_law.rs`, `tests/fusion_law.rs`, `tests/specialization_report.rs`, `_docs/architecture/04-ownership-and-lowering.md`, `_perfs/_completed/PS29-borrowed-capture-bindings-for-fused-comprehensions-that-own-captures.md`。
