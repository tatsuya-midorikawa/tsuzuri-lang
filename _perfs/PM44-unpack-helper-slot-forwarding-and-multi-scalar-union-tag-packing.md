# PM44: フィールド分解小ヘルパ越しのインプレーススロット再構築と複数狭幅整数共用体の単一ワード圧縮

| 項目 | 内容 |
| --- | --- |
| ID | PM44 |
| 分類 | メモリ・データレイアウト・スロット転送（`src/llvm_simplify.rs`・`src/llvm_forward.rs`・`src/llvm_drop_plan.rs`・`src/llvm_layout.rs`） |
| 優先度 | P2（`regex/dfa` FP 版の残差 `1.27×`＝24,407 回の `DfaCache` ヘルパ分解・再構築による 1,344 B フレーム複写と、`DfaTarget`・`Token` 等の小サイズ整数共用体のタグワードオーバーヘッドを削減する） |
| 規模 | L |
| 依存 | [PM38](_completed/PM38-in-place-state-handoff-for-fold-union-results-and-reconstructed-slots.md), [PM43](_completed/PM43-direct-ssa-union-construction-pointer-provenance-and-niche-packing.md), [PS24](_completed/PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-F04、FP-K22）・[PM28](_completed/PM28-recursive-union-niche-and-padding-tag-packing.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/regex` `dfa` および `deflate` の `Tsuzuri (FP)` スタックフレーム・データレイアウト分析から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | 不要（`@repr(C)` 等の外部 FFI レイアウトを変えず、`PS24` の `noundef` ゼロ初期化契約を維持する内部簡約・レイアウト改善） |
| 主な影響ファイル | `src/llvm_simplify.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_layout.rs`, `crates/tsuzuri-fast-backend/src/lower.rs`, `tests/in_place_abi.rs`, `tests/value_layout.rs` |

## 実装者向け早見

- `PM38`（単一関数内の完全デッドなローカルレコードリテラルの元スロット再利用）と `PM43`（直接 SSA 共用体構築とポインタ／記述子ニッチ圧縮）の完了後に残っている 2 つの汎用ギャップを埋めます。
  1. **フィールド分解小ヘルパ越しのスロット転送・インプレース再構築（`src/llvm_simplify.rs`・`src/llvm_forward.rs`・`src/llvm_drop_plan.rs`）**:
     - `PM38` の `compute_record_liveness` は同一関数内で `let s2 = { a = ..., b = s.b }` のように直接フィールドを取り出して再構築する形を元スロットへ重ねるが、`regex/tsuzuri_fp/RegexEngine.tz` の `find_at` のように `let (fwd, rev, cap, slots) = take_seeded_both re sc` のような**所有レコードを受け取ってフィールドのタプルへ分解する小規模ヘルパ関数**を挟むと、簡約段で展開されない限り `sc` が関数呼び出しへムーブされて元スロットとの対応が切れ、毎回一時タプルと再構築先 `DfaCache` のスタックコピーが発生する（`find_at` のスタックフレームが手続き型 `208 B` に対し関数型 `1,344 B`）。
     - 所有レコード（または単一バリアントラッパ共用体）を受け取ってフィールド射影・軽量条件分岐でタプル／レコードを返すだけの小規模内部ヘルパを簡約段（スロット転送・生存解析の前段）で展開対象に含め、分解後の再構築レコードリテラルが元スロットをそのまま再利用できるようにする。
  2. **非 FFI 小サイズ整数ペイロード共用体のタグ＋ペイロード単一ワード表現（`src/llvm_layout.rs`）**:
     - `DfaTarget`（`i32` ペイロードを持つ複数バリアント共用体、現在 8 B だが配列要素やレジスタ受け渡しで `{ i8/i32 tag, [1 x i32] }` 2 フィールド構造体）や、`Lit of ubyte | Match of i16u * i16u` のような総ペイロード 4 B 以下の複数狭幅整数バリアント共用体は、現在バリアント内のタプルが 8 B アライン／ワード単位に広がるケースがある。
     - `@repr(C)` を持たず、`Drop` 要素もポインタも含まない総サイズ 8 B 以下の純整数・`bool` ペイロード共用体について、`PS24` の `noundef` 契約（未使用バイトを必ずゼロ初期化し `undef` を混ぜない）と `match ref` / `match ref mut` のフィールドアドレス取得可能性を損なわない範囲で、パディングおよびペイロード幅を最小化する。

## 目的

1. 所有状態レコードをヘルパ関数で分解して更新後に再構築する関数型イディオムのスタックフレームサイズとメモリ複写命令数を削減する。
2. 狭幅整数タプルをペイロードに持つ非再帰共用体の要素サイズ（`sizeof`）を最小化し、状態遷移表やトークン列のキャッシュ効率を向上させる。

## 着手条件と停止条件

- **着手条件**: 先行チケットの完了を待たずに独立着手できる。
- **停止条件**:
  - **S1**: パディングや未初期化ビットを含む型に `noundef` が付与されるケース、または `match ref` / `match ref mut` でペイロードへの参照を取る既存コードでアラインメント違反（UBSan 検出）が 1 件でも発生した場合はマージしない。
  - **S2**: 再構築後に分解元の変数や未移動の `Copy` フィールドを読む経路で元スロットが誤って上書きされる場合はマージしない。
  - **S3**: `--backend fast`（`crates/tsuzuri-fast-backend`）、DWARF デバッグ情報（`-g`）、および `wasm32` / `wasm64` と `llvm_layout.rs` のレイアウト計算に 1 バイトでも不一致が出る場合はマージしない。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`、1 MiB コーパス 1 反復あたり）：

- **`regex/dfa`**:
  - `prefilter`（`1.02×`）・`captures`（`1.02×`）が手続き型と同等である一方、`dfa` のみ `3.262 ms` vs `4.149 ms`（`1.27×`、命令数 `22.312 M` vs `29.055 M`）の差が残っている。
  - `find_at` が CPU 時間の **95.0%** を占め、24,407 回の一致ごとに `take_seeded_both` で `DfaCache` を分解・再構築するため、ARM64 スタックフレームが **1,344 B**（手続き型は **208 B**）になっている。
- **`deflate` / `regex` の共用体配列**:
  - `DfaTarget` 配列は手続き型の `[i32]`（4 B/要素）に対し 8 B/要素、`Deflate.tz` の `Token`（`i16u * i16u` 狭幅化時を含む）はタプルペイロードのアラインメントとタグ配置が要素サイズを左右する。

## 変えてはいけない意味

1. **`PS24` / `PM43` の `noundef` ゼロ初期化不変条件**: 値表現共用体の構築は常に `zeroinitializer` を基点とし、`undef` / `poison` バイトを一切生成しない。
2. **FFI 型とデバッグ表示の整合**: `@repr(C)` 型およびホスト ABI 境界型のレイアウトは変更せず、変更した内部共用体レイアウトには `src/llvm_debug.rs` と `crates/tsuzuri-fast-backend/src/lower.rs` を同期させる。
3. **評価順序とドロップ回数**: ヘルパ展開によって引数の評価順序・トラップ発生位置（`--trap-info` 時は `PB57` のインスタンス ID 規約に従う）・デストラクタ呼び出し回数を変えない。

## 進め方

### Phase 1: フィールド分解小ヘルパの前段簡約展開と元スロット再構築連携
- `src/llvm_simplify.rs` のインライン展開条件を確認し、所有レコード引数を受け取ってフィールド射影・単一段 `match`・タプル／レコード構築のみを行う小規模非再帰ヘルパ（`take_seeded_both` 等）が簡約段で展開されるようにする（再帰関数や巨大関数への過剰展開を防ぐ AST ノード数上限を維持する）。
- 展開後のタプル束縛・分解パターン越しに `src/llvm_drop_plan.rs`（`compute_record_liveness`）と `src/llvm_forward.rs` が元レコード変数の完全デッド性を認識し、再構築レコードリテラルを元スロットへ直接書き込むことを確認する。

### Phase 2: 複数狭幅スカラペイロード共用体のレイアウト詰めと全バックエンド同期
- `src/llvm_layout.rs` で非再帰・非 `@repr(C)` 共用体のバリアントペイロード（例: `ubyte` と `(i16u * i16u)` の組み合わせ等）の単位型・タグ配置を見直し、アラインメント制約を満たしつつ不要な 8 B ワード拡張を省く（例: 最大アライン 2 B・最大ペイロード 4 B・タグ 1〜2 B なら 6〜8 B 以内に収める）。
- `crates/tsuzuri-fast-backend/src/lower.rs`・DWARF 生成・`wasm32` / `wasm64` とレイアウト計算を一致させる。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --all-targets -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/in_place_abi|slot_forwarding|drop_plan|value_layout|debug_info/)'`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`
- `node scripts/slot.mjs -- cargo nextest run --locked --test fast_backend`
- `node scripts/slot.mjs -- node tests/fast_backend.mjs target/debug/tsuzuri`
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri value_layout`
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/slot.mjs -- node tests/wasm_heap.mjs both`

## 受け入れ条件

- [ ] 所有レコードを分解ヘルパ経由でタプルに取り出して更新・再構築するテストおよび `regex/tsuzuri_fp` の `find_at`（`-O3`）で、スタックフレームサイズと実行命令数が減少する（`regex/dfa` の変更前後の命令数・実行時間・フレームサイズを本チケットに記録する）。
- [ ] `union SmallTok = Lit of ubyte | Match of i16u * i16u` のような狭幅整数タプル共用体の `sizeof` が 8 B 以下になり、Native / `wasm32` / `wasm64` / `--backend fast` / `-g` の全構成で `match`・`match ref`・`match ref mut` テストが通過する。
- [ ] `suite_ownership`・`in_place_abi`・`value_layout`・`wasm_heap.mjs` が全件通過する。
