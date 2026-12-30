# PM43: 値表現共用体の直接 SSA 構築、ポインタ provenance 維持キャスト、およびネスト共用体・`Result` ニッチ圧縮

| 項目 | 内容 |
| --- | --- |
| ID | PM43 |
| 分類 | メモリ・データレイアウト（値表現共用体のスタック往復除去・`ptrtoint`/`inttoptr` 排除・タグ領域のニッチ圧縮） |
| 優先度 | P2（`Maybe`・`Result` を多用するループの `-O0`／大関数での一時 `alloca` 往復とポインタ別名解析阻害を解消し、ネスト共用体のメモリフットプリントを縮小する） |
| 規模 | M |
| 依存 | ([PS24](PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md)) |
| 後続 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-E17、FP-E18、FP-E19、FP-K22） |
| 親 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 担当提案 ID | FP-E17, FP-E18, FP-E19, FP-K22 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（内部値レイアウトと LLVM IR 構築方法の改善であり、公開 FFI 型レイアウトは変更しない） |
| 主な影響ファイル | `src/llvm_layout.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_control.rs`, `tests/suite_codegen.rs`, `tests/wasm_heap.mjs` |

## 実装者向け早見

- 値表現共用体（`Maybe`・`Result`・小バリアント列挙型）の構築・ペイロード変換・タグ表現に関する 4 件を整備します。
  1. **FP-E17（修正案）**: `PS24`（FP-M03）の複合型 `noundef` 付与と競合して LLVM IR 未定義動作（UB）を招かないよう、未使用ペイロード領域の `undef` 化は行わず（ゼロ初期化ベースを維持）、**コンストラクタ構築時の一時スタック `alloca` へのストア→即リロード往復を省いて `insertvalue` で直接 SSA 値を組み立てる部分のみ**を実装する（ペイロード型とスロット型の再解釈が必要なケースのみ最小限の変換または `alloca` を使う）。
  2. **FP-E18**: ポインタを含む共用体ペイロードの詰め替えで `ptrtoint`／`inttoptr` を経由せず、`ptr` 型フィールドまたはメモリ上の型付きロード・ストアによって LLVM のポインタ provenance を維持する。
  3. **FP-E19 / FP-K22**: 非 null ポインタ・`bool`（0/1 以外の空き値）・タグ範囲が決まっている内側共用体の無効ビットパターンをニッチ（空き表現）として利用し、`Maybe<Maybe<T>>` や `Result<NonNullPtrLike, SmallErr>` 等の外側タグワードを圧縮する。

## 目的

1. `Maybe`／`Result` コンストラクタ生成ごとの一時 `alloca`＋`store`＋`load` を削減し、`-O0` 命令数と大関数での `SROA` 負荷を下げる。
2. 共用体へ格納・抽出したポインタの provenance を保持し、LLVM のエイリアス解析と GC／サニタイザ互換性を高める。
3. ネストした `Maybe`／`Result` の値サイズを縮小し、配列要素や戻り値レジスタ受け渡しの効率を高める。

## 現状と計測

- 値表現共用体の構築は現在、一時 `alloca` をゼロクリアした上でタグとペイロードを書き込み、直後に複合型全体を `load` する IR を出力している。
- また現在のニッチ最適化は `Maybe<NonNullPtr>` の 1 段が中心で、`Maybe<bool>`（2 B → 1 B 可能）や 2 段ネスト・`Result` の非 null ペイロードには適用されていない。

## 変えてはいけない意味

- `PS24`（FP-M03）で `noundef` が付く複合型に `undef`／`poison` ビットを一切混入させないこと（未使用バイトは必ず確定ゼロ値で埋める）。
- `@repr(C)` 等、FFI コントラクトを持つ型のメモリレイアウトは一切変更しないこと。
- `wasm32`（32 ビットポインタ）と 64 ビットターゲットの双方でニッチ判定値とアラインメントが一致すること。

## 進め方

### Phase 1: 一時 `alloca` を介さない直接 SSA 共用体構築とポインタ provenance 維持（FP-E17、FP-E18）
- `zeroinitializer` ベースへの `insertvalue` で直接構築できる同型／スカラペイロード共用体から一時 `alloca` 往復を除去する。
- ポインタペイロードの格納・抽出から `ptrtoint`／`inttoptr` を排除する。

### Phase 2: `bool`・内側タグ範囲・非 null `Result` のニッチレイアウト拡張（FP-E19、FP-K22）
- `src/llvm_layout.rs` のニッチ記述子を一般化し、`Maybe<bool>`・`Maybe<TagEnum>`・片側非 null かつ片側ゼロサイズの `Result` 等で外側タグを畳み込む。`suite_codegen` および `wasm32`／`wasm64` で全分岐・デストラクタ・DWARF 表示を検証する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/debug_info.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `Maybe<i64>`・`Result<i64, i32>` 等のコンストラクタ生成 IR から不要な一時 `alloca` が消え、`undef` 値が一切含まれない。
- [ ] ポインタ格納共用体の生成 IR に `ptrtoint`／`inttoptr` が残らない。
- [ ] ニッチ圧縮対象のネスト共用体の `sizeof` が縮小し、ネイティブ・`wasm32`・`wasm64`・`-g` すべてでテストが通過する。
