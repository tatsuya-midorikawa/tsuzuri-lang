# PS23: 1 ワードキャプチャの `env` ポインタ即時パック、レコード部分フィールド射影キャプチャ、環境アラインメント詰め、および内部クロージャ `fastcc` ABI

| 項目 | 内容 |
| --- | --- |
| ID | PS23 |
| 分類 | 実行速度・メモリ（クロージャ表現 `{ fn_ptr, drop_ptr, env_ptr }` のヒープ確保ゼロ化・環境縮小・呼び出し規約最適化） |
| 優先度 | P2（`\x -> x + k` のような 8 B 以下の小キャプチャクロージャがエスケープした際のヒープ確保を 0 回にし、巨大レコードの一部フィールドだけを使うラムダの不要キャプチャと間接呼び出しコストを削減する） |
| 規模 | M |
| 依存 | ([PS05](_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md)) |
| 後続 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-C13、FP-C14、FP-C15、FP-C16、FP-C17、FP-C18、FP-C19、FP-C20） |
| 親 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 担当提案 ID | FP-C13, FP-C14, FP-C15, FP-C16, FP-C17, FP-C18, FP-C19, FP-C20 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（外部 FFI の `@objc_block`／C 関数ポインタ ABI には影響させず、Tsuzuri 内部クロージャ表現の枠内で完結させる） |
| 主な影響ファイル | `src/closures.rs`, `src/llvm.rs`, `src/llvm_frame.rs`, `src/llvm_facts.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- 特殊化できず実際にランタイムのクロージャ値として生成・返却・格納されるケース自体を高速・省メモリにする 8 項目を実装します。
  1. **FP-C13（1 ポインタ幅以下の `Copy` キャプチャの `env` スロット即時値パック）**:
     - キャプチャ合計が 1 ポインタ幅以下（64 bit 環境で ≤ 8 B、`wasm32` で ≤ 4 B）かつ `Copy` 型のみ（例: `let add k = \x -> x + k` の `k: i64`）のエスケープクロージャで、ヒープ領域を確保せず `env` スロットに直接値をパックし、`drop_fn = null` にする（エスケープクロージャでもヒープ確保・解放・間接メモリロードがすべて **0 回**になる）。
  2. **FP-C14（レコード・タプルの使用フィールドのみを射影キャプチャ）**:
     - `\x -> x + cfg.offset` のように大きなレコード `cfg` の一部フィールドしか読まないラムダで、`cfg` 全体（非 `Copy` 他フィールドのクローン・ドロップを含む）をキャプチャするのではなく、`cfg.offset` だけをラムダ構築時点で射影キャプチャする（FP-C13 と組み合わさることで `\x -> x + cfg.offset` もヒープ確保 0 回になる）。
  3. **FP-C15 / FP-C16**: クロージャ環境構造体のフィールドをアラインメント降順に並べ替えてパディングを除去して `small` アロケータのより小さいサイズクラスに収め（FP-C15）、`Copy` フィールドのみの環境では `drop_fn` 自体ではなく「サイズ指定即解放センチネル／直接解放フラグ」を使って破棄時の間接関数呼び出しを省く（FP-C16）。
  4. **FP-C17 / FP-C18 / FP-C19 / FP-C20**:
     - 同一スコープ内で同じ変数群をキャプチャして同時生成される複数クロージャレコード（例: `{ get = ..., set = ... }` の不変キャプチャ組）の環境共有（FP-C17）、Tsuzuri 内部クロージャのエントリ関数呼び出し規約の `fastcc` 統一とレジスタ引数活用（FP-C18）、読み取り専用の環境ポインタ引数への `readonly align 8`（`wasm32` は `align 4`）属性付与（FP-C19）、およびクロージャのクローン／破棄での `drop_fn == null` 短絡分岐のインライン軽量化（FP-C20）を実装する。

## 目的

1. 関数を戻り値として返すカリー化関数（`def adder (k: i64) : i64 -> i64 = \x -> x + k`）や設定レコードの単一スカラフィールドを参照するクロージャのヒープ確保を **0 回**にする。
2. 動的ディスパッチされるクロージャの生成・呼び出し・クローン・破棄すべての定数コストを最小化する。

## 現状と計測

- 現在エスケープと判定されたクロージャは、キャプチャが `i64` 1 個（8 B）だけでも `@tz.alloc` でヒープセルを確保し、呼び出し時に `env_ptr` からロードし、スコープ終了時に `drop_fn` 経由で `@tz.free` を呼んでいる。
- またラムダ内で `cfg.threshold`（`i64`）だけを読んでいても `cfg` が `String` フィールドを持つレコードだと `cfg` 全体が環境へクローンされる場合がある。

## 変えてはいけない意味

- **射影キャプチャ（FP-C14）の評価タイミングと借用・ドロップ意味論**: ラムダ生成時に `cfg.offset` を読み出すため、`cfg` が既に初期化済みのローカル変数／レコードであり、未使用の非 `Copy` フィールドの破棄タイミングが変わっても観測可能な副作用（ファイルハンドルクローズ順など、リソースハンドル型）を変えない型（通常の値レコード／`Copy` フィールド抽出）に限定すること。
- `wasm32`（ポインタ 4 B）では即時パック上限を **4 B 以下**（`i32`・`f32`・`bool`・`char`・32 bit `ptr`）とし、`i64`（8 B）を 4 B ポインタへ切り詰めるバグを絶対に起こさないこと。
- ポインタを `env` スロットへ即時パックする場合は `ptrtoint` ではなく `ptr` のまま保持して provenance を維持すること。

## 進め方

### Phase 1: ターゲットポインタ幅以下の `Copy` 即時パック・射影キャプチャ・環境パディング除去（FP-C13、FP-C14、FP-C15）
- `src/closures.rs` と `src/llvm.rs` にポインタ幅（64 bit: 8 B / 32 bit: 4 B）以下の `Copy` 環境即時パックを実装する。
- 純粋フィールドアクセスの射影キャプチャと、環境フィールドのアラインメント降順ソートを追加する。

### Phase 2: 内部クロージャ `fastcc`・`env` の `readonly align` 属性・`drop_fn` 軽量化・共有環境（FP-C16〜FP-C20）
- 全クロージャ生成と呼び出しサイトを `fastcc` に統一し、不変環境の `readonly` 属性と `Copy` のみ環境の直接解放パスを実装する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `def make_adder (k: i64) = \x -> x + k` を 100,000 回生成・呼び出し・破棄した際（64 bit ターゲット）、ヒープ確保回数が **0 回**になる（`wasm32` では `k: i32` で **0 回**、`k: i64` も正常動作する）。
- [x] `String` フィールドと `i64` フィールドを持つレコードから `i64` フィールドのみを参照するエスケープラムダで、`String` のクローンが発生しない。

## 実装と検証（2026-12-31）

### 実装内容（Phase 1・Phase 2 全項目）

1. **FP-C13（ターゲットポインタ幅以下の即時パックとポインタ provenance 維持）**:
   - `src/llvm.rs` に `ImmediateCapturePlan`（`DirectPtr` / `ZeroBits` / `SingleScalar` / `PackedScalars`）と `immediate_capture_plan`・`pack_immediate_captures`・`unpack_immediate_capture` を実装した。
   - キャプチャ合計がターゲットポインタ幅以下（64 bit / `wasm64` で 64 bit 以下、`wasm32` で 32 bit 以下）かつ全キャプチャが `!needs_drop` の場合、`env` ポインタスロットへ直接ビットパックし、ヒープ確保と解放を 0 回にした。
   - 単一 `ptr` 型キャプチャ（`ref T` / `ref mut T` / `FnPtr`）は `ptrtoint` / `inttoptr` を経由せず `env` へ直接渡し、LLVM のポインタ provenance を維持した。
2. **FP-C14（レコード・タプルの部分フィールド射影キャプチャ）**:
   - `src/closures.rs` の `lower_expression` と `relower_function_in_place` が共通の `build_lifted_lambda` / `project_lambda_captures` を呼ぶようにし、観測可能なドロップ副作用（`Drop` 実装・`Rc`/`Arc`・リソースハンドル・不透明型）を持たない値レコード／タプルから `Copy && !needs_drop` な参照フィールドのみを射影キャプチャする処理を追加した。
   - 単一分岐の網羅的なタプル／レコード分解 `match`（`let (_, off) = pair` を含む）もフィールド読み出しへ正規化して射影対象にした。
3. **FP-C15（環境構造体のアラインメント降順整列）**:
   - `src/llvm.rs` に `EnvironmentLayout` / `environment_layout` を追加し、環境構造体のフィールドをアラインメント降順（同アラインメント内は宣言順）で並べてパディングを除去した。`src/llvm.rs`・`src/llvm/emitter_expr.rs`・`src/llvm_frame.rs` の全環境インデックス参照と `--allocator small` の `@tz.free.sized` サイズクラス計算を新レイアウトへ統一した。
4. **FP-C16・FP-C20（`!needs_drop` 環境の直接解放とクロージャランタイムの軽量インライン化）**:
   - `!needs_drop` キャプチャのみのヒープ環境では個別の `@tz.env.drop.*` を生成せず、記述子のドロップ枠へ `@tz.free` を直接格納するようにした（`wasm32` の間接呼び出しテーブル添字 `1` との衝突を避けるため整数センチネルではなく `@tz.free` 関数ポインタを使用）。
   - `src/runtime/closure.ll` の `@tz.closure.drop` に `%destroy == @tz.free` の直接解放分岐を追加し、`@tz.closure.clone` / `@tz.closure.drop` へ `inlinehint` を付与した。また空環境（`env == null`）のリテラルクロージャでは呼び出し側で `@tz.closure.clone` / `@tz.closure.drop` の出力自体を省略した。
5. **FP-C17（兄弟クロージャの参照カウント共有環境）**:
   - `src/llvm.rs` に `emit_shared_closure_fields` と `shared_closure_wrapper_defs` を実装し、レコード／タプルリテラル内で同一のローカル変数群をキャプチャする連続した複数のヒープクロージャを単一の参照カウント付き共有環境 `{ i64, <sorted_caps...> }` へ統合した（ネイティブは原子演算、単一スレッド `wasm32` は非原子更新として `src/llvm_shared.rs` の既存ヘルパを再利用）。
6. **FP-C18・FP-C19（内部クロージャ `fastcc` ABI と `env` 属性）**:
   - 1 回実行の `$once` を除く全内部クロージャエントリ（`@tz.apply.*` および `src/llvm/emitter_builtins.rs` の `@tz.seq.apply.*`）と呼び出しサイト（`apply_value` / `apply_all` / `src/llvm_io.rs` / `src/llvm_wait.rs` / `src/llvm_mainthread.rs` / `ROUTINE_OWNED_START`）を `fastcc` へ統一した。`@export`・`extern`・`FnPtr.of`・`@objc_block`・COM の C ABI は変更していない。
   - `@tz.env.clone.*` へ `readonly nocapture noundef nonnull align 8`（`wasm32` は `align 4`）、ヒープ環境 `@tz.apply.*`・`@tz.env.drop.*` へ `noundef nonnull align 8`（`wasm32` は `align 4`）、凍結不変参照の `DirectPtr` `@tz.apply.*` へ `readonly noundef nonnull align A dereferenceable(S)` を付与した。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `sh scripts/check-runtime-includes.sh`: 通過（74 files）
- `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `cargo test --locked --test suite_codegen ps23_`: 4 passed, 0 failed（Native・Wasm32 ともに `-O0`・`-O3` で実行確認）
- `cargo test --locked --test suite_codegen closure_representation`: 21/22 passed（1 件の `a_call_consumes_a_function_value_at_its_last_use` の `framed wasm=false windows=true` は着手前ベースライン `646c7797c` から既知の既存失敗）
- `cargo test --locked --test suite_codegen call_specialization::ps05_`: 4 passed, 0 failed
- `cargo test --locked --test suite_codegen in_place_abi`: 8 passed, 0 failed
- `cargo test --locked --test suite_ownership storage::`: 24 passed, 0 failed
- `cargo nextest run --locked --test suite_ownership -E 'test(/ownership|user_drop|alloc|closure|param_facts|storage/)'`: 153/154 passed（1 件の `alloc_contracts` 内 `String.repeat` は `90148fe3c` 由来の既存失敗）
- `cargo test --locked --lib llvm::`: 260 passed, 0 failed, 1 ignored
- `node tests/allocator.mjs target/debug/tsuzuri`: 通過（`allocator: ok`）
- `TSUZURI_BIN=target/debug/tsuzuri node tests/wasm_heap.mjs wasm32`: 通過（O0/O3 全項目通過）

### 変更ファイル一覧

- `src/closures.rs`
- `src/llvm.rs`
- `src/llvm/emitter_expr.rs`（クロージャパック／アンパック・共有環境フック・`fastcc` 呼び出しの最小限の委譲のみ）
- `src/llvm/emitter_builtins.rs`
- `src/llvm_frame.rs`
- `src/llvm_io.rs`
- `src/llvm_mainthread.rs`
- `src/llvm_shared.rs`
- `src/llvm_wait.rs`
- `src/runtime/closure.ll`
- `tests/call_specialization.rs`
- `tests/closure_representation.rs`
- `tests/in_place_abi.rs`
- `tests/param_facts.rs`
- `_perfs/_completed/PS23-immediate-packed-captures-field-projection-and-fastcc-closure-abi.md`（移動）
