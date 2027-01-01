# PS20: `Seq` 遅延パイプラインの静的ステートマシン脱仮想化、`step` 出力スロット渡し、`List.to_seq` チャンク遅延走査、および `Seq.to_array` 容量予約

| 項目 | 内容 |
| --- | --- |
| ID | PS20 |
| 分類 | 実行速度（遅延シーケンス `std/Seq.tz` のクロージャ間接呼び出し・毎要素ヒープ確保・先行 `to_array` コピーの解消） |
| 優先度 | P1（`lazy/seq-*` で 1 要素進むごとに仮想 `step` クロージャ呼び出しと状態ボックス更新が発生し、`List.to_seq` が最初にリスト全体を配列へコピーして遅延性を失っている問題を解消する） |
| 規模 | L |
| 依存 | ([C27](../../_features/_completed/C27-seq-terminal-combinators-and-iter-reduction-window-views.md)) |
| 後続 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-G01、FP-G02、FP-G03、FP-G04、FP-G06）・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[C27](../../_features/_completed/C27-seq-terminal-combinators-and-iter-reduction-window-views.md) |
| 親 | [PW39](PW39-wave39-seq-devirtualization-recursion-reuse-and-allocator-caches.md) |
| 担当提案 ID | FP-G01, FP-G02, FP-G03, FP-G04, FP-G06 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（`Seq<'a>` の公開型と線形 1 回消費・遅延意味論を維持した内部表現・コンパイラ脱仮想化改善） |
| 主な影響ファイル | `std/Seq.tz`, `std/List.tz`, `std/Array.tz`, `src/check.rs`, `src/check/builtins.rs`, `src/capabilities.rs`, `src/pinned_rules.rs`, `src/effects.rs`, `src/polymorph.rs`, `src/polymorph/specializer.rs`, `src/ownership/checker_body.rs`, `src/ownership/call_facts.rs`, `src/llvm_concurrency.rs`, `src/llvm.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_bulk.rs`, `src/llvm_simplify.rs`, `docs/language/05-control-and-expressions.md`, `tests/iteration_protocol.rs`, `tests/std_name_ledger.rs` |

## 実装者向け早見

- 現行言語仕様（線形 1 回消費・オペーク型 `Seq<'a>`）を維持したまま、`std/Seq.tz`・`std/Array.tz`・`std/List.tz` に残っている 5 つの性能ギャップを解消します。
  1. **FP-G01（非エスケープ `Seq` パイプラインの静的ステートマシン脱仮想化）**:
     - `Array.to_seq`・`List.to_seq`・`Seq.unfold`・`Seq.of_iter` から始まり、`Seq.map`・`filter`・`take` を経て `Seq.fold`・`each`・`any`・`find`・`to_array`・`for v in seq` で直後に消費される非エスケープ `Seq` パイプラインを、`src/llvm_simplify.rs` でヒープ確保なしのスタック変数＋直接呼び出しへ静的脱仮想化する。
  2. **FP-G02（動的 `Seq` のインプレース状態更新 ABI）**:
     - 関数境界を越えて動的ディスパッチが必要な `Seq<'a>` についても、std 内部組み込み `Seq.__state_mut`（`ref 'e -> ref mut 'b -> Maybe<'a>`）と `Seq.__next_mut`（`ref mut Seq<'a> -> Maybe<'a>`）を追加し、1 回の状態ボックス確保上で状態をインプレース更新し、2 引数クロージャの `whole_entry` 直接呼び出しと `Seq` 値返却省略を実現する（反復中の追加ヒープ確保 **0 回**）。
  3. **FP-G03（`Seq.unfold` のタプル入れ替え解消と `List.to_seq` の真のチャンク遅延走査化）**:
     - `Seq.__state` のステップ戻り値順を `Maybe<('a * 'b)>` に揃えて `Seq.unfold` の毎要素タプル入れ替えを除去する。
     - `List.to_seq`／`List.to_seqr` で `List.to_array` による全要素先行コピーを廃止し、std 内部組み込み `List.__step_cursor` による `(chunk_ptr, slot, end)` の $O(1)$ 起動・要素ごと $O(1)$ チャンク遅延カーソルへ置換する。
  4. **FP-G04 / FP-G06（サイズヒント `hint: i64` による `Seq.to_array` 容量予約）**:
     - `Seq<'a>` の内部表現に `hint: i64`（既知上限または確定長、未確定は `-1`）を持たせ、`Array.to_seq`・`List.to_seq`・`Seq.map`・`Seq.take` がヒントを伝播し、`Seq.to_array` が `Vec.with_capacity` で初期容量を予約して段階的 `realloc` を防ぐ。

## 目的

1. 非エスケープの `Seq` パイプライン（`lazy/seq-*`）のヒープ確保を `fold` で **0 回**、`to_array` で **1 回**にし、`Iter`／`Array` 融合と同等の速度にする。
2. 動的に受け渡される `Seq<'a>` でも、要素反復中のヒープ確保回数を $O(N)$ 回から列挙開始時の **1 回**（または小状態スタック配置で 0 回）にする。
3. `List.to_seq xs |> Seq.take k` の計算量を $O(N)$ から **$O(k)$** に修正する。

## 現状と計測

- `List.to_seq` は長大なリストに対して先頭の数件しか読まない遅延用途でも最初に `O(N)` の配列確保・全コピーを行っていた。
- 動的 `Seq` コンビネータ（特に `flat_map`・`append`）は反復ごとにクロージャ呼び出しと状態詰め替えを行っている。

## 変えてはいけない意味

- **`Seq<'a>` の線形 1 回消費・オペーク意味論**（`docs/language/05-control-and-expressions.md`）: `Seq<'a>` は非 Copy・1 回消費限りの所有値であり、二重消費は `E1012`、内部フィールドへの外部アクセスは `E1022` とする。公開 API は既存のもの（`Seq.empty`・`once`・`defer`・`unfold`・`map`・`filter`・`take`・`of_iter`・`fold`・`each`・`any`・`find`・`to_array`・`Array.to_seq`・`Array.to_seqr`・`List.to_seq`・`List.to_seqr`）を維持する（チケット初版にあった F# 風再列挙可能 `ref Seq<'a>` や未承認の `Seq.append`/`flat_map` 追加は現行言語仕様と矛盾するため現行仕様に従う）。
- `List.to_seq`／`List.to_seqr` に借用リストを渡した際の借用寿命検査（`E1013`／`E1014`）を厳守すること。

## 進め方

### Phase 1: インプレース `step` ABI、`List.to_seq` チャンクカーソル、および `hint` 容量予約（FP-G02、FP-G03、FP-G04、FP-G06）
- std 内部組み込み `List.__step_cursor`・`Seq.__state_mut`・`Seq.__next_mut` を追加し、`Seq<'a>` に `hint: i64` フィールドを加えて `Seq.__state` のステップ戻り値順を `Maybe<('a * 'b)>` へ統一する。
- `std/Seq.tz`・`std/Array.tz`・`std/List.tz` をこれらへ移行し、`Seq.to_array` の `Vec.with_capacity` 容量予約と `List.to_seq`／`List.to_seqr` の $O(1)$ チャンク遅延カーソルを実装する。

### Phase 2: 非エスケープ `Seq` パイプラインの静的ステートマシン簡約（FP-G01）
- `src/llvm_simplify.rs` に `trigger_seq_producer` と `run_seq_devirt_fixpoint`（末尾ブロック平坦化・消費者ブロックへのシンク・単一ムーブ別名統合・`TakeState` 等のスカラー置換・`Seq.__state_mut` / Copy 状態 `Seq.__state` の直接呼び出し化）を実装し、`expr_constructs_plain_record` を変更せずに `alloc_contracts` の安全性を維持する。

## テスト計画

- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --lib stdlib` / `llvm::simplify` / `capabilities`
- `cargo test --locked --test suite_stdlib iteration_protocol::ps20` / `std_argument_order` / `std_tags` / `std_examples` / `lists::` / `arrays::` / `list_fsharp::` / `array_fsharp::`
- `cargo test --locked --test suite_ownership alloc_contracts::`
- `cargo test --locked --test suite_codegen simplify::`

## 受け入れ条件

- [x] 非エスケープ `Seq` パイプライン（`Array.to_seq |> Seq.filter |> Seq.map |> Seq.take |> Seq.fold`、`Seq.unfold |> Seq.map |> Seq.filter` の `for` ループ、`Seq.any`／`Seq.find`）で `-O3` のヒープ確保が **0 回**になり、`llvm::simplify` で `Seq.__state*`／`Seq.next`／`Seq.__next_mut` 呼び出しが完全に消去される（ベンチマーク比率の最終計測は統合ベンチマークで実施）。
- [x] 100,000 要素リストに対する `List.to_seq xs |> Seq.take 3 |> Seq.to_array` が元のリスト全体の配列コピーを行わず、3 要素出力のみ（`allocs <= 1 && reallocs == 0 && bytes <= 24`）で完了する。
- [x] 線形 1 回消費・オペーク表現（`E1012`・`E1022`）および動的エスケープ `Seq` の容量予約（`reallocs == 0`）・早期 `break` 解放（`allocs == frees`）・非 Copy `unfold` 状態が Native / WASM32（`-O0` / `-O3`）で維持される。

## 実装と検証（2027-01-01）

- **Phase 1（インプレース `step` ABI・遅延チャンクカーソル・容量ヒント）**:
  - プライベート std 組み込み `List.__step_cursor`・`Seq.__state_mut`・`Seq.__next_mut` を追加し（`PRIVATE_WITHOUT_CAPABILITY` 登録、外部からは `E1022`）、`Seq.__state` を 2 引数ステップ（`whole_entry` 直接呼び出し）と `Maybe<('a * 'b)>` 戻り値・`hint: i64` へ更新した。
  - `std/List.tz` の `List.to_seq`／`List.to_seqr` を `List.__step_cursor` ベースの $O(1)$ 遅延カーソルへ置換し、`List.to_array` 先行コピーと不要な `private def references` を削除した。
  - `std/Array.tz` の `Array.to_seq`／`Array.to_seqr` および `std/Seq.tz` の全コンビネータ・終端関数を `Seq.__state_mut`／`Seq.__next_mut`／`hint` 対応へ更新した（`Seq.to_array` は `hint > 0` で `Vec.with_capacity` を呼び出す）。
  - `docs/language/05-control-and-expressions.md` に `List.to_seq`／`List.to_seqr` の $O(1)$ 遅延走査と `Seq.to_array` の容量予約を反映した。
- **Phase 2（静的パイプライン脱仮想化）**:
  - `src/llvm_simplify.rs` に `trigger_seq_producer`・`run_seq_devirt_fixpoint`・`devirtualize_seq_pipelines` を追加し、`match_builtin_call` で `$builtin.*` ラッパにも対応させた。`expr_constructs_plain_record` は変更せず `alloc_contracts` を維持した。
- **検証結果**:
  - `cargo fmt --all -- --check`: pass
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: pass
  - `cargo test --locked --lib stdlib`: 11/11 pass
  - `cargo test --locked --lib llvm::simplify`: 21/21 pass（`ps20_seq_pipeline_devirtualizes_completely`・`ps10_iter_six_stage_chain_skip_and_exact_to_array_simplify` を含む）
  - `cargo test --locked --lib capabilities`: 8/8 pass
  - `cargo test --locked --lib honors_the_exact_specialization_limit`: 1/1 pass
  - `cargo test --locked --test suite_stdlib iteration_protocol::ps20`: 1/1 pass（Native・WASM32、`-O0`・`-O3`）
  - `cargo test --locked --test suite_stdlib`: `std_argument_order` 24/24、`std_tags` 3/3、`std_examples` 5/5、`lists::` 21/21、`arrays::` 57/57、`list_fsharp::` 13/13、`array_fsharp::` 8/8 pass
  - `cargo test --locked --test suite_ownership alloc_contracts::`: 2/2 pass
  - `cargo test --locked --test suite_codegen simplify::`: 21/21 pass
