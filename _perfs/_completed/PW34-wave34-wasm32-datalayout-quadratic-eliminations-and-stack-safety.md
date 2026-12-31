# PW34: Wave 34: `wasm32` `datalayout` 正当性修正、10〜14,000 倍の 2 乗劣化・部分走査・読み取りキャプチャ解消、および再帰スタック安全性（フェーズ 1：7 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW34 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 1：32 ビット整列 UB の最優先修正と破綻的 $O(N^2)$／スタック枯渇の根絶） |
| 優先度 | P0（`wasm32` の不正 `align 8` UB を修正するとともに、`table/read-capture` 14,000 倍・`push-append` 1,400 倍・`fuse-pick` 760 倍・`format-fold` 74 倍・`callback/param-direct` 13 倍・素朴再帰のスタック枯渇を一挙に解消する最優先 Wave） |
| 規模 | XL（子チケット 7 件：`GE17` S・`PS01` L・`PS02` L・`PS03` M・`PS04` L・`PS05` L・`PM36` M。対象提案 18 件） |
| 依存 | ([PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md)), [GE17](../../_features/_completed/GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md), [PS01](PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md), [PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md), [PS03](PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md), [PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), [PS05](PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md), [PM36](PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md) |
| 後続 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md), [PW36](../PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[GA28](../../_features/_completed/GA28-macos-realloc-doubling-retains-freed-large-blocks.md)・[PR68](PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md)・[PR69](PR69-self-tail-loop-normalization-before-analyses.md)・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md) |
| 子チケット | GE17, PS01, PS02, PS03, PS04, PS05, PM36 |
| 状態 | done（2026-12-31） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 1 および §1.1 優先着手項目に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`PS01` のループ中一時容量最大 2 倍／幾何平均約 1.5 倍は D-76 実測提示承認、`PM36` の仮想スタック予約既定値と CLI／マニフェスト設定は要承認。残る 5 件は承認不要） |
| 主な影響ファイル | `src/llvm.rs`, `src/llvm_split.rs`, `src/llvm_simplify.rs`, `src/llvm_strings.rs`, `src/self_tail.rs`, `src/fusion_law.rs`, `src/call_specialization.rs`, `src/runtime/tzroutine.c` |

## 実装者向け早見

- このチケットは **Wave 34（フェーズ 1：最優先の正当性修正と 10 倍超〜14,000 倍超の破綻的ボトルネック解消）** の親チケットです。
- 先頭で **`GE17`（全 IR・分割 CGU への `target datalayout` 出力）** を着地させて `wasm32` の 4 バイト境界ポインタ `align 8` UB と 64 ビット環境の `align 4` 低下を解消した上で、関数型記述で桁違いの劣化を起こしている 6 領域（`PS01` 累積ビルダ昇格、`PS02` TRMC・借用リスト残りビュー末尾ループ、`PS03` 所有配列 `[v, ..rest]` ゼロコピー転送、`PS04` ランダムアクセス添字変換ビュー融合＋残余トラップ検査ループ、`PS05` 多引数クロージャ直接エントリ＋借用キャプチャ＋`own` 無しコールバック特殊化、`PM36` 仮想スタック予約拡大）を実装します。

## 目的

1. `--target wasm32` のオフセット 4 ポインタにおける `align 8` 未定義動作を根絶し、全ターゲットの省略アラインメントを適正化する。
2. `benchmarks/styles` で **10 倍以上遅いバリアント（`-O3` 実行時間で現在 9 件、最大 14,470 倍）を 0 件**にする。
3. 借用リスト走査再帰・TRMC 再帰・深い木構造再帰でのスタックオーバーフローを解消する。

## 着手条件と停止条件

- **着手条件**: `GE17`・`PS02`・`PS03`・`PS04`・`PS05` は承認不要で即着手可能。`PS01` と `PM36` は試作ブランチで `max_rss` 実測値を取得して承認を確認する。
- **停止条件**: `PS01` で右辺自己参照や上限付き WASM ヒープの OOM 境界が変わるケースが見つかった場合は該当形を対象外に絞り、`PS04` でプロデューサのトラップ発生位置が 1 件でも変化した場合は残余トラップ検査ループの脱出エッジ網羅を修正するまでマージしない。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [GE17](../../_features/_completed/GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md) | コード生成正当性 | 単一 IR および全分割 CGU 先頭への `target datalayout` 出力（`target triple` 非出力） | FP-M02 | P0 | S | 不要 |
| [PS01](PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md) | アキュムレータ変換 | 配列連結・文字列連結／補間（手続き型含む）・`List.cons`+`rev` の容量倍増ビルダ自動昇格 | FP-A01, FP-A02, FP-L06, FP-H04（昇格部） | P0 | L | 要承認 |
| [PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md) | 再帰ループ化 | TRMC・結合的整数演算アキュムレータ変換・`ref [\|T\|]` 残りビュー自己末尾ループ化 | FP-A04（1・2）, FP-A05, FP-E01 | P0 | L | 不要 |
| [PS03](PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md) | パターンマッチ | 最終使用所有配列 `[v, ..rest]` のゼロコピー基底ポインタ＋オフセット転送 | FP-A07 | P0 | M | 不要 |
| [PS04](PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md) | ストリーム融合 | `take`/`skip`/`rev`/`last`/`[k]`/`map2` の添字ビュー融合、早期終了残余トラップ検査、`StringLength` 証明 | FP-A06, FP-D05, FP-D09, FP-H21 | P0 | L | 不要 |
| [PS05](PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md) | クロージャ・特殊化 | 2〜4 引数直接エントリ、非エスケープ読み取りキャプチャ借用化、`BorrowOperand` コールバック特殊化 | FP-A03, FP-C01, FP-C02, FP-C03 | P0 | L | 不要 |
| [PM36](PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md) | ランタイム・スタック | メインスレッドおよび再帰 `tzroutine` の仮想スタック予約サイズ拡大と設定オプション（`ci:full`） | FP-A04（3）, FP-L11 | P1 | M | 要承認 |

## 仕様・レーン構成（G70）

- **Lane 1（IR ヘッダ＆クロージャ特殊化）**: `GE17` → `PS05`（`src/llvm.rs`、`src/llvm_split.rs`、`src/call_specialization.rs`、`src/closures.rs`）
- **Lane 2（ストリーム融合）**: `PS04`（`src/fusion_law.rs`）
- **Lane 3（再帰＆所有配列パターン）**: `PS02` → `PS03`（`src/self_tail.rs`、`src/llvm_control.rs`）
- **Lane 4（ビルダ昇格＆スタック予約）**: `PS01`、`PM36`（`src/llvm_simplify.rs`、`src/llvm_strings.rs`、`src/runtime/tzroutine.c`）

## 決定事項

- **D1（`GE17` の `target triple` 非出力）**: Clang の `-Woverride-module` 警告を防ぐため `target triple` は出力せず、固定表による `target datalayout` のみを全 CGU 先頭へ出力し、同梱 Clang との一致テストを設ける。
- **D2（`PS01` による Mach-O 1 MiB 文字列問題のコンパイラ側解決）**: ランタイム側での切り上げ確保は GA28 の RSS 削減効果を損なう恐れがあるため採用せず、`PS01` の文字列ビルダ昇格を手続き型 `let mut s` ループにも適用して再確保回数を $O(\log N)$ に削減することで解決する。
- **D3（`PS02` の `ref [|T|]` ABI 維持）**: `ref [|T|]` の値渡し 24 B 化は `Maybe<ref [|T|]>` を 8 B → 32 B に肥大化させるため行わず、`self_tail.rs` 規則 6 の関数内ループ変換で解決する。

## 受け入れ条件

- [x] 子チケット 7 件すべてが完了して `_completed/` へ移動され、`wasm32` のオフセット 4 ポインタ `align 8` が 0 件になる。
- [ ] `table/read-capture`・`push-append/fold-append`・`format-fold/fold-interp`・`fuse-pick/*`・`fuse-slice/*`・`callback/param-direct`・`lists/sum-rec` の `-O3` 時間比がすべて **1.20 以下**に到達する。**未達**。`lists/sum-rec` は命令数比 2.54（所有リストを 1 要素ずつ取り出す費用。`PS21` が扱う）、`table/read-capture` は時間比 1.14〜1.20（計測の中央値の範囲。上限は基準値に達している）である。ほかのバリアントの値は各子チケットの計測の節にある。
- [x] `PM36` を含むため `ci:full`（5 ホスト＋WASM）およびローカル T2・`check-pr-ready.mjs` が全件通過する。

## 完了の記録（2026-12-31）

- 子チケット 7 件を、`PW33`・`PW35` の 7 件と合わせて 1 つのバッチトレインで実装した（1 チケット 1 コミット）。
- `PS01` の一時容量（最大 2 倍）と `PM36` の既定値（メインスレッド 256 MiB、上限が不明な tzroutine 8 MiB）は、依頼時の委任に基づいて決めた。根拠の実測値は各チケットの決定事項にある。
- 未達の項目は、`lists/sum-rec` を `PS21`、`fn2/chosen`・`fn2/strategy` を `PS06` が引き継ぐ。
