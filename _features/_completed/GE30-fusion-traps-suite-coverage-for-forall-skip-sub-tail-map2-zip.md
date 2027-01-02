# GE30: `fusion_traps` スイートに、PS04 で融合される `Array.forall`・`skip`・`sub`・`tail`・`map2`・`zip` のトラップする入力を追加する

| 項目 | 内容 |
| --- | --- |
| ID | GE30 |
| 分類 | 検査漏れ（テストの不足。PS04 が融合する std 関数のパイプラインのうち 6 種類は、トラップする入力を融合後のコードで実行するテストがない） |
| 優先度 | P2（融合後のコードがトラップの位置や有無を変える不具合が入っても、現在のテストでは検出できない。`--trap-info` 付きのビルドは、PB57 の統合後は同じ融合を実行するが、融合されていることを検査するテストがないので、融合が無効になるデグレが入るとトラップ種別の検査は融合されない呼び出しを実行する） |
| 規模 | S |
| 依存 | [PS04](../../_perfs/_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md), [PB57](../../_perfs/_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) |
| 後続 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PR71](../../_perfs/_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)（融合則）・[PS08](../../_perfs/_completed/PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md)・[PS26](../../_perfs/_completed/PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS04 の追加修正（`fixup`）の報告の起票候補 3 と、PS04 の「レビュー指摘の修正（トラップする入力を実行する構成）」） |
| 承認 | 不要（テストの追加。コンパイラと標準ライブラリを変更しない） |
| 主な影響ファイル | `tests/features.mjs`, `tests/fixtures/fusion_traps/Main.tz`, `tests/fusion_law.rs` |

## 実装者向け早見

- PS04 のレビューで、std 関数のパイプラインがトラップする入力を、融合後のコードで実行するテストがないと指摘されました。原因は、トラップを検査するテストが `Domain.run` を使い、その構成では std 関数が展開されず融合されないことでした。
- PS04 は `tests/features.mjs` の `fusion_traps` スイートに、`Array.take`・`exists`・`find`・`get`・`last` の 5 つの関数を追加しました。`--trap-info` を指定しない `-O3` の構成で実行し、同じ構成の IR で融合を検査します。
- 同じ PS04 が融合する `Array.forall`・`skip`・`sub`・`tail` と、silent なプロデューサの `map2`（左右の入力）・`zip` には、この形のケースがありません。このチケットで追加します。
- PB57（統合済み）は、`--trap-info` 付きの `-O1`〜`-O3` のビルドでも融合を有効にしました。`fusion_traps` の `inspect` は PB57 で変更されていないので、`--trap-info` 付きの IR にも適用します。トラップ種別の検査が融合後のコードに対して実行されることを保証できます。

## 目的

1. PS04 が融合する std 関数のパイプラインのすべての種類について、トラップする入力が融合後のコードで実行され、トラップの有無と値が融合前と一致することをテストで保証する。
2. トラップ種別と位置の検査が、融合後のコードに対して実行されることをテストで保証する。

## 現状と計測

- PS04 の「レビュー指摘の修正」の記録（PB57 の統合前の動作である。PB57 の統合後は、`--trap-info` 付きの `-O1`〜`-O3` でも std 関数が展開されて融合される）:
  - 原因: 「`ps04_views_and_residual_loops_keep_values_and_traps` のトラップの検査は `Domain.run` を使う。テストランナーは `Domain.run` を含むモジュールを、トラップを報告する構成でビルドする。この構成では std 関数が展開されない（`can_expand_fn`）ため、`Array.map (\x -> 100 / x) xs |> Array.take 1` などは `-O3` でも融合されない呼び出しのまま実行されていた。」
  - 融合される構成: `--trap-info`・`--trap-mode return` を指定せず、`Domain.run` を使わないビルドの `-O3` である。
  - 追加したもの: `tests/fixtures/fusion_traps/Main.tz` に、配列を `ref [i64]` で受け取る `@inline(never)` の関数 5 つ（`mapped_take`・`mapped_exists`・`mapped_find`・`mapped_get`・`mapped_last`）と、エクスポート関数 5 つ（`std_take`・`std_exists`・`std_find`・`std_get`・`std_last`）。入力は `[5, 4, 3, 2, 1, 0]` の先頭 `n` 個で、`10 / x` は 6 番目の要素でゼロ除算になる。`tests/features.mjs` の `fusion_traps` に、値 9 ケース、トラップ 13 ケース、`inspect` を追加した。
  - `inspect`: native で実行する IR と、WebAssembly の `-O3` のモジュールと同じオプションで生成した IR について、5 つの関数に確保・解放・std 関数の呼び出し（`@tz.alloc`・`@tz.free`・`@tz.specialized`・`@tz.fn.Array`）がないことを検査する。
  - 制限: 「`--trap-info` を指定しないビルドではトラップ種別を取得できない。融合後のコードについて検査する内容は、トラップすること（終了コード、`RuntimeError`）と値である。トラップ種別の検査は、`--trap-info` 付きビルドが生成するコード（現在は融合されない呼び出し）に対して実行される。」
- 追加したケースが不具合を検出することの確認（PS04 の記録）: ビューの事前検査ループと残余ループを出力しないよう変更したコンパイラでは、`--trap-info` を指定しない `-O3` の WebAssembly で `std_take (6, 1)`・`std_exists (6, 2)`・`std_find (6, 2)`・`std_get (6, 0)` がトラップせずに値（2・1・2・2）を返し、`fusion_traps` は失敗する。同じコンパイラの `--trap-info` 付きビルドでは、4 ケースともゼロ除算が報告される。`--trap-info` 付きビルドだけを実行するテストでは、この不具合を検出できない。
- ケースがない形（PS04 の追加修正の報告）: `Array.forall`・`skip`・`sub`・`tail` と、silent な `P` の `map2`（左右）・`zip` の融合後のコードに、トラップする入力を与えるケース。
- これらの形の現在のテスト: `tests/fusion_law.rs` の `ps04_views_and_residual_loops_keep_values_and_traps` が、`skip_sum`（`Array.skip`）・`Array.sub`・`tail_sum`（`Array.tail`）・`Array.map2`・`Array.zip` の値と、`trap_forall`（`Array.forall`）を検査する。`trap_*` の関数がトラップしない入力の値は、融合後のコードで実行される（`values` のテスト）。トラップ種別の検査は `Domain.run` を使うテストに残っている。PB57 の統合後に、このテストが融合後のコードを実行するかどうかは IR で確認していない（未確認）。

## 変えてはいけない意味

- コンパイラ（`src/`）と標準ライブラリ（`std/`）を変更しない。追加したケースが失敗した場合は、不具合として別のチケットにする。
- `tests/fixtures/fusion_traps/Main.tz` の既存の関数の行番号を変えない（既存のトラップのケースが、位置 `103:5` などを期待値に持つ）。関数は末尾へ追加する。
- 共有 CI に速度のしきい値を追加しない。

## 進め方

### Phase 1: `--trap-info` を指定しない構成のケース
- `tests/fixtures/fusion_traps/Main.tz` の末尾に、`Array.map (\x -> 10 / x) xs` を `Array.forall`・`Array.skip k |> Array.sum`・`Array.sub start count |> Array.sum`・`Array.tail |> Array.sum` で読む `@inline(never)` の関数と、エクスポート関数を追加する。
- silent なプロデューサ（`Array.map (\v -> v + 1) xs`）を `Array.map2` の左入力・右入力と `Array.zip` の入力にし、コンシューマの側（`map2` の関数、`zip` の後の `fold`）がゼロ除算でトラップする関数を追加する。長さが異なる入力のトラップも含める。
- 各関数に、値のケースと、次のトラップのケースを追加する: プロデューサの要素がトラップする入力、位置または個数が範囲外の入力、その両方が成立する入力（プロデューサのトラップが先に起こること）。
- `inspect` の関数名の一覧に、追加した関数を含める。
- 追加したケースが不具合を検出することを、PS04 と同じ方法（事前検査ループと残余ループを出力しないよう変更したコンパイラで失敗すること）で確認し、結果をこのチケットに記録する。

### Phase 2: `--trap-info` 付きの IR の検査
- `--trap-info` 付きで生成した IR（`tests/features.mjs` の `traced` と同じオプションの `-O3`）にも `inspect` を適用する。トラップ種別と位置の検査（`traps` の第 3・第 4 要素）が、融合後のコードに対して実行されることを保証する。
- `inspect` のコメント（「The build with `--trap-info` that reports the kinds may keep the calls of the std functions.」）を、実装に合わせて更新する。

## テスト計画

- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`
- `TSUZURI_TEST_ALLOCATOR=small node tests/features.mjs target/debug/tsuzuri fusion_traps`
- `TSUZURI_TEST_WASM_TARGET=wasm64 node tests/features.mjs target/debug/tsuzuri fusion_traps`
- `TSUZURI_TEST_WASM_SIMD=1 node tests/features.mjs target/debug/tsuzuri fusion_traps`
- `cargo nextest run --locked --test suite_stdlib -E 'test(/fusion_law::/)'`

## 受け入れ条件

- [x] `fusion_traps` に、`Array.forall`・`skip`・`sub`・`tail`・`map2`（左入力がプロデューサ、右入力がプロデューサ）・`zip` の 7 つの形の関数があり、それぞれ値のケースが 1 件以上、トラップのケースが 2 件以上ある。
- [x] 追加した関数が `inspect` の対象に含まれ、`--trap-info` を指定しない `-O3` の IR に確保・解放・std 関数の呼び出しがない。
- [x] 追加したトラップのケースが、native（`clang -O0`・`-O3`）と WebAssembly の `-O0`・`-O3` で、融合しない構成と同じ入力でトラップする。
- [x] 事前検査ループと残余ループを出力しないよう変更したコンパイラで、追加したケースの 1 件以上が失敗することを確認し、失敗したケース名をこのチケットに記録する。
- [x] `--trap-info` 付きの `-O3` で生成した IR に `inspect` を適用し、既存の 5 つの関数と追加した関数のすべてで、確保・解放・std 関数の呼び出しがない。
- [x] `tests/fixtures/fusion_traps/Main.tz` の既存の関数の行番号が変わらず、既存のケースが期待値を変更せずに通過する。

## 実装と検証（2027-01-02）

- **Phase 1・Phase 2 の実装内容**:
  - `tests/fixtures/fusion_traps/Main.tz` の既存の 160 行を変更せず、末尾へヘルパ `shifted` と 7 つの `@inline(never)` 関数（`mapped_forall`・`mapped_skip`・`mapped_sub`・`mapped_tail`・`mapped_map2_left`・`mapped_map2_right`・`mapped_zip`）および対応するエクスポート関数（`std_forall`・`std_skip`・`std_sub`・`std_tail`・`std_map2_left`・`std_map2_right`・`std_zip`）を追加した。
  - `tests/features.mjs` の `fusion_traps` に値のケース 11 件・トラップのケース 21 件（プロデューサのゼロ除算、範囲外・長さ不一致、両方成立時にプロデューサのトラップが先になるケース）を追加した。
  - `fusion_traps.inspect` の対象を 12 関数へ拡張し、`--trap-info` を指定しない `-O3` IR に加えて、`--trap-info -O3 --emit llvm` で生成した `traced` 相当の IR にも `inspect` を適用して、古いコメントを更新した。
- **チケット記述との差分・補足**:
  - `Array.zip xs (Array.map (\v -> v + 1) ys) |> Array.fold (10 / b を含む関数) 0` では、1 段目の `Array.map` は `Array.zip` へ融合されるが、2 段目の `Array.zip` 展開後の式が境界検査による `Effect::Trap` を持つため、`Trap` を持つ `Array.fold` との融合は `E3` で不成立となる。このため `mapped_zip` は `tests/fusion_law.rs` の `zip_right` と同じ silent な `Array.fold` で両段を 0 確保へ融合し、畳み込み結果に対する `1000 / s` でゼロ除算と長さ不一致の順序（長さ不一致が先に `assertion failed` となること）を検査する形にした。
- **不具合検出の確認（一時ミューテーション）**:
  - `src/fusion_law.rs` でビューの事前検査ループ（`is_view && !p_is_silent`）と残余ループ（`residual_exits > 0` の 2 箇所）を無効化したコンパイラをビルドし、`tests/fixtures/fusion_traps` を `--target wasm32 -O3` で実行したところ、追加したケースのうち次の 4 件がトラップせず値を返して失敗した: `std_forall (6, 1) => 0`、`std_skip (6, 6) => 0`、`std_sub (6, 0, 2) => 4`、`std_tail (4, 0) => 18`。確認後に `git checkout -- src/fusion_law.rs` で変更を破棄した。
- **実行した検証コマンドと結果**:
  - `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`: `list_chunks` 4868 件・`fusion_traps` 31 件・`fusion_order` 5 件すべて通過
  - `TSUZURI_TEST_ALLOCATOR=small node tests/features.mjs target/debug/tsuzuri fusion_traps`: 31 件通過
  - `TSUZURI_TEST_WASM_TARGET=wasm64 node tests/features.mjs target/debug/tsuzuri fusion_traps`: 31 件通過
  - `TSUZURI_TEST_WASM_SIMD=1 node tests/features.mjs target/debug/tsuzuri fusion_traps`: 31 件通過
  - `cargo nextest run --locked --test suite_stdlib -E 'test(/fusion_law::/)'`: 通過
- **更新した文書**: なし（テストのみの追加）。
- **変更したファイル**: `tests/fixtures/fusion_traps/Main.tz`, `tests/features.mjs`, `_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md`。
