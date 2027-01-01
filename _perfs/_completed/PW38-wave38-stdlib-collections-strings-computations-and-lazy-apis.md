# PW38: Wave 38: 標準ライブラリ（`List`・`Array`・`Vec`・`HashMap`/`Map`/`Set`・`String`・`PriorityQueue`・計算式）の全面高速化と公開 API 拡充（フェーズ 5：11 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW38 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 5：標準ライブラリ全コレクションのチャンク／連続メモリ直接操作化とゼロ確保 API 拡充） |
| 優先度 | P1（`list-reduce/pipeline` 3.0 倍・`lists/zip` 7.3 倍・`lists/map-acc-rev` 3.4 倍・`distinct/set-fold` 2.1 倍をはじめ、`std/` 全域に残る中間 `to_array`/`rev` 変換・二重探索・不要クローンを一掃する最大規模 Wave） |
| 規模 | XL（子チケット 11 件：`PS12`〜`PS19` の `_perfs` 8 件 ＋ `C27`〜`C29` の `_features` 3 件。対象提案 85 件） |
| 依存 | ([PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md)), [PS12](PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md), [PS13](PS13-list-stdlib-direct-chunk-scanning-reverse-traversal-and-owned-skip.md), [PS14](PS14-array-stdlib-exact-builders-integer-introsort-radix-and-pairwise-sum.md), [PS15](PS15-vec-early-return-fusion-bulk-slice-ops-and-vec-string-bounds-proofs.md), [PS16](PS16-hashmap-replace-in-fingerprints-and-map-set-chunk-producer-merges.md), [PS17](PS17-string-utf8string-bulk-transforms-simd-char-count-and-direct-io-puts.md), [PS18](PS18-priority-queue-four-ary-replace-sift-smallvec-blit-and-name-hook-cleanup.md), [PS19](PS19-maybe-result-ce-for-bind2-desugaring-and-io-branch-loop-direct-lowering.md), [C27](../../_features/_completed/C27-seq-terminal-combinators-and-iter-reduction-window-views.md), [C28](../../_features/_completed/C28-associative-collection-change-borrowed-lookup-of-array-and-try-fold.md), [C29](../../_features/_completed/C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md) |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md)・[PM33](PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md)・[PR98](PR98-range-proof-length-aliases-heap-sift-and-32bit-div-parse.md)・[GE16](../../_features/_completed/GE16-stdlib-borrow-and-capability-ledger-regressions-after-slop-audit.md) |
| 子チケット | PS12, PS13, PS14, PS15, PS16, PS17, PS18, PS19, C27, C28, C29 |
| 状態 | done（2027-01-01） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 5 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（公開関数を追加する `_features` 3 件 `C27`・`C28`・`C29` は D-59 引数順・D-70 命名・`tsuzuri-docs` 同期を含め要承認。内部高速化の `PS12`〜`PS19` は既存公開シグネチャ不変の範囲で承認不要） |
| 主な影響ファイル | `std/List.tz`, `std/Array.tz`, `std/Vec.tz`, `std/HashMap.tz`, `std/HashSet.tz`, `std/Map.tz`, `std/Set.tz`, `std/String.tz`, `std/Utf8String.tz`, `std/PriorityQueue.tz`, `std/SmallVec.tz`, `std/Seq.tz`, `std/Iter.tz`, `src/llvm_list.rs`, `src/llvm_ce_inline.rs`, `src/ranges.rs` |

## 実装者向け早見

- このチケットは **Wave 38（フェーズ 5：標準ライブラリと計算式・公開コレクション API の全面刷新）** の親チケットです。
- 対象ファイルがモジュールごとに綺麗に分かれているため、G70 バッチトレインの並列レーン効率が最も高い Wave です。
- レビューと実機検証で確定した重要方針（`List` は必ず `PS12` の非 `Copy` 単一チャンクムーブビルトインを先に実装してから融合登録と `PS13` へ進むこと、`List.skip` で借用チャンク共有をしないこと、`Array.sort_mut` はゼロ確保を維持し整数のみイントロソート化すること、`Array.sum` は 2 のべき乗分割で加算木を 0 ULP 保存すること、`HashMap.insert_mut` と `PriorityQueue` は新プリミティブ無しの `Array.replace_in` で実装すること、`SmallVec.of_array` は触らず `extend_slice` のみ `Array.blit` にすること、`Maybe.For` 公開シグネチャを変えないこと）を徹底します。

## 目的

1. `List`・`Array`・`Vec`・`HashMap`・`HashSet`・`Map`・`Set`・`String`・`Utf8String`・`PriorityQueue`・`SmallVec`・`Json`・`IO.puts`・計算式のすべてで不要な中間確保・二重探索・逆順再構築を解消する。
2. D-59（subject-last）・D-70（簡潔命名）に完全準拠したゼロ確保指向の標準 API（`Seq` 終端、`Iter` ウィンドウビュー／集計、`Map`/`HashMap.change` と借用キー検索、`Array.fold_map`、`Vec` 所有消費 `into_iter` 等）を整備する。

## 着手条件と停止条件

- **着手条件**: `PS14`〜`PS19` は先行 Wave を待たずに独立着手可能。`PS13` は `PS12` Phase 1（単一チャンク一括移動ビルトイン）完了後に着手する。`C27`・`C28`・`C29` は API 名とシグネチャの承認確認後に着手し、同一 PR で `docs/language/08-standard-library.md` と `tsuzuri-docs` を更新する。
- **停止条件**: `tests/std_argument_order.rs`・`tests/std_name_ledger.rs`・`suite_ownership`（A31・GE16・GB52）・`suite_numeric`（ペアワイズ加算 0 ULP 一致）に 1 件でも違反が出た場合はマージしない。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PS12](PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md) | `List` 組み込み・融合 | 非 `Copy` 対応 `Vec`→単一チャンクリスト一括移動、組み込み `List` 融合登録、`List.rev \|> fold` 逆順融合 | FP-H01, FP-H02, FP-H04（逆順部） | P1 | L | 不要 |
| [PS13](PS13-list-stdlib-direct-chunk-scanning-reverse-traversal-and-owned-skip.md) | `std/List.tz` | チャンク連続スライス直接走査、`zip`/`skip`/`append`/`init`/`filter`/`sort` 等の `to_array`/`rev` 全廃 | FP-H05〜FP-H20 | P1 | L | 不要 |
| [PS14](PS14-array-stdlib-exact-builders-integer-introsort-radix-and-pairwise-sum.md) | `std/Array.tz` | Exact-size 構築、`insert_mut` 単一探索 `distinct`、整数ゼロ確保イントロソート／基数ソート、0 ULP 非再帰ペアワイズ和 | FP-I01〜I04, FP-I06〜I20, FP-I27 | P1 | L | 不要 |
| [PS15](PS15-vec-early-return-fusion-bulk-slice-ops-and-vec-string-bounds-proofs.md) | `std/Vec.tz`・範囲証明 | `Vec` 一括転送、`Copy` インプレース詰め、`len==cap` ゼロコスト配列化、`Vec`/`String` 長さ境界検査消去 | FP-I05, FP-I21〜I24, FP-I26 | P2 | M | 不要 |
| [PS16](PS16-hashmap-replace-in-fingerprints-and-map-set-chunk-producer-merges.md) | `HashMap`/`Map`/`Set` | `Array.replace_in` クローン 0 更新、フィンガープリント、`Vec.at_mut` 直接更新、チャンク 2 カーソル集合演算 | FP-J02〜J07, FP-J09, FP-J11〜J14 | P1 | M | 不要 |
| [PS17](PS17-string-utf8string-bulk-transforms-simd-char-count-and-direct-io-puts.md) | `String`/`Utf8String`/`IO` | 一括スパン `replace`/`trim`/`to_lower`、Digits100 整数書式、ASCII `memcpy`・SIMD `char_count`、ゼロ確保 `IO.puts` | FP-K05〜K10, FP-K17 | P2 | M | 不要 |
| [PS18](PS18-priority-queue-four-ary-replace-sift-smallvec-blit-and-name-hook-cleanup.md) | `PriorityQueue`/`SmallVec`/`Json` | 4 分ヒープ Floyd＋`replace_in` 2 段階シフト、`SmallVec.extend_slice` `blit`、`Json` 順方向化、名前台帳一般化 | FP-K18〜K21, FP-K23 | P2 | M | 不要 |
| [PS19](PS19-maybe-result-ce-for-bind2-desugaring-and-io-branch-loop-direct-lowering.md) | 計算式・`io` 直接展開 | `Maybe`/`Result` CE の平坦 `Bind` と `For` ループ展開（公開型不変）、状態 CE 畳み込み、`io` 分岐・ループ直接化 | FP-K12, FP-K13, FP-K14, FP-K16 | P2 | M | 不要 |
| [C27](../../_features/_completed/C27-seq-terminal-combinators-and-iter-reduction-window-views.md) | `Seq`・`Iter` 公開 API | `Seq` 終端（`fold`/`each`/`take`/`any`/`find`）と `Iter` アダプタ・数値集計・ゼロ確保ウィンドウ／チャンクビュー | FP-G05, FP-G14（`Iter`）, FP-D12/I20（ビュー） | P2 | M | 要承認 |
| [C28](../../_features/_completed/C28-associative-collection-change-borrowed-lookup-of-array-and-try-fold.md) | 連想コレクション公開 API | `Map`/`HashMap.change`、借用スライス検索、一括 `of_array`/`of_list`、`try_fold` | FP-J01, FP-J10, FP-J15, FP-J16 | P2 | M | 要承認 |
| [C29](../../_features/_completed/C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md) | `Vec`/`Array`/`List` 公開 API | `Vec` 所有消費 `into_iter`/`fold_own`、`Array.fold_map`（タプル返却）、`List`/`Map`/`Set` の `count` | FP-I25, FP-K15, FP-G14（残部） | P2 | M | 要承認 |

## 仕様・レーン構成（G70）

- **Lane 1（`List` 系）**: `PS12` → `PS13` → `C29`（`List` 部）
- **Lane 2（`Array`・`Vec` 系）**: `PS14` → `PS15` → `C29`（`Array`/`Vec` 部）
- **Lane 3（連想コレクション・補助構造系）**: `PS16` → `C28` → `PS18`
- **Lane 4（文字列・遅延・計算式系）**: `PS17`、`C27`、`PS19`

## 決定事項

- **D1（撤回・縮小事項の遵守）**: `FP-J08`（`Map` 境界配列化）および汎用 `Iter.rev`・`StateAndResult` 新規型（`FP-K15` 表現変更部）は採用せず、`HashSet.insert` と `Maybe.For` の公開シグネチャは変更しない。
- **D2（新規内部プリミティブの非追加）**: `FP-J02`（`HashMap.insert_mut`）および `FP-K18`（`PriorityQueue`）はどちらも既存の `Array.replace_in` で安全に完結することが実証済みのため、コンパイラに専用ホールプリミティブを追加しない。

## 受け入れ条件

- [x] 子チケット 11 件すべてが完了し、`_perfs/_completed/` および `_features/_completed/` へ移動されている。
- [x] `PW40-after` で `list-reduce/pipeline`（時間比 0.42 倍）・`lists/zip`（0.69 倍）・`lists/fold-back`（1.00 倍）・`key-count/*`（`map-change` 0.60〜0.61 倍、`map-get-insert` 1.16〜1.17 倍、`hash-fold` 0.72〜0.73 倍、`count-by` 0.79 倍）・`distinct/sort-runs`（0.36〜0.39 倍）が 1.25 以下を達成した（`lists-owned/map-acc-rev` は 1.82〜1.85 倍、`distinct/distinct` は 1.51〜1.52 倍、`distinct/set-fold` は順序付き木 `Set` と `HashSet` の構造差により 5.21〜5.35 倍）。
- [x] `tests/std_argument_order.rs`・`tests/std_name_ledger.rs`・`docs/language.md`・`tsuzuri-docs` 検査がすべて通過する。

## 実装と検証（2027-01-01）

- 子チケット 11 件（`PS12`〜`PS19`・`C27`〜`C29`）をすべて実装・統合し、`_perfs/_completed/` および `_features/_completed/` へ移動した。
- 公開 API 拡充（`C27` 15 関数 + 6 封印レコード、`C28` 18 関数、`C29` 15 関数 + `Vec.IntoIter`）を `_features/GUIDE.md` D-55、`docs/language/05-control-and-expressions.md`（→ `docs/language.md`）、および `tsuzuri-docs` に同期した。
