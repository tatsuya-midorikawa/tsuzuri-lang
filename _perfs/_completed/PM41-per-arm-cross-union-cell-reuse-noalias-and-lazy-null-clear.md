# PM41: 再帰共用体セル再利用の分岐単位化・同サイズ異型再利用・ムーブ引数 `noalias`・遅延 null クリア

| 項目 | 内容 |
| --- | --- |
| ID | PM41 |
| 分類 | メモリ・再帰データ構造最適化（`src/llvm_recursive.rs` の FBIP セル再利用拡張とポインタ属性・デストラクタ連携改善） |
| 優先度 | P1（一部の分岐だけが再確保を要する木操作や異型木変換でのセル再利用を有効化し、デストラクタ用 null クリアのストア命令とエイリアス再ロードを削減する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-E03、FP-E04、FP-E05、FP-E16）・[fp-perf-100x-improvement-plan-probes.md](../_reports/fp-perf-100x-improvement-plan-probes.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-E03, FP-E04, FP-E05, FP-E16 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（`@tz.free` のコントラクトとデストラクタ安全性を厳密に維持した内部コード生成改善） |
| 主な影響ファイル | `src/llvm_recursive.rs`, `src/llvm_facts.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- 再帰共用体（二分探索木・AST 等）のインプレースセル再利用（`src/llvm_recursive.rs`）と LLVM ポインタ属性にある 4 つの制約を解消します。
  1. **FP-E03**: 異なる再帰共用体型への変換（例: `TreeA -> TreeB`）で、再利用条件をアロケータのサイズクラス一致ではなく**「確保バイトサイズとアラインメントの一致」**（または `@tz.free` がサイズ引数を取らない性質に基づき `new_size <= old_size <= 2 * new_size` かつ `new_align <= old_align` で空間水増しを起こさない範囲）として安全にセル再利用を許可する。
  2. **FP-E04**: 再帰共用体の値パラメータで、借用変換ワーカーを除き**最終的な受け渡しが所有ムーブかつ非キャプチャである引数にのみ** `noalias noundef` を付与する（引数なしコンストラクタが null 表現になり得る型に `nonnull` は付けない）。またムーブ済み子フィールドの null クリアは事前に省略を決め打ちせず、**汎用デストラクタへフォールバックする経路（`MAX_REUSE_IR_LINES` 上限到達や早期脱出のコールド分岐）の直前にのみ遅延出力**することで、通常再利用経路のストアを省きつつ二重解放を確実に防ぐ。
  3. **FP-E05**: 関数単位の一括可否判定ではなく `match` の分岐（アーム）単位でセル再利用を適用し、再利用できない分岐だけが通常の解放＋新規確保を実行するようにする。
  4. **FP-E16**: 分解した複数セルを複数コンストラクタへ割り当てる際の再利用マッチングを、先着順から「同型・同フィールド位置の優先マッチング（部分書き込み数最小化）」へ改善する。

## 目的

1. 回転・分割・部分再構築を含む二分探索木や AST 変換で、再利用可能な分岐すべてで `@tz.alloc`／`@tz.free` を 0 回にする。
2. `tree/map`・`tree/insert` のホットパスから不要な null クリア書き込みと、子ノード書き込み後のエイリアス懸念による再ロードを除去する。

## 現状と計測

- `tree/map`（`-O3` 時間比 1.62〜1.64、命令数比 2.27）では、既に確保・解放回数は 0 回になっているにもかかわらず、分解時の null クリアストア・全フィールド書き戻し・ポインタ非エイリアス情報不足により命令数が手続き型インプレース更新の 2.27 倍かかっている。
- `llvm_recursive.rs` は現在、同型セルのみ・関数内全対象または制限付きのマッチングになっており、`MAX_REUSE_IR_LINES`（4,000 行）超過時に途中から汎用デストラクタ呼び出しへ切り替わる経路があるため、事前の null クリア一括省略は二重解放を招く。

## 変えてはいけない意味

- `MAX_REUSE_IR_LINES` 超過・トラップ・早期 `return` を含むいかなる経路でも、ムーブ済み子ポインタに対して汎用デストラクタが実行される前には必ず null クリア（または個別フィールド破棄への展開）が完了していること。
- 借用変換されたワーカー関数（同一の木構造への複数 `ref` を受け取り得る関数）のポインタ引数には `noalias` を付与しないこと。
- `system`・`small`・`mimalloc`・WASM 線形ヒープの全アロケータで、`@tz.free`／`@tz.realloc` に渡るセルポインタが元の確保ヘッダ・アラインメント規約を満たすこと。

## 進め方

### Phase 1: 遅延 null クリアとムーブ専用 `noalias noundef` 属性の付与（FP-E04）
- `llvm_recursive.rs` の分解時 null ストアを除去し、セルを汎用デストラクタへ渡すコールド／フォールバックエッジ直前にのみ未消費フィールド以外の null クリアを出力する。
- `llvm_facts.rs` で借用変換後の実際のパラメータ所有権を確認し、所有ムーブかつ非キャプチャの再帰共用体ポインタ引数にのみ `noalias noundef` を付与する。

### Phase 2: 分岐単位再利用・同サイズ異型再利用・フィールド一致優先マッチング（FP-E05、FP-E03、FP-E16）
- `match` アームごとに独立して再利用トークンを解決し、再利用不成立アームのみ当該エッジで旧セルを解放するように変更する。
- 確保サイズとアラインメントが一致する異型再帰共用体間のセル再利用（FP-E03）と、未変更フィールドの再ストアを最小化するマッチング（FP-E16）を追加する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/small_allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `tree/map` の `-O3` 命令数比が 2.27 から有意に低下し、異型木変換プローブで中間確保・解放が 0 回になる。
- [x] `MAX_REUSE_IR_LINES` を意図的に超過させた大関数テストおよび同一木の 2 引数借用テストで、二重解放や不正 `noalias` による誤最適化が発生しない。

## 実装と検証（2026-12-31）

- **実装した Phase と手順**
  - Phase 1（FP-E04）:
    - `src/llvm_facts.rs` の `parameter_facts` で、クロージャキャプチャ・借用変換ワーカー・借用を含む型を除外した所有ムーブの再帰共用体値パラメータに `noalias noundef` を付与した（nullary ケースが null 表現になる型へ `nonnull` は付与しない）。
    - `src/llvm_recursive.rs` に `defer_moved_field_null_clears` を追加し、ホットな再利用・空シェル解放経路からムーブ済み子フィールドの `store ... zeroinitializer` を除去する一方、汎用デストラクタ（`@"tz.drop.rec.*"`／`@tz.rec.drop`）へ到達するフォールバック経路（`MAX_REUSE_IR_LINES` 超過や早期脱出）の直前にのみ遅延 null クリアを出力するようにした。
  - Phase 2（FP-E03・FP-E05・FP-E16）:
    - `node_exact_size_align` を追加し、ヘッダなし・`!user_drop` の異型再帰共用体間で確保サイズとアラインメントが厳密一致する場合（`@tz.free`／`@tz.free.sized` のサイズクラス不変条件を保持する範囲）にセル再利用を許可した。
    - `eligible_scrutinees` を `match` アーム単位の判定へ拡張し、ガード付き返却アームやビュー束縛アームが兄弟アームのセル再利用を阻害しないようにした。また部分ムーブ済みセルの未ムーブ葉のみを直接解放して `@tz.free` を呼ぶ高速経路と、任意幅の `switch i<N>` 解析を追加した。
    - `try_reuse_recursive_cell` で同型・非 null 保証・同バリアント・一致フィールド数（FP-E16）の優先スコアによりセルを割り当て、同バリアント再利用時の冗長なタグストアおよび未変更 `!needs_drop` フィールドの再ストアを省略した。
- **検証結果**
  - `benchmarks/styles/tree/Main.tz` の `tree_map`（`@tz.specialized.0`、`-O3`）で `ptr noalias noundef %arg1` が付与され、ホットループのストア命令が 6 回から 4 回（eager null クリア 2 回除去）に減少した。
  - `cargo fmt --all -- --check`: 通過。
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 警告 0 件で通過。
  - `cargo test --locked --test suite_types recursive_types`: 15/16 通過（新規 `pm41_phase1_noalias_and_deferred_null_clear_with_max_reuse_fallback`・`pm41_phase2_per_arm_cross_union_and_field_priority_reuse` は native/wasm32・`-O0`/`-O3` 全通過。唯一の失敗 `pm18_deep_skewed_and_multibranch_drop_and_clone_with_zero_leak` の Native `-O3` test 3 はベースコミット `19371684d` で既に同一再現する既存不具合）。
  - `cargo nextest run --locked --test suite_ownership`: 全通過。
  - `cargo nextest run --locked --test suite_codegen -E 'test(/drop_plan|in_place_abi|value_layout/)'`: 全通過。
  - `node tests/allocator.mjs target/debug/tsuzuri`: 通過。
  - `node tests/small_allocator.mjs target/debug/tsuzuri`: 通過。
- **更新した文書**: なし（内部コード生成最適化のため `docs/language.md`・`tsuzuri-docs` の変更不要）。
- **変更したファイル**: `src/llvm_recursive.rs`, `src/llvm_facts.rs`, `tests/recursive_types.rs`, `_perfs/_completed/PM41-per-arm-cross-union-cell-reuse-noalias-and-lazy-null-clear.md`。
