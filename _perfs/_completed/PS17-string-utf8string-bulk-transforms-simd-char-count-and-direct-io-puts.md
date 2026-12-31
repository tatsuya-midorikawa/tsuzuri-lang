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
| 状態 | done |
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

- [x] `IO.puts` ループの追加ヒープ確保が **0 回**になり、マルチスレッド出力テスト（`io.mjs`）で行割れが発生しない。
- [x] ASCII・Latin-1（`0x80..0xFF`）・マルチバイト UTF-8・サロゲート境界外の全テスト（`compact_strings.mjs`）が通過し、`String.replace`／`Utf8String.of_string`／`char_count` のスループットが向上する。

## 実装と検証（2026-12-31）

- **Phase 1（FP-K05〜K08）**:
  - `std/String.tz`: 1 文字単位の `append_range` を廃止し、`replace_multi`（32 件以下は `String.slice` + `String.__join`、33 件以上は `String.to_u16` + `Vec.extend_slice`）と空針 `replace` を一括スパンコピーへ置き換え。`repeat` を指数倍化（`count <= 2` 直接経路＋二分累乗）へ変更し剰余演算を除去。`trim`／`trim_start`／`trim_end` に空白なし・空文字列の即時返却を追加。`has_pfx` に等長比較と先頭／末尾即時拒否、`has_sfx` に `String.__find_from` のブロック比較を適用。`lower`／`upper` に短 ASCII スタック経路と `Utf8String` SIMD 変換（孤立サロゲートは UTF-16 フォールバック）を実装。
  - `std/Format.tz`: `scalars` のコード単位読み取りを 1 回へ集約し、`pad` に幅早期終了・片側連結・中央揃え 1 回確保を適用。整数直接フォーマットは既存の `@tz.integer.pairs`（Digits100）テーブルの保持を回帰テストで検証。
- **Phase 2（FP-K09、FP-K10、FP-K17）**:
  - `std/Utf8String.tz`: `count_chars` を 64 B／16 B `i8ux16` SIMD＋8 B `Bytes.load_u64_le` SWAR＋`Int.count_ones` 非継続バイト集計へ置き換え。`has_pfx`／`has_sfx` をバイトスライス比較、`chars` に ASCII 高速経路、`trim*` に即時返却、`lower`／`upper` に `i8ux16` SIMD 一括変換、`repeat` に `Vec.extend_within` 指数倍化コピーを実装。
  - `std/IO.tc`: `try_output` で空文字列直接出力と 512 B スタックバッファ UTF-8 エンコード＋`'\n'` 追記＋`Utf8String.try_borrow`＋`IO.__write` により 511 バイト以下の出力で追加ヒープ確保 0 回・1 回のアトミック書き込みを実現し、長文字列でも `text + "\n"` の一時連結確保を除去（`src/runtime/io.c` の既存の `TZ_IO_LOCK`＋`fflush`＋`write` アトミック経路をそのまま活用）。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `tsuzuri fmt --check`（`std/String.tz`, `std/Utf8String.tz`, `std/Format.tz`, `std/IO.tc`）: 全 4 ファイル通過
  - `sh scripts/check-runtime-includes.sh`: 通過（74 files）
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過
  - `cargo nextest run --locked --lib -E 'test(/stdlib|honors_the_exact_specialization_limit/)'`: 全 12 件通過
  - `cargo test --locked --test suite_stdlib ps17_`: 全 2 件通過（Native／Wasm32、`-O0`／`-O3`）
  - `cargo nextest run --locked --test suite_stdlib -E 'test(/ps17_|compact_strings|display_parse|std_argument_order/)'`: 全件通過（注: `strings` 内の既存 4 件 `pr39`・`pr40`・`pr44`・`gd67` はベース `19371684d` 由来で Native `-O3` のみ失敗することを未変更ベースバイナリで確認済み）
  - `node tests/compact_strings.mjs target/debug/tsuzuri`: 全 6 ビルド（wasm32／wasm32+simd128／native、`-O0`／`-O3`、17 probes x 900 pairs）通過・リーク 0
  - `node tests/io.mjs target/debug/tsuzuri`: PS17 ゼロ確保 `IO.puts` ループおよび 4 スレッド 1,000 行同時出力アトミック性テスト（`-O0`／`-O3`）を含め全件通過
- **更新した文書**: なし（公開 API・仕様変更なし。共有ホットスポット文書はバッチトレイン統合時に更新）
- **変更したファイル**: `std/String.tz`, `std/Utf8String.tz`, `std/Format.tz`, `std/IO.tc`, `tests/compact_strings.rs`, `tests/strings.rs`, `tests/io.mjs`, `_perfs/_completed/PS17-string-utf8string-bulk-transforms-simd-char-count-and-direct-io-puts.md`
