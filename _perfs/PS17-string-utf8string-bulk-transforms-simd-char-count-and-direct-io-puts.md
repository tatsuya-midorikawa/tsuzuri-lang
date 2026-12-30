# PS17: `String`・`Utf8String` の一括スキャン変換・SIMD 文字数カウント・整数フォーマット直接書き込み、および `IO.puts` 非連結直接出力

| 項目 | 内容 |
| --- | --- |
| ID | PS17 |
| 分類 | 実行速度（標準ライブラリ `std/String.tz`・`std/Utf8String.tz`・`std/Format.tz`・`std/IO.tc` の文字列変換・出力高速化） |
| 優先度 | P2（`String.replace`・`trim`・`to_upper`/`to_lower` の 1 文字単位連結、`Utf8String` の UTF-8 境界数え上げ、および `IO.puts` ごとの改行連結文字列ヒープ確保を除去する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-K05、FP-K06、FP-K07、FP-K08、FP-K09、FP-K10、FP-K17） |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-K05, FP-K06, FP-K07, FP-K08, FP-K09, FP-K10, FP-K17 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（公開 API・文字コード仕様・標準出力のフラッシュ／スレッド単位アトミック性を維持した内部実装改善） |
| 主な影響ファイル | `std/String.tz`, `std/Utf8String.tz`, `std/Format.tz`, `std/IO.tc`, `src/runtime/io.c`, `tests/compact_strings.mjs`, `tests/io.mjs` |

## 実装者向け早見

- 文字列操作・フォーマット・標準出力に残っている不要な中間文字列確保と 1 文字ループ 7 件を解消します。
  1. **FP-K05**: `String.replace`（`replace_all`）で一致箇所をスキャンして出力長（またはスパン単位の `memcpy` 追記）を計算し、一致が 0 件のときは元文字列のクローン（または単一コピー）のみで即返却、複数一致時も 1 回のバッファ確保＋チャンク `memcpy` で構築する。
  2. **FP-K06**: `String.trim`・`trim_start`・`trim_end`・`starts_with`・`ends_with`・`contains`・`find` で、`String.chars` 配列を確保せず compact string の 1 B（Latin-1）／4 B（UTF-32）バッファを直接スキャン・ブロック比較し、空白が前後にない場合の `trim` 無駄走査も最小化する。
  3. **FP-K07**: `String.to_upper`・`to_lower` で Latin-1（特に ASCII のみ）バッファに対して同幅 1 B バッファを確保し、連続バイト変換（SIMD ベクトル化可能な範囲加算）で一括処理する。
  4. **FP-K08**: 文字列補間 `$"...{n}..."` および `Int.to_string`／`Format` で、整数→一時 `String` ヒープ確保→外側バッファへ再コピーの 2 段確保をやめ、2 桁ずつ引き出す 100 進テーブル（Digits100）でターゲットバッファ／スタック小バッファへ直接書き込む。
  5. **FP-K09 / FP-K10**: `String`（Latin-1 1 B ↔ UTF-8）の ASCII 高速パス一括 `memcpy`（全バイト `< 0x80` 判定をワード／SIMD 単位で行い、成立時は 1 回の `memcpy` で `String` ↔ `Utf8String` を相互変換、FP-K09）と、`Utf8String.char_count` での非継続バイト（`(b & 0xC0) != 0x80`）のワード／SIMD ポップカウント一括集計（FP-K10）。
  6. **FP-K17**: `IO.puts s`（`println`）が内部で `s + "\n"` の新規ヒープ文字列を毎回確保してから出力しているのをやめ、`s` のバイト列＋`'\n'` を `fwrite`／`writev`（同一 `flockfile` ロック内）で直接書き出してヒープ確保 **0 回**にする。

## 目的

1. `IO.puts` のヒープ確保回数を **0 回**にし、ログ・標準出力ループの確保負荷をなくす。
2. ASCII／Latin-1 主体の `String.replace`・`trim`・`to_lower`・`Utf8String` 相互変換・文字数カウントを `memcpy`／SIMD スピードへ引き上げる。

## 現状と計測

- `std/String.tz` の複数関数で文字検査や変換に 1 文字単位のループ／連結が使われており、また `IO.puts` ごとに `s.len + 1` バイトの一時文字列確保・解放が発生している。

## 変えてはいけない意味

- 非 ASCII（Latin-1 の `U+0080..U+00FF` が UTF-8 で 2 バイトになる点、および Unicode 大文字・小文字変換で幅が変わり得るケース）を ASCII 高速パスに誤って流さないこと（`0x80` ビット検査が全バイト `0` のときのみ 1:1 `memcpy` を使う）。
- `IO.puts` で複数スレッドから同時出力した際、本文 `s` と末尾 `'\n'` の間に別スレッドの出力が割り込まないこと（単一のロック区間または単一バッファ／`writev` で出力する）。
- `String`／`Regex` の最後のパラメータ名 `text`（`tests/std_argument_order.rs` 検査対象）を維持すること。

## 進め方

### Phase 1: `String` 直接バッファ操作（`replace`・`trim`・`find`・`to_upper`/`to_lower`）と整数直接フォーマット（FP-K05〜K08）
- `std/String.tz` と `std/Format.tz` の 1 文字ループ・一時整数文字列確保を、一括スパン `memcpy` と Digits100 直接書き込みへ置き換える。

### Phase 2: `Utf8String` ASCII 高速パス・SIMD `char_count` とゼロ確保 `IO.puts`（FP-K09、FP-K10、FP-K17）
- `std/Utf8String.tz` にワード／SIMD ASCII 判定一括コピーと非継続バイトカウントを実装し、`std/IO.tc`／ランタイムの `puts` を改行連結なし直接出力に変更する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test std_argument_order`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/io.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `IO.puts` ループの追加ヒープ確保が **0 回**になり、マルチスレッド出力テスト（`io.mjs`）で行割れが発生しない。
- [ ] ASCII・Latin-1（`0x80..0xFF`）・マルチバイト UTF-8・サロゲート境界外の全テスト（`compact_strings.mjs`）が通過し、`String.replace`／`Utf8String.of_string`／`char_count` のスループットが向上する。
