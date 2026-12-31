# PS11: `String.chars` のエンコーディング分岐ループ外移動、`String.split` 遅延・直接融合、および `String.join` プロデューサ直結

| 項目 | 内容 |
| --- | --- |
| ID | PS11 |
| 分類 | 実行速度（Compact string の文字走査ベクトル化・部分文字列分割のゼロ確保融合・プロデューサ直結 `String.join`） |
| 優先度 | P1（`strings/chars-fold` の毎文字エンコーディング分岐と SIMD 阻害、`strings/split-fold` の全部分文字列ヒープ確保、`Array.map f xs |> String.join sep` の中間配列確保を解消する） |
| 規模 | M |
| 依存 | ([PS04](_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md)) |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-K01、FP-K03、FP-K04、FP-K11） |
| 親 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 担当提案 ID | FP-K01, FP-K03, FP-K04, FP-K11 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（compact string の内部レイアウトと公開 API シグネチャを維持した内部融合・特殊化） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_bytes_search.rs`, `src/llvm_control.rs`, `src/llvm_strings.rs`, `tests/fusion_law.rs` |

## 実装者向け早見

- 文字列パイプライン（`String.chars`・`String.split`・`Iter.split_ranges`・`Iter.lines_ranges`・`String.join`・`String.concat`）の 4 つのボトルネックを解消します。
  1. **FP-K01**: `String.chars`（および融合後の文字走査ループ、`for c in text`、`Iter.chars`）で毎文字 `text[index]` の内部で行われている compact string の幅タグ（1 B Latin-1 vs 2 B UTF-16）検査と SSO スロットへの毎回ストアを解消し、エンコーディング判定を**ループの外へ 1 回だけ移動（ホイスト）**して 1 B Latin-1 ループと 2 B UTF-16 ループの 2 分岐に特殊化する。
  2. **FP-K04**: Latin-1 経路の連続 `u8` ロード（`zext i8 to i16`）および UTF-16 経路の連続 `i16` ロードで、ASCII 文字クラス判定（`Char.is_upper`・数字・空白・英字範囲比較・カウント）が SIMD ベクトル命令（16 文字並列比較）へ自動ベクトル化されるループ形に整える。さらに `String.__find_from`（`Iter.split_ranges`・`Iter.lines_ranges` が反復呼び出しする区切り検索）に単一バイト Latin-1 のインライン 8 バイト SWAR 高速経路を設け、関数呼び出しと 64 バイトクワッド走査のオーバーヘッドを除去する。
  3. **FP-K03**: `String.split sep text |> Array.mapr ... |> Array.filter ... |> Array.sum`／`Array.fold`／`Array.foldr`／`Array.count` 等で、融合後の `ForRange`（`0 ..< s.length`）が `s[i]` 経由で借用読み取りしかしない場合に `ForEach` ゼロコピー走査（`emit_split_scan_loop`、64 バイト SIMD ビットマスク走査）へ直結し、部分文字列配列 `[string]` と各要素のヒープ確保を 0 回にする。
  4. **FP-K11**: `String.concat` を既存の `llvm_strings.rs` ストリーミング結合経路（`NewArray`／`Array.map`／`Array.init`）へ接続し、さらに `Vec`・`Array.filter`・`List`・`Iter` などのビルダー型プロデューサ（`Producer::Builder`）から `String.join`／`String.concat` への結合を `fusion_law.rs` の終端コンシューマとして登録し、中間 `[string]` 配列を生成せず単一文字列バッファ（`$accum.__string_append`／`$accum.__string_fit`）へ直接追記する。

## 目的

1. `upper/chars-count`・`upper/chars-filter`・`upper/iter-chars`（2.04〜2.07 倍 → 同等以下）、`split/split`（1.70〜1.71 倍 → 1.0 以下）、および `split/split-ranges`（2.48〜2.49 倍 → 1.0 以下）の中間確保と 1 文字・1 トークンあたりオーバーヘッドを除去する。
2. 要素を文字列フォーマットして `String.join`／`String.concat` で結合する典型パイプライン（`Array.map`・`Array.filter`・`List`・`Iter`・`Vec`）の中間 `[string]` 配列確保を 0 回にする。

## 現状と計測

- `PS04`（FP-D05）で `String.chars |> Array.count`／`Array.fold` の中間 `[char]` 配列確保が消えた後も、`TypedExprKind::Index(string, index)` が毎反復 `string_data` で `alloca %tz.string` へストアしてポインタ選択するため、LLVM LoopVectorize がエイリアス判定で停止し、手書き `for c in text`（SIMD ベクトル化済み）の約 2 倍の実行時間・約 3 倍の命令数を要していた。
- `String.split` のゼロコピー走査（PR44/PM31）は `ForEach` ループのみを対象としており、`Array.mapr |> Array.filter |> Array.sum` 等の融合結果である `ForRange` ループは `[string]` 配列を毎回確保・解放していた。
- `Iter.split_ranges` は毎トークン巨大な `String.__find_from` を非インライン呼び出しして 64 バイトクワッド走査を行っていた。
- `String.join` のストリーミング結合（PM30）は `NewArray` プロデューサと `String.join` のみを対象としており、`String.concat` および `Producer::Builder`（`Array.filter`・`Iter.to_array`・`List.to_array`・`Vec`）は中間 `[string]` 配列を確保していた。

## 変えてはいけない意味

- Latin-1（`U+0000..U+00FF`、特に `0x80..0xFF` の符号なし拡張 `u8 -> u16 -> char`）と UTF-16（`U+0100..U+FFFF` およびサロゲートペア）の双方で、全コードユニット値が 1 ビットも変わらないこと。
- 空文字列 `""`・空区切り文字列 `sep == ""`・複数文字区切り・末尾区切り文字・UTF-16 文字列における `String.split`・`Iter.split_ranges`・`Iter.lines_ranges` の既存仕様を完全に維持すること。
- `String.join` の引数順（`String.join sep parts`、最後が `parts`、D-59）および `String.repeat` の 1 確保契約（`alloc_contracts`）、WASM ヒープ上限トラップ仕様を変えないこと。

## 進め方

### Phase 1: `String.chars` 融合ループの幅タグ分岐ホイストと SIMD ベクトル化対応（FP-K01、FP-K04）
- `src/llvm/emitter_expr.rs` の `TypedExprKind::Index(string, index)` で場所（place）となる `string` から `string_data_from_ptr` で直接ポインタを取得し、ループ内 `alloca`／`store` を除去する。
- `src/llvm_control.rs` の `for_each`（compact `string`）で `latin1` 分岐をループ外へホイストして 1 B Latin-1 ループと 2 B UTF-16 ループへ特殊化し、`src/fusion_law.rs` でインデックスを使わない `String.chars` 融合ループを `ForEach` へ変換する。

### Phase 2: `String.__find_from` インライン SWAR 高速経路、`String.split` の `ForRange` 融合、および `String.join`／`String.concat` プロデューサ直結（FP-K03、FP-K04、FP-K11）
- `src/llvm/emitter_expr.rs` で `Builtin::StringFindFrom` 呼び出し箇所に単一バイト Latin-1 のインライン 8 バイト Mycroft SWAR 高速経路を展開する（非該当時は既存の `@tz.fn.$builtin.String.__find_from` を呼び出す）。
- `src/fusion_law.rs`／`src/llvm/emitter_expr.rs` で `String.split` を受ける `ForRange`（`0 ..< s.length`）をゼロコピー `ForEach` 走査へ変換し、ネイティブビルドで死んでいる `WasmHeapFits` を除去して 64 バイト SIMD ビットマスク走査（`emit_split_scan_loop`）へ直結する。
- `src/llvm_strings.rs` のストリーミング結合を `String.concat` へ拡張し、`src/fusion_law.rs` に `Producer::Builder` 向けの `Consumer::StringJoin` および構造的 `DropTiming` 解析（`Iter.map` 等の非観測ドロップ判定）を追加して `Array.filter`・`List`・`Iter`・`Vec` から `String.join`／`String.concat` へ直接追記する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`

## 受け入れ条件

- [x] `strings/chars-fold` と `strings/split-fold` の中間配列確保が **0 回**になり、`-O3` 時間比・命令数比が 1.05 以下になる。
- [x] ASCII・Latin-1（`U+00E9` 等）・絵文字（UTF-16 サロゲートペア）・空文字列・空セパレータに対する `compact_strings.mjs` が全件通過する。

## 実装と検証（2026-12-31）

- **FP-K01 / FP-K04 (`String.chars`・`Iter.chars` 幅タグ分岐ホイストと SIMD 自動ベクトル化)**:
  - `src/llvm/emitter_expr.rs`: `stable_string_place_load` を追加し、`TypedExprKind::Index(string, index)` で安定した場所（place）の `string` から `string_data_from_ptr` で直接ポインタを読むことで毎反復の SSO `alloca`/`store` を除去した。
  - `src/llvm_control.rs`: `for_each`（compact `string`）で `latin1` 分岐をループ外へ移動し、Latin-1（`i8` ロード + `zext`）と UTF-16（`i16` ロード）の 2 ループへ特殊化した。
  - `src/fusion_law.rs`: `String.chars` 融合ループがインデックスを使わない場合に `ForEach` へ直接変換する経路（`build_string_unit_for_each`）を追加した。
- **FP-K03 / FP-K04 (`String.split` 遅延 SIMD 走査と `String.__find_from` 8 バイト SWAR)**:
  - `src/fusion_law.rs`: `rewrite_split_for_range_to_for_each` を追加し、`String.split` 後の `ForRange`（`Array.mapr |> Array.filter |> Array.sum` 等）を `ForEach` へ変換してゼロ確保の遅延走査（`try_defer_split_loop`）へ直結した。
  - `src/llvm/emitter_expr.rs`: `emit_split_scan_loop` を 64 バイト SIMD チャンクの `u64` ビットマスク走査（`cttz.i64` + `mask & (mask - 1)`）へ更新し、`try_emit_fast_string_find_from` に単一バイト Latin-1 向け 8 バイト Mycroft SWAR 高速経路を追加した。
- **FP-K11 (`String.join` / `String.concat` プロデューサ直結)**:
  - `src/llvm_strings.rs`: ストリーミング結合を `String.concat`（区切りなし）へ拡張し、`fusion_law::is_string_join_fn` / `is_string_concat_fn` を共有した。
  - `src/fusion_law.rs`: `Producer::Builder` 向け `Consumer::StringJoin`（`$accum.__string_append` / `$accum.__string_fit`）を追加し、構造的 `DropTiming` 解析により `Iter.map` 等の非観測ドロップを持つイテレータも安全に融合できるよう拡張した（`Arc` 等の観測可能ドロップを持つクロージャは従来どおり E4 で保護される）。
- **実測結果 (`benchmarks/styles/strings/Main.tz`, `N=200000`, `reps=500`, `-O3`, Apple Silicon)**:
  - `upper`（基準 `imp_upper`: `0.08s`, `1,436.8M` inst）: `fp_chars_count` `0.08s`（1.00x, `1,436.8M` inst, 1.00x）、`fp_chars_filter` `0.08s`（1.00x, `1,436.8M` inst, 1.00x）、`fp_iter_chars` `0.08s`（1.00x, `1,436.8M` inst, 1.00x）。中間確保 0 回。
  - `split`（基準 `imp_scan`: `0.38s`, `6,165.8M` inst）: `fp_split` `0.22s`（0.58x, `2,822.6M` inst, 0.46x, 中間確保 0 回）、`fp_split_ranges` `2,690.1M` inst（0.44x, 中間確保 0 回）。
- **回帰テストと検証**:
  - `tests/fusion_law.rs`: `ps11_string_chars_hoist_split_fusion_find_swar_and_join_producers` を追加し、Native / Wasm32 `-O0`・`-O3` で実行検証した。
  - `node tests/compact_strings.mjs target/debug/tsuzuri`: 全 6 ビルド（Native/Wasm32 `-O0`/`-O3`・wasm-simd128 `-O0`/`-O3`）全件通過。
