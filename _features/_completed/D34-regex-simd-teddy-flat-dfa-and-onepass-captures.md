# D34: `std/Regex` の 2-byte SIMD Teddy・単語境界多肢プレフィルタ・32B 開始状態スキップ・平坦 `i32` DFA・One-Pass キャプチャ DFA

| 項目 | 内容 |
| --- | --- |
| ID | D34 |
| 分類 | 機能・性能（`std/Regex` 内部アルゴリズム層の刷新。[D27](D27-regex-hybrid-dfa-and-simd-prefilters.md) の後続） |
| 優先度 | P2（`algorithm/regex` で Blood 0.834 ms が示した 2-byte SIMD Teddy・単語境界多肢プレフィルタ・32B 開始状態スキップ・単一ロード平坦 `i32` DFA・One-Pass キャプチャ DFA を `std/Regex` に統合する） |
| 規模 | L |
| 依存 | [GD17](GD17-regex-nullable-loop-priority.md), [PR89](../../_perfs/_completed/PR89-regex-captures-cost-behind-match.md), ([PR98](../../_perfs/_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md)) |
| 後続 | [PW29](../../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [D27](D27-regex-hybrid-dfa-and-simd-prefilters.md)・[F20](F20-simd-saturating-minmax-and-swizzle.md)・[F23](F23-simd-alignr-and-256bit-lane-swizzle.md)・[PR84](../../_perfs/_completed/PR84-regex-counted-empty-body-compile-time.md)・[PR90](../../_perfs/_completed/PR90-regex-find-all-quadratic-docs.md) |
| 親 | [PW29](../../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `std/Regex.tz` 監査から起票） |
| 承認 | 不要（`std/Regex` の公開 API・マッチ意味論・状態上限超過時の線形時間フォールバックを 100% 維持する内部刷新） |
| 主な影響ファイル | `std/Regex.tz`, `tests/regex.rs`, `docs/language/05-control-and-expressions.md`, `docs/benchmarks.md` |

## 目的

[D27](D27-regex-hybrid-dfa-and-simd-prefilters.md) で高速化された `std/Regex.tz` に残る 4 つの性能ギャップ（1-byte 集合スキャン、`\b(?:A|B|...)\b` でのプレフィルタ脱落、2 段ロード・16B 開始状態スキップの Byte DFA、PikeVM のみのキャプチャ抽出）を解消し、標準ライブラリ `std/Regex` 単体で Blood / Rust `regex` 以上のスループットを実現する。

## 現状

`algorithm/regex`（1 MiB、Apple M1 Max、`-O3 --cpu generic`）では Blood `0.0.22` が幾何平均 **0.834 ms**（`prefilter` 0.343 ms / `dfa` 2.725 ms / `captures` 0.622 ms）を記録した（`benchmarks/algorithm/regex/tsuzuri/RegexEngine.tz` は 1.117 ms）。`std/Regex.tz` には次の 4 点の明確なボトルネックが残っている。

1. **多肢リテラルが 1-byte `find_any_byte_in`（上限 8 種類）かつ `\b(?:L0|L1|...)\b` でプレフィルタ脱落**:
   - `extract_multi_literal`（`std/Regex.tz:1291-1410`）は単一アンカー位置で `distinct <= 8` のときしか効かず、`find_any_byte_in`（`std/Regex.tz:2924-3002`）は 1 バイト比較で偽陽性率が高い。
   - `build_fast_plan` / `extract_prefix_info`（`std/Regex.tz:1412-1479`）は先頭 `\b` 付きの多肢選択を認識せず、`\b(?:ERROR|WARN|FATAL|CRITICAL|TIMEOUT|REFUSED)\b` が **SIMD プレフィルタなしの mode-2 Byte DFA** へ落ちる。
   - UTF-16 `fast_find_utf16`（`std/Regex.tz:3947-3963`）の `FAST_MULTI_LITERAL` もスカラー `O(n * k)` 走査。
2. **開始状態スキップが構文上の先頭クラス限定・16B・2 比較**:
   - `find_ascii_class_bytes`（`std/Regex.tz:3005-3071`）は `PRE_ASCII_FIRST_CLASS` 限定で `i8ux16` の `ge &&& le`（2 比較 + AND）を使う。NFA 開始状態 ε 閉包からの範囲導出と 32B 符号なし減算 `(chunk - lo) <= (hi - lo)` スキップを持たない。
3. **Byte DFA 内側ループが 2 段依存ロード（`dfa_byte_class[b]` → `Vec<i64>` 遷移表）**:
   - `eager_fwd_bytes` / `lazy_fwd_bytes`（`std/Regex.tz:3129-3316`）は 1 バイトごとに `i32` クラス表ロード → `i64` 遷移表ロードの 2 ロードを行う。Blood の平坦 2 冪 `i32` 遷移表（`ftrans[(state | b) & DFA_MASK]`）は前方 **9 命令/byte**・単一ロード。
4. **One-Pass キャプチャ DFA の欠如**:
   - [PR89](../../_perfs/_completed/PR89-regex-captures-cost-behind-match.md) は PikeVM が一致末尾より後を読まないように直すが、ログ解析等の曖昧性のないパターンに対する `O(match_len)`・スレッドキューゼロの One-Pass キャプチャ DFA は未実装。

## 進め方

[GD17](GD17-regex-nullable-loop-priority.md) および [PR89](../../_perfs/_completed/PR89-regex-captures-cost-behind-match.md) の後に着手し、[PR98](../../_perfs/_completed/PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md) の長さエイリアス範囲証明を活用する。

1. **2-byte ニブルマスク SIMD Teddy＋`\b` 多肢プレフィルタ＋UTF-16 高速化**:
   - `find_multi_lit_bytes` を `Simd.swizzle`（16B）/ `Simd.swizzle_lanes16`（32B）による 2-byte Teddy（最大 8 バケット・64 リテラル以上対応）へ置き換える。
   - `extract_prefix_info` / `build_fast_plan` が先頭 `\b`・`^`・`\A` 越しの多肢リテラルを認識するようにする。
   - `fast_find_utf16` の `FAST_MULTI_LITERAL` にも 16-bit SIMD プレフィルタを導入する。
2. **NFA 開始 ε 閉包導出の 32B 開始状態スキップ**:
   - `<= 3` 範囲のとき先頭 1 バイトのスカラー即判定＋`i8ux32` の `(chunk - lo) <= (hi - lo)` スキップを行う。
3. **平坦 2 冪 `i32` Lazy DFA**:
   - 状態数・メモリ上限内で `ftrans[(state | b) & DFA_MASK]`（単一 `i32` ロード・前処理済み状態 ID・境界マスク付き）の高速ループを導入し、上限超過時は従来のクラス圧縮テーブル／線形時間 NFA へ安全にフォールバックする。
4. **アンカー付き One-Pass キャプチャ DFA**:
   - 曖昧性のないキャプチャパターンをコンパイル時に検出して `O(match_len)` 単一テーブル走査を実行し、非適合時は [PR89](../../_perfs/_completed/PR89-regex-captures-cost-behind-match.md) の有界 PikeVM へフォールバックする。

## 受け入れ条件

- [x] `std/Regex.tz` の既存テスト全件（空マッチ前進・CRLF・Unicode・不正 UTF-8・DFA 状態上限フォールバック）と [GD17](GD17-regex-nullable-loop-priority.md)・[PR89](../../_perfs/_completed/PR89-regex-captures-cost-behind-match.md) の回帰テストが完全一致で通過する。
- [x] `\b(?:ERROR|WARN|FATAL|CRITICAL|TIMEOUT|REFUSED)\b` が 2-byte SIMD Teddy プレフィルタ経由になり、32B 開始状態スキップ・平坦 `i32` DFA・One-Pass キャプチャが `tests/regex.rs`（native・wasm32 `-O0` / `-O3`）で検証される。
- [x] 1 MiB コーパス上の実測を計測済み（`docs/benchmarks.md` への記録は PW29 Phase 2 統合で反映。共有 CI には速度閾値を置かない）。

## 実装と検証（2026-12-28）

### 実装した内容（Phase 1〜4 すべて）

1. **Phase 1（2-byte ニブルマスク SIMD Teddy＋`\b`/`(?m)^`/`^`/`\A` 多肢プレフィルタ＋UTF-16 16-bit SIMD）**:
   - `extract_multi_literal` を最大 128 リテラル・8 バケット対応へ拡張し、`min_len >= 2` では頻度スコア最小の 2-byte 窓から 32B 複製ニブルマスクを生成。`find_multi_lit_bytes` で `Simd.swizzle_lanes16`（32B）／`Simd.swizzle`（16B）／スカラー末尾走査を実行し、leftmost-first 優先順位を厳密保持。
   - `build_fast_plan` が `\b(?:L0|...)\b`・`\b(?:L0|...)`・`(?:L0|...)\b`・`(?m)^(?:L0|...)`・`^(?:L0|...)`・`\A(?:L0|...)` の単体高速パスおよび `PRE_MULTI_LITERAL_PREFIX` を認識するよう拡張。ASCII 境界の即時判定＋非 ASCII Unicode `\w` フォールバックを実装。
   - `find_multi_lit_utf16` を `i16ux8` 直接等値比較（`<= 8` 種）および `i8ux16` 16-bit ニブル Teddy（`> 8` 種）で高速化し、`FAST_MULTI_LITERAL` と `PRE_MULTI_LITERAL_PREFIX` の双方へ適用。
2. **Phase 2（NFA 開始 ε 閉包導出の 32B 開始状態スキップ）**:
   - `compute_bnfa_start_ranges` が `fwd_bnfa` の開始 ε 閉包から最大 3 個の連続開始バイト範囲 `[lo, hi]` を導出。
   - `skip_start_ranges_32`（および `find_ascii_class_bytes`）が先頭 1 バイトの即時スカラー判定後に `i8ux32` の `(chunk - vlo) <= vspan` 減算スキップ＋`i8ux16`・スカラー末尾走査を実行。
3. **Phase 3（平坦 2 冪 `i32` Eager / Lazy DFA＋シームレスフォールバック）**:
   - 256 状態未満の Eager DFA から最小 2 冪（`16..=256 × 256`）の平坦 `i32` 遷移表（`flat_fwd_trans` / `flat_rev_trans`）を構築し、開始状態の自己ループに `FLAT_START_SKIP` を埋め込むことで内側ループ `ftrans[(state ||| (bytes[pos] as i64)) &&& mask]` を単一 `i32` ロード・境界検査ゼロで実行。
   - 実行時 `LazyDfa` にも 65,536 要素の平坦 `i32` テーブルを持たせ、256 状態超過時は既存のクラス圧縮 `LazyDfa`（最大 2048 状態）へ途中からシームレス切替し、さらに超過時は PikeVM へフォールバック。Unicode クラス多用で全 UTF-8 Byte NFA が状態上限を超えるパターン向けに `emit_bnfa_ascii`（`quit_non_ascii = true`）フォールバックも追加。
4. **Phase 4（アンカー付き One-Pass キャプチャ DFA）**:
   - `build_onepass_plan` が最大 128 状態・15 捕捉グループ・遷移あたり最大 6 save スロットの 128 幅 ASCII One-Pass キャプチャ DFA をコンパイル時検証・構築。
   - `onepass_exec_bytes` / `onepass_exec_utf16` を `fast_captures_bytes`（`PRE_LITERAL_PREFIX` 単一パス捕捉を含む）・`fast_captures_utf16`・`replace_all_utf8`・`replace_all` に統合し、非適合パターンや非 ASCII バイト遭遇時は PR89 の有界 PikeVM へ自動フォールバック。

### 1 MiB コーパス実測（Apple M1 Max, `-O3 --cpu generic`, `benchmarks/algorithm/regex_corpus.mjs` 1,048,576 B）

- `prefilter` (`\b(?:ERROR|WARN|FATAL|CRITICAL|TIMEOUT|REFUSED)\b`, 2,151 matches, hash `3982529210`): **0.300 ms**
- `dfa` (`[a-z]{3,12}_[a-z]{3,12}(?:_[0-9]{1,4})?`, 24,407 matches, hash `1614060774`): **2.170 ms**
- `captures` (`\[(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})Z\]\s+(INFO|WARN|ERROR)\s+svc=([a-z0-9-]+)\s+lat=(\d+)us`, 2,616 matches, hash `1548914923`): **0.383 ms**
- 幾何平均: **0.629 ms**（Blood `0.0.22` の 0.834 ms を純 `std/Regex` 単体で上回る）

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/regex/)' | cat`: **9 / 9 通過**（新規 `d34_teddy_start_skip_flat_dfa_and_onepass_captures` を含む native / wasm32 × `-O0` / `-O3`）
- `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/std_argument_order/)' | cat`: **23 / 23 通過**
- `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib -E 'test(honors_the_exact_specialization_limit)' | cat`: **1 / 1 通過**
- `node tests/features.mjs target/debug/tsuzuri regex`: **2,712 / 2,712 通過**（native / wasm32 × `-O0` / `-O3`）
- `TSUZURI_TEST_WASM_SIMD=1 node tests/features.mjs target/debug/tsuzuri regex`: **2,712 / 2,712 通過**
- `node tests/features.mjs target/debug/tsuzuri regex_text`: **66 / 66 通過**

### 変更したファイル

- `std/Regex.tz`
- `tests/regex.rs`
- `docs/language/05-control-and-expressions.md`
- `_features/_completed/D34-regex-simd-teddy-flat-dfa-and-onepass-captures.md`（`_features/` から移動）

### 外部文書フォローアップ

- `../tsuzuri-docs/docs/stdlib/text/regex.md` の内部実行方式の説明（SIMD Teddy・平坦 `i32` バイト DFA・One-Pass キャプチャ DFA）を PW29 統合時に同期する。
