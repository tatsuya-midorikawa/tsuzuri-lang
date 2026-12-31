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
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（compact string の内部レイアウトと公開 API シグネチャを維持した内部融合・特殊化） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/llvm_strings.rs`, `std/String.tz`, `std/Iter.tz`, `tests/compact_strings.mjs`, `tests/suite_stdlib.rs` |

## 実装者向け早見

- 文字列パイプライン（`String.chars`・`String.split`・`String.lines`・`String.join`）の 4 つのボトルネックを解消します。
  1. **FP-K01**: `String.chars`（および融合後の文字走査ループ）で毎文字 `String.code_unit_at` の内部で行われている compact string の幅タグ（1 B Latin-1 vs 4 B UTF-32）検査を**ループの外へ 1 回だけ移動（ホイスト）**し、1 B 連続配列ループと 4 B 連続配列ループの 2 分岐に特殊化する。
  2. **FP-K04**: Latin-1 経路の連続 `u8` ロード（`zext i8 to i32`）および UTF-32 経路の連続 `i32` ロードで、ASCII 文字クラス判定（数字・空白・英字範囲比較・カウント）が SIMD ベクトル命令（16〜32 文字並列比較）へ自動ベクトル化されるループ形に整える。
  3. **FP-K03**: `String.split sep text |> Array.fold ...`／`Array.filter ...`／`Array.map ...` および `String.lines text |> ...` で、部分文字列の配列 `[String]` と各要素 `String` ヒープブロックを事前生成せず、区切り検索ループから直接コンシューマ（またはゼロコピー借用ビュー／`String.sub` 遅延切り出し）へ融合する。
  4. **FP-K11**: `xs |> Array.map f |> String.join sep`（および `Iter`／`List` からの `join`）を融合コンシューマ終端として登録し、中間 `[String]` 配列を生成せず単一文字列ビルダへ直接追記する。

## 目的

1. `strings/chars-fold`（2.02〜2.18 倍 → 同等以下）および `strings/split-fold`（1.69〜1.79 倍 → 1.0 以下）の中間確保と 1 文字あたり分岐を除去する。
2. 要素を文字列フォーマットして `String.join` で結合する典型パイプラインの中間 `[String]` 配列確保を 0 回にする。

## 現状と計測

- `PS04`（FP-D05）で `String.chars |> Array.fold` の中間 `[char]` 配列確保が消えた後も、`String.code_unit_at` がループ内で毎反復タグビット検査とポインタ選択を行う限り、手書きのバイト／コードユニット走査に比べて分岐と命令数が残る。
- `String.split` は現在まず全トークンの新規 `String` と結果配列 `[String]` を構築するため、行数・単語数に比例したヒープ確保が発生する。

## 変えてはいけない意味

- Latin-1（`U+0000..U+00FF`、特に `0x80..0xFF` の符号なし拡張 `u8 -> char`）と UTF-32（`U+0100..U+10FFFF`）の双方で、全文字コード値が 1 ビットも変わらないこと。
- 空文字列 `""`・空区切り文字列 `sep == ""`・末尾区切り文字における `String.split` と `String.lines`（`\n` および `\r\n` 処理）の既存仕様を完全に維持すること。
- `String.join` の引数順（`String.join sep parts`、最後が `parts`、D-59）を変えないこと。

## 進め方

### Phase 1: `String.chars` 融合ループの幅タグ分岐ホイストと SIMD ベクトル化対応（FP-K01、FP-K04）
- `fusion_law.rs`／`llvm_strings.rs` で `String.chars` プロデューサを展開する際、ループ前に `is_latin1`（または 1 B／4 B データポインタ）を判定して 2 本の単純インデックスループに分岐させ、Latin-1 側の `u8` 範囲判定ループで SIMD ベクトル化を確認する。

### Phase 2: `String.split`/`lines` のストリームプロデューサ化と `String.join` ビルダ終端化（FP-K03、FP-K11）
- `String.split`／`String.lines` を `fusion_law.rs` のスキャン型プロデューサとして認識し、コンシューマが要素文字列をエスケープさせない場合は不要な配列・部分文字列確保を省く。
- `String.join` を融合終端として登録し、前段 `map` 出力を直接内部文字列ビルダへ書き込む。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `strings/chars-fold` と `strings/split-fold` の中間配列確保が **0 回**になり、`-O3` 時間比・命令数比が 1.05 以下になる。
- [ ] ASCII・Latin-1（`U+00E9` 等）・絵文字（UTF-32）・空文字列・空セパレータに対する `compact_strings.mjs` が全件通過する。
