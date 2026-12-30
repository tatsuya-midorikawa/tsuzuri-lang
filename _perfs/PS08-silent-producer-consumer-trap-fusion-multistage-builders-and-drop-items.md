# PS08: 無トラップ生成側のトラップ許容コンシューマ融合、多段ビルダ終端、非 `Copy` 要素融合、および `flat_map` 融合拡大

| 項目 | 内容 |
| --- | --- |
| ID | PS08 |
| 分類 | 実行速度（`src/fusion_law.rs`・`src/effects.rs` による融合却下パイプラインの抜本解消） |
| 優先度 | P1（`fuse-trap/checked-fold` 2.04〜2.13 倍、`fuse-flat/collect-sum` 6.67〜6.94 倍、`fuse-build/filter-map` 2.40〜2.47 倍、および非 `Copy` 要素パイプライン・`String` 要素パイプラインの中間配列確保を一括解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md), ([PS09](PS09-horizontal-reduction-two-pass-filter-owned-array-reuse-and-simd-max.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-D01、FP-D02、FP-D03、FP-D04、FP-D06、FP-D07、FP-D10、FP-D13、FP-D27、FP-K02）・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[GD14](../_features/_completed/GD14-fused-output-allocated-before-producer-traps.md) |
| 親 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 担当提案 ID | FP-D01, FP-D02, FP-D03, FP-D04, FP-D06, FP-D07, FP-D10, FP-D13, FP-D27, FP-K02 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（FP-D01 は実行時ヒープ残量不足による動的 OOM のみを現行融合と同じく順序保証対象外とし、静的上界検査 `WasmHeapFits` はループ前に保持する設計について着手順で確認する。その他は意味論完全保存の内部融合拡大） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/effects.rs`, `std/Array.tz`, `std/String.tz`, `tests/suite_stdlib.rs`, `tests/features.mjs`, `tests/wasm_heap.mjs` |

## 実装者向け早見

- 現在 `src/fusion_law.rs` が保守的に融合対象外としている 10 種類の主要パイプラインを融合可能にします。
  1. **FP-D01（無トラップ生成側＋`Trap` 許容コンシューマ融合）**:
     - `FUSION_FORBIDDEN_FOLD` 定数自体は他箇所（プロデューサの `p_is_silent` 判定および多段中間ステージ検査）で共有されているため変更せず、**「長さがループ前に確定し、副作用・トラップ・確保を一切伴わない（`p_is_silent`）プロデューサ」の最終コンシューマ検査専用の `FUSION_FORBIDDEN_SILENT_CONSUMER`（`Trap` のみを除外し、可変参照書き込み `Mutate`・`IO`・`Diverge` は引き続き禁止）**を `src/effects.rs` に新設する。
     - `wasm32` の静的上界検査（`WasmHeapFits`、`docs/language/03-types-and-memory.md:89` および GD14）は融合後もループ開始前に残すことで、現行の融合と完全に同一の保証水準を保つ。
  2. **FP-D02 / FP-D03**: 2 段以上の配列生成パイプライン（`Array.map f |> Array.filter p |> Array.map g`、`Array.filter p |> Array.map g` 等）を単一の `Vec`（または exact-size）ビルダ終端へ多段融合し（FP-D02）、コンシューマ本体内に純粋な短命ヒープ確保（`String` 生成など）を含む `fold` もプロデューサが silent であれば融合対象に含める（FP-D03）。
  3. **FP-D04 / FP-D06 / FP-K02**: `flat_map`（`collect`）の内側プロデューサが配列スライス・`Array.init`・`Iter`・`Range`・`List`・`String.split` 等である 2 重ループ融合を拡大し、`fuse-flat/collect-sum`（6.67〜6.94 倍 → 同等）および文字列分割集計（FP-K02）の中間配列を除去する。
  4. **FP-D07 / FP-D27**: `scan`（累積配列生成）・`mapi`／`filteri`／`foldi`（融合カウンタ `idx` 引き回し）の多段融合を完全対応させる。
  5. **FP-D10 / FP-D13**: 非 `Copy` 要素（`String`・所有レコード・共用体）を流す中間ステージでのムーブ受け渡し＋途中トラップ時の未消費要素／ビルダ破棄ガード付き融合（FP-D10）、およびタプル 2 出力終端（`partition`・`unzip`）への前段プロデューサ融合（FP-D13）を実装する。

## 目的

1. オーバーフロー検査や境界検査を含む通常の算術 `fold`（`fuse-trap/checked-fold`）を無トラッププロデューサと単一ループへ融合する。
2. `filter |> map`、`map |> filter |> map`、`flat_map (...) |> sum`、`partition`、非 `Copy`（`String`）パイプラインの中間配列確保を **0 回**にする。

## 現状と計測

- `src/effects.rs:5475` の `FUSION_FORBIDDEN_FOLD` が `Trap` を禁じているため、コンシューマ側に 1 個でもチェック付き整数加算や配列添字アクセスがあると、前段が `Array.map (\x -> x)` のような完全無トラップの変換であっても融合が拒否される（`fuse-trap/checked-fold`: 時間比 2.04〜2.13）。
- また `Array.collect`（`flat_map`）→ `sum` は内側スライス／`init` が融合されず 6.67〜6.94 倍、`Array.filter |> Array.map` は 2.40〜2.47 倍かかっている。

## 変えてはいけない意味

- `FUSION_FORBIDDEN_FOLD` を使った**プロデューサ側**の無トラップ判定（`p_is_silent`）は絶対に緩めないこと（プロデューサもコンシューマも両方トラップし得るパイプラインを無条件融合すると、「本来プロデューサの要素 $j > i$ で先に起きるはずだったトラップより前にコンシューマの要素 $i$ のトラップが発火する」順序逆転バグになるため）。
- 可変参照キャプチャによる入力配列自身の書き換え（エイリアス変更）検査は一切緩めないこと。
- `wasm32` で中間配列サイズが静的上限を超える入力に対する `WasmHeapFits` トラップ（GD14）をループ前に維持すること。
- 非 `Copy` 要素融合（FP-D10）でループ途中にトラップが発生した際、生成済みビルダ要素および現反復の一時所有値がリークも二重解放も起こさないこと。

## 進め方

### Phase 1: `FUSION_FORBIDDEN_SILENT_CONSUMER` 導入と `WasmHeapFits` 事前検査付きコンシューマ融合（FP-D01、FP-D03）
- `src/effects.rs` に `FUSION_FORBIDDEN_SILENT_CONSUMER` を定義し、プロデューサ全段が `p_is_silent` かつ長さが事前確定している場合に限り最終コンシューマの `Trap`／短命 `Alloc` を許容する。
- `wasm32` ターゲットでは仮想中間配列サイズに対する `WasmHeapFits` 検査をループ前に出力する。

### Phase 2: 多段配列ビルダ終端・インデックス付きステージ・`flat_map`・`partition`/`unzip`・非 `Copy` 融合（FP-D02、FP-D04、FP-D06、FP-D07、FP-D10、FP-D13、FP-D27、FP-K02）
- `map`・`filter`・`filter_map`・`mapi`・`scan` の任意段チェインから単一配列／`partition` 2 配列／`fold` への融合を展開する。
- `flat_map` の内側プロデューサ（配列・スライス・`init`・`Range`・`String.split`）を内側ループへ展開し、非 `Copy` 要素の所有ムーブとドロップスコープを統合する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `fuse-trap/checked-fold`・`fuse-flat/collect-sum`・`fuse-build/filter-map` の中間配列確保が **0 回**になり、`-O3` 時間比・命令数比が 1.15 以下になる。
- [ ] 「プロデューサもトラップしコンシューマもトラップする 2 段パイプライン」ではプロデューサ側の先発トラップ順序が厳密に守られ、`wasm_heap.mjs`（GD14 回帰を含む）が全件通過する。
