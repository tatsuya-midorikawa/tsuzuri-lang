# PS05: クロージャ記述子の多引数直接エントリ、借用キャプチャの中間クローン除去、および読み取り専用コールバック引数の借用特殊化

| 項目 | 内容 |
| --- | --- |
| ID | PS05 |
| 分類 | 実行速度（クロージャ呼び出し規約・キャプチャ所有権・高階関数特殊化の抜本改善） |
| 優先度 | P0（`table/read-capture` の **13,173〜14,470 倍**という全ベンチマーク最大の劣化、および `callback/param-direct` の **13.00〜13.31 倍**を解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md), ([PS06](PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A03、FP-C01、FP-C02、FP-C03）・[PR55](PR55-generic-pipeline-callback-specialization-and-uncurried-apply.md)・[PR75](PR75-pipeline-function-value-callee-escape-classification.md)・[GE18](../../_features/_completed/GE18-pipeline-function-call-no-alloc-effect-parity.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A03, FP-C01, FP-C02, FP-C03 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（言語上の型・借用規則・エフェクト検査を変えず、カリー化中間環境と読み取りキャプチャ配列の不要なヒープ複製を除去する内部表現・特殊化改善） |
| 主な影響ファイル | `src/call_specialization.rs`, `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm_debug.rs`, `src/llvm_io_direct.rs`, `src/llvm_tzroutine_stack.rs`, `tests/call_specialization.rs`・`tests/closure_representation.rs`・`tests/debug_info.rs`（いずれも `suite_codegen`）, `tests/debugger_static.mjs`, `docs/language/01-overview-and-declarations.md`, `docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- 高階関数とカリー化クロージャにおける最大の 4 ボトルネックを一体で解決します。
  1. **FP-A03 / FP-C01（多引数クロージャ直接エントリと借用キャプチャの中間クローン除去）**:
     - 変更前は、`fold_read (\acc v -> acc + table[v & 4095]) 0 0 xs` のように配列 `table` を捕捉した 2 引数のラムダ式を未知の関数値として呼び出すと、最初の引数を適用するたびに途中のクロージャ環境が確保され、読み取り専用キャプチャ `table: [i64]` がディープクローンされていました。`table/read-capture` では、呼び出し 1 回ごとに 4,096 要素の配列が複製されます（時間比 13,173〜14,470 倍）。
     - 2〜4 引数クロージャにアンカリー化直接エントリ（`@tz.apply.<名前>.<仮引数の数 + 捕捉数>(a1, a2, ..., env, borrow)`）を持たせ、全引数を渡す通常の呼び出しでは中間クロージャ確保・キャプチャ複製・多段間接呼び出しを行いません。
     - ラムダ式を既定の読み取り引数へ渡す呼び出しでは、捕捉値を複製せず、呼び出し側の値を借りたままワーカーを直接呼び出します。`let` に束縛したクロージャが生成時に行う捕捉値の複製と、3 引数以上を取る関数値への 2 引数の部分適用の一括化は、対象外としました（決定事項 D7）。
  2. **FP-C02 / FP-C03（`own` 修飾なしの読み取り専用コールバック引数の特殊化と多引数コールバック展開）**:
     - `def sum_by :: (i64 -> i64) -> ref [i64] -> i64` のように関数型パラメータに `own` が付いていない（呼び出し側の式が `BorrowOperand` になる）ユーザー定義高階関数は、変更前は `src/llvm/emitter_expr.rs` の `collect_specialized_callbacks` で特殊化対象外でした。
     - コールバックパラメータが関数本体内でエスケープせず呼び出しのみに使われる場合は、借用モード（`own` なし）および 2〜4 引数コールバック（`a -> b -> c`）であっても呼び出し元の具体ラムダ／関数で特殊化し、ループ内の間接呼び出しを直接呼び出しへ置き換えます。

## 目的

1. `table/read-capture`（13,173〜14,470 倍 → 同等）、`callback/param-direct`（13.00〜13.31 倍 → 同等）、`callback/param-wrapped` の間接呼び出しと中間確保を解消する。
2. ユーザーがコールバック引数にわざわざ `own` を付けなくても、標準的な高階関数定義 `def apply_all :: ('a -> 'b) -> ...` が手書きループと同等の機械語へ特殊化されるようにする。

## 現状と計測

- 変更前の `collect_specialized_callbacks`（`src/llvm/emitter_expr.rs`）は、`own` 値渡しの関数引数や標準ライブラリパイプラインを中心に特殊化しており、`BorrowOperand` 扱いになる通常の関数型パラメータをスキップしていた。`call_specialization::target` も、既定の読み取り引数の本体での形（`Dereference(Local f)`）を関数値として扱っていなかった。
- 関数値 `%tz.closure = { ptr ディスクリプタ, ptr 環境 }` のディスクリプタ `{ ptr code, ptr clone, ptr drop }` は 1 引数ずつのアダプタしか持たなかったため、未知の 2 引数関数値 `f x y` は必ず `tmp = f(x)` で中間クロージャをヒープまたはスタックに構築してから `tmp(y)` を間接呼び出しし、その過程で非 `Copy` キャプチャを複製していた。

## 変えてはいけない意味

- 部分適用結果のクロージャ `let g = f table` が `table` の生存期間を超えて関数の外へ返却・保存される（エスケープする）ケースでは、ダングリング参照を防ぐため所有権規則どおりの所有保持（または移動）を維持すること。
- 1 引数ずつ段階的に部分適用して副作用を起こす関数（`\x -> (io_effect x; \y -> x + y)`）に対し、`f a` だけ評価された時点で `y` 側の本体が先行実行されたり、`g = f a; g 1 + g 2` で `a` 側の副作用が 2 回実行されたりしないこと（アンカリー化直接エントリは本体が純粋な連続ラムダ `\a b -> body` に全引数を渡す通常の呼び出し `f a b` にのみ使う）。
- `@no_alloc` エフェクト検査の意味論を緩めないこと（静的保証ではなく最適化による除去であるため、言語仕様上のエフェクト判定とは区別する）。
- `Rc`・`Arc`・`Drop` を実装した値などを扱うプログラムで、解放の時点と `Arc.strong_count` の値を変えないこと（`docs/language/01-overview-and-declarations.md` の「最後の使用」の規則と同じ条件。実装中に追加した。決定事項 D5）。

## 進め方

### Phase 1: 借用モード（`own` なし）および多引数コールバックパラメータの呼び出し特殊化（FP-C02、FP-C03）
- `src/call_specialization.rs` の対象パラメータ判定を拡張し、非エスケープの借用関数パラメータ（単一引数および 2〜4 引数カリー化型）を呼び出し元のラムダ／トップレベル関数ごとに特殊化して直接呼び出しへ置換する。

### Phase 2: 多引数クロージャの直接エントリと非エスケープ読み取りキャプチャのゼロクローン化（FP-A03、FP-C01）
- 連続ラムダ `\a b -> body`（2〜4 引数）のクロージャ記述子／ヘッダにアンカリー化エントリを追加し、動的関数値であっても全引数を渡す通常の呼び出し `f a b` が 1 回の間接呼び出しで完了するようにする（1 引数部分適用時のみ従来のカリー化サンクを経由する）。
- 非エスケープの内側クロージャが外側の所有コレクション（配列・文字列・リスト等）を読み取り専用でキャプチャする際、ディープクローンではなく借用ポインタを環境へ格納する（既定の読み取り引数へ直接渡すラムダ式について実装した。`let` に束縛したクロージャは決定事項 D7）。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `table/read-capture` の `-O3` 時間比・命令数比が 13,000 倍超から **1.10 以下**になり、配列クローン確保回数が **0 回**になる。
  - 達成した項目: 命令数比は 1.00（変更前 1,417）、配列の複製は 0 回（確保回数 2,000,021 → 1。残る 1 回は表そのものの確保で、基準 `imp` と同じ）。
  - 追記（2027-01-02、`PS27`）: 4 バイト刻みの arm64 計測により、当初の時間比 1.14〜1.20 は 40 バイトのループが 4 KiB 境界（`0x1000`）をまたぐ配置に起因することが特定された。4 KiB 境界をまたがない現行ビルドでの 3 系列計測（`N = 100,000`・`REPS = 3,000`）では、3 系列すべて **時間比 1.000・命令数比 1.000**（`imp = 70.0 ms`、`read-capture = 70.0 ms`）を達成している。
- [ ] `callback/param-direct` および `fn2/*` の `-O3` 時間比・命令数比が **1.10 以下**になる。
  - 達成した項目: `param-direct` は時間比 0.98〜1.02・命令数比 0.83（変更前 12.08・14.83）、`param-wrapped` は 0.96〜1.02・0.83（変更前 12.23・9.33）、`read-callback` は命令数比 1.00・確保 0 回（変更前 10,000,000 回）。
  - 未達の項目: `fn2` プローブの `callback` グループのうち `chosen`（時間比 2.25・命令数比 2.17）と `strategy`（3.81・3.33）は変更前と同じ値である。レポートはこの 2 件を FP-C05・FP-C07 として [PS06](PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md) に割り当てており、本チケットの担当提案 ID に含まれない。`read-nocapture` の命令数比 1.17（時間比 1.09）も変更前と同じで、基準が実行時の値 `k` を掛けるのに対しこの変種は定数 3 を掛けるため、命令列が異なる。`read-callback` の時間比は 2 系列で 0.99 と 1.15 で、ループの機械語は基準と同じである。
- [x] エスケープする部分適用クロージャと段階的副作用を持つカリー化関数の回帰テストが `-O0`・`-O3` 双方で全件通過する（`call_specialization::ps05_read_callbacks_and_whole_calls_keep_values_allocations_and_drop_order`。native と `wasm32` の両方で 14 件）。

## 決定事項

- **D1（既定の読み取り引数に渡した関数値は、呼び出しの終了直後に解放する）**: 既定の読み取り引数（型は `Type::Reference(Function, false)`）に渡した関数値は呼び出し側が持ち続けるので、特殊化したワーカーは捕捉値を借りるだけにし、解放位置は GB91 の規則 (1) と同じ呼び出しの終了直後に固定した（`prepare_direct_call` の `lent`）。一時値のクロージャが `Drop` の実行を伴う捕捉値（`drop_runs_code`）を持つときは、他の一時値との解放順が変わるので特殊化せず、通常の経路を使う。変数にある関数値は、変数の場所をそのまま貸す。
- **D2（ディスクリプタの形とエントリの名前）**: ディスクリプタを `{ ptr code, ptr clone, ptr drop, ptr whole, i32 taken }` に拡張した。`whole` は全引数を 1 回で受け取るエントリ、`taken` はそのエントリが受け取る引数の数で、エントリを持たない関数値は `null` と 0 である。エントリの名前は `@tz.apply.<名前>.<仮引数の数 + 捕捉数>` とした。アダプタの番号（捕捉数。仮引数の数より小さい）と重ならず、`tz.apply.<名前>.<番号>` から関数を求める後段の処理（`llvm_split.rs`・`llvm_dedup.rs`・`llvm_concurrency.rs`・`llvm_preempt.rs`・`llvm_abi.rs`・`llvm_traps.rs`）を変更せずに済むためである。関数値そのもの（`%tz.closure`）の大きさは変わらない。
- **D3（呼び出し側は実行時に `taken` を比べる）**: 未知の関数値に 2〜4 個の引数を渡す呼び出しは、`taken` が渡す引数の数と等しいときだけ `whole` を呼び出し、それ以外は引数を 1 つ評価するたびに従来のアダプタを適用する（`FunctionEmitter::apply_all`）。途中で関数を返す関数（`\x -> (effect; \y -> ...)`）のワーカーは仮引数が 1 個なので `taken` が一致せず、最初の本体は従来どおり次の引数の評価より前に実行される。パイプライン `x |> g a` も同じ手順を使う（`g` が変数・仮引数・フィールドなどの場所のとき）。
- **D4（1 引数ずつ適用する呼び出し）**: `try` の本体にある呼び出し、2 番目以降の引数に `return`・`break`・`continue`・`try` を含む呼び出し（`applies_all`）、借りた関数値を後ろの引数が解放する呼び出し（`f 1 (consume f)`。`lends_through`）、引数が 1 個または 5 個以上の呼び出し、関数値の型が結果の前に並べる仮引数より多い引数を渡す呼び出し（`takes_all`。`g: i64 -> pure (i64 -> i64)` への `g 1 2`・`(g 1) 2`・`2 |> g 1`）は、従来の経路のままとした。前 2 つは引数の間で一時値を解放する場所が必要なため、3 つ目は 1 引数ずつ適用する呼び出しが最初の適用で環境を読み終える規則（`f x (g f)` の `f` は複製されない）と複製の一覧（`copies::sites`）を変えないためである。最後の 1 つは、結果が純粋性の異なる関数になる型が 1 つの関数型にまとめられず、その型の関数値が最上位の仮引数を受け取った後で関数を返すためである。`apply_all` は結果の型を `Type::after_arguments` で求めるので、渡す引数の数が型の最上位の仮引数の数以下であることを前提にする。tzroutine の本体（`is_once`）と `owned_captures` の関数はエントリを持たない。
- **D5（解放の時点と `Arc.strong_count` が見える値を環境に持つ関数値はエントリを持たない）**: 借りた関数値を 1 引数ずつ適用する呼び出しは、最初の適用で環境を複製する。`whole` はこの複製を行わないので、環境が `Arc` を持つ関数値では、本体が読む `Arc.strong_count` が 1 小さくなる（計測: 1・2・3 引数の関数値で所有者数を読むプローブの出力が `4554` から `4444` に変わった）。言語仕様は、`Rc`・`Arc`・`Drop` を実装した値・Objective-C や COM のオブジェクトを扱うプログラムでは、複製を省いて解放の時点や `Arc.strong_count` を変えることをしないと定めている（PR65 の「最後の使用」の規則）。同じ条件（`io_direct::watches` のプログラムで、環境が `io_direct::seen_to_drop` の値を持つ）の関数値にはエントリを出力しないことにした。この条件を入れた後のプローブの出力は `4554` で、`tests/fixtures/drop_plan/Main.tz` の `calls`（所有者数 `1312`・`4012`）も変更なしで通過する。環境が配列・文字列・整数だけの関数値は、同じプログラムの中でもエントリを使う。
- **D6（`@no_alloc` の検査は変更しない）**: エントリによる確保の除去は実行時の関数値に依存するので、検査側の判定（未知の関数値の部分適用は `alloc`）は変えていない。[GE18](../../_features/_completed/GE18-pipeline-function-call-no-alloc-effect-parity.md) の D3 が挙げた `g 1 n` の確保は、`g` が 2 引数を取る関数値のとき実行時に 0 回になる。
- **D7（対象外とした項目）**: 次の 2 項目は実装していない。
  - `let` に束縛したクロージャが生成時に行う捕捉値の複製（`let f = \v -> table[v & 4095]` の `table`）を借用に置き換えること。複製は呼び出しごとではなくクロージャの生成ごとに 1 回で、`table/let-capture` は時間比 1.02・命令数比 1.01 である。借用に置き換えるには、クロージャとそのコピーが `table` より長く生存しないことと、その間 `table` がムーブされないことの解析が必要で、既定の読み取り引数へ直接渡すラムダ式（D1）より条件が広い。
  - 3 引数以上を取る関数値に 2 引数だけを渡す部分適用を 1 回の環境構築にまとめること。引数の数ごとに別のエントリが必要になり、ディスクリプタが大きくなる。受け入れ条件の対象のベンチマークにこの形はない。
- **D8（既定の読み取り引数があるエディション）**: 修飾子なしの仮引数が既定の読み取り引数になるのは 2027 以降のエディション（`Edition::borrows_parameters`）である。Rust API の `analyze` は 2026 の規則（修飾子なしの仮引数は所有）で読むので、PS05 のテストは `analyze_current` を使う。
- **D9（引数が変数を書き換える呼び出しは、複製が見えるプログラムでは関数値を複製する）**: 後ろの引数が代入や `ref mut` の借用を含む呼び出し（`f ({ seen = seen + 1; seen })`。`call_specialization::may_mutate`）は、PS05 より前は関数値を複製（`@tz.closure.clone`）してから呼び出していた。`closure_unmutated_by` に追加した既定の読み取り引数（`Dereference`）の分岐はこの複製を省くので、環境が `Arc` を持つ関数値では、本体が読む `Arc.strong_count` が 1 小さくなる（D5 と同じ現象）。この分岐を使う条件に `FunctionEmitter::sees_copy` を加えた。`io_direct::watches` のプログラムでは、未知の関数値は複製し、既知のクロージャは、環境が `io_direct::seen_to_drop` の値を持つときだけ複製する。既知のクロージャの条件は D5 のエントリの条件と同じで、`whole_entry` と `sees_copy` の両方が `environment_seen`（`src/llvm.rs`）を呼ぶ。`watches` に該当しないプログラムと、環境が配列・文字列・整数だけのクロージャを渡す呼び出しは、複製を省いたままである。

## 実装と検証（2026-12-31）

- **変更内容**:
  - `src/call_specialization.rs`: `target` が `Dereference(Local f)` を関数値として解決し、`non_escaping_slot` が既定の読み取り引数を別の既定の読み取り引数へ渡す式（`Borrow(Dereference(..), false)`・`BorrowOperand`）を引き渡しとして扱う。
  - `src/llvm/emitter_expr.rs`: `collect_specialized_callbacks`・`prepare_direct_call`・`eval_specialized_arg`・`closure_unmutated_by` が既定の読み取り引数に渡す関数値を扱う（Phase 1）。`apply_all`・`takes_all`・`applies_all`・`lends_through` を追加し、`call`・`comparison_call`・パイプラインの未知の関数値の呼び出しから使う（Phase 2）。
  - `src/llvm.rs`: `%tz.closure.desc` を 5 フィールドにし、`whole_entry` と `closure_entry` を追加した。`closure_wrappers` にあったアダプタ本体の出力は `closure_entry` へ移し、アダプタとエントリの両方がこれを呼ぶ。
  - `src/llvm_io_direct.rs`: `seen_to_drop` を `whole_entry` から呼べるよう `pub(super)` にした。
  - `src/llvm/emitter_builtins.rs`（`Seq` の状態のディスクリプタ）、`src/llvm_tzroutine_stack.rs`（ディスクリプタの読み取り）、`src/llvm_debug.rs`（DWARF の `closure.descriptor` に `whole`・`taken` を追加）を 5 フィールドに合わせた。
  - テスト: `tests/call_specialization.rs` に `ps05_read_callback_parameters_use_direct_workers`（IR の形）、`ps05_unknown_function_values_are_asked_for_their_whole_entry`（IR の形と、1 引数ずつ適用する 5 種類の呼び出し）、`ps05_read_callbacks_and_whole_calls_keep_values_allocations_and_drop_order`（実行時の値・確保回数・解放順。native と `wasm32` の `-O0`・`-O3`）を追加した。`tests/closure_representation.rs` に `a_closure_that_holds_a_watched_value_has_no_whole_entry` を追加し、ディスクリプタを読む 3 か所を `descriptor_fields` にまとめ、`curried` と `fs[0] 1 (Array.len (ref fs))` の呼び出しの並びを新しい形に更新した。`tests/debug_info.rs` と `tests/debugger_static.mjs` は DWARF のメンバーを 5 個にした。
  - ドキュメント: `docs/language/01-overview-and-declarations.md`（2〜4 個の引数をまとめて渡す呼び出しと、1 引数ずつ適用される呼び出しの一覧）、`docs/architecture/04-ownership-and-lowering.md`（ディスクリプタの形、エントリ、`apply_all`、既定の読み取り引数の特殊化）。
- **計測条件**: Apple Silicon（arm64）、macOS 27.2。dev プロファイルのコンパイラで `_reports/fp-perf-100x-improvement-plan-probes.md` 2.9 節のプローブ `fn2` を `tsuzuri build -O3` でビルドし、`fn2 MODE N REPS` を実行した。時間は user + sys の CPU 時間の中央値、命令数は `/usr/bin/time -l` の `instructions retired` の中央値（3 回）で、どちらもグループの準備だけを実行するモード（`callback` は 0、`table` は 9）の値を引いてから基準 `imp` との比を求めた。他のビルドが動いているマシンで計測したので、時間比には数 % の変動がある。変更前は GE18 のコミット `ca384d032` のコンパイラである。
- **`table` グループ（N = 100,000、REPS = 3,000。変更前の `read-capture` は REPS = 10）**:

  | 変種 | 時間比（変更前） | 時間比（変更後） | 命令数比（変更後） | 確保回数（REPS = 10。変更前 → 変更後） |
  | --- | --- | --- | --- | --- |
  | `fold-capture` | – | 1.00 | 1.00 | 1 → 1 |
  | `own-capture` | – | 0.98 | 1.00 | 1 → 1 |
  | `read-capture` | 約 2,600（命令数比 1,417） | 1.14・1.20・1.19（3 回・5 回・5 回の中央値の 3 系列） | 1.00 | 2,000,021 → 1 |
  | `read-capture`（配置をずらした版） | – | 1.02・0.99 | – | – |
  | `let-capture` | – | 1.02 | 1.01 | 21 → 21 |

  5 つの変種のループは、変更後の実行ファイルで同じ 10 命令（`ldp`・`and`・`and`・`ldr`・`ldr`・`add`・`add`・`add`・`subs`・`b.ne`。2 要素分）である。`read-capture` のループだけがページ境界の 8 バイト手前（`0x100004ff8`）から始まる。
- **`callback` グループ（N = 1,000,000、REPS = 300）**:

  | 変種 | 時間比（変更前） | 時間比（変更後） | 命令数比（変更前 → 変更後） | 確保回数（REPS = 10。変更前 → 変更後） |
  | --- | --- | --- | --- | --- |
  | `own-callback` | 1.01 | 1.09 | – → 1.00 | 0 → 0 |
  | `read-callback` | 1.02 | 1.15・0.99 | 1.00 → 1.00 | 10,000,000 → 0 |
  | `read-nocapture` | 1.09 | 1.09 | – → 1.17 | 0 → 0 |
  | `param-direct` | 12.08 | 1.02・0.98 | 14.83 → 0.83 | 20,000,010 → 10 |
  | `param-wrapped` | 12.23 | 1.02・0.96 | 9.33 → 0.83 | 10,000,000 → 0 |
  | `chosen` | 2.20 | 2.25 | – → 2.17 | 0 → 0 |
  | `strategy` | 3.79 | 3.81 | – → 3.33 | 0 → 0 |

  `param-direct` に残る 10 回の確保は、`Array.fold f 0 xs` が関数値 `f` を包むラムダ式の環境（反復 1 回につき 1 回）で、FP-C06（PS06）の対象である。実行ファイルの大きさは 71,384 → 71,432 バイト（+48）。
- **検証結果**:
  - `cargo nextest run --locked --test suite_codegen --test suite_ownership`: 901 件通過（1 件はスキップ指定）。
  - 他のスイートのうち、関数値の表現と呼び出しに関わるテストを名前で選んだ実行（`cargo nextest run --locked --tests -E 'test(/closure|apply|curr|callback|partial|higher_order|preempt|function_value|pipe|no_alloc|effect|copies|consum|specializ|fast|backend|debug|descriptor|seq|tzroutine|strong_count|arc_|lambda|compose/) and not (binary(suite_codegen) or binary(suite_ownership))'`。12 バイナリの 661 件）: 660 件通過。失敗した `iteration_protocol::gc77_captured_seq_closure_clone_and_stack_bound` は、`Seq` の状態のディスクリプタに `ptr null` が 1 つも無いことを確かめていたので、判定を 5 フィールドの形に合わせた。
  - クロージャの IR を読むテストファイル 25 件（`allocator`・`arrays`・`computations`・`iteration_protocol`・`tail_recursion`・`user_drop` など）をモジュール名で選んだ実行: 340 件通過（上の 1 件を含む）。
  - `cargo nextest run --locked --workspace --lib -E 'test(/llvm_tzroutine_stack|llvm_split|llvm_dedup|llvm_debug|last_use|call_specialization|closure|io_direct|copies|descriptor|apply/)'`: 31 件通過。
  - dev バイナリでの Node スイート: `node tests/features.mjs target/debug/tsuzuri`（117 スイート通過）、`node tests/allocator.mjs target/debug/tsuzuri`（通過）、`node tests/codegen_units.mjs target/debug/tsuzuri`（36 ケース通過）、`node tests/size.mjs target/debug/tsuzuri`（通過）、`node tests/debugger_static.mjs target/debug/tsuzuri`（LLDB で通過）。
  - `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`: 指摘なし。
- **統合後の修正**: 統合ブランチの `cargo nextest run --locked --workspace` で、`suite_types` の `anonymous_unions::function_results_keep_their_purity` がコンパイラのパニック（`Type::after_arguments` の `range start index 2 out of range for slice of length 1`）で失敗した。`apply_all` は結果の型を `ty.after_arguments(count)` で求めるが、`call`・パイプライン・`comparison_call` の 3 か所は、型の最上位の仮引数より多い引数を渡す呼び出し（`g: i64 -> pure (i64 -> i64)` への `(g 1) 2`）でも `apply_all` を選んでいた。3 か所の条件を `takes_all` にまとめ、型の最上位の仮引数の数を条件に加えた（D4）。上の検証は `suite_codegen`・`suite_ownership` 以外を名前で選んでいて、`suite_types` を全件実行していなかった。
  - 回帰テスト: `ps05_unknown_function_values_are_asked_for_their_whole_entry` に、この型の関数値への呼び出し・パイプライン・要素を貸す呼び出し（`comparison_call`）がディスクリプタを読まないことの確認を加えた。`ps05_read_callbacks_and_whole_calls_keep_values_allocations_and_drop_order` に、値と最初の本体の実行順を確かめる `test` を 1 件加えた（2 引数・かっこ付き・パイプライン・`own` の仮引数・3 引数・外側が `pure` の型・要素を貸す呼び出し・既知の関数の結果）。
  - `cargo nextest run --locked --no-fail-fast --test suite_types --test suite_codegen --test suite_ownership`: 1,602 件中 1,601 件通過（1 件はスキップ指定）。失敗した `effects_trap::vec_capacity_requires_non_negative_proof` は PS04 の変更で起きたもので、PS04 側で修正する。`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`: 指摘なし。
- **統合後の修正（引数が変数を書き換える呼び出しの複製）**: 統合ブランチのセルフレビューで、`closure_unmutated_by` の既定の読み取り引数の分岐が、引数に代入を含む呼び出しで関数値の複製を省き、環境が `Arc` を持つ関数値の本体が読む `Arc.strong_count` が 1 小さくなることが指摘された（未知の関数値で 3 が 2 に、ラムダ式を渡して特殊化される形で 4 が 3 になる。`-O0` と `-O3` で同じ）。D9 の条件（`sees_copy`）を追加し、D5 の条件を `environment_seen` に切り出して `whole_entry` と共有した。修正後のプローブの出力は、PS05 より前と同じ 2・3・4 である。
  - 回帰テスト: `ps05_read_callbacks_and_whole_calls_keep_values_allocations_and_drop_order` に、未知の関数値とラムダ式の `Arc.strong_count`（2・3・4）と、配列だけを捕捉するラムダ式の確保 0 回を確かめる `test` を 1 件加えた（14 件）。`ps05_an_argument_that_writes_keeps_the_copy_that_the_program_can_see` は IR を検査する。`Arc` を扱わないプログラムでは、未知の関数値の呼び出しが `@tz.closure.clone` を呼び出さず、環境を借りたまま呼び出す。`Arc` を扱うプログラムでは、未知の関数値と `Arc` を捕捉するラムダ式のワーカーが複製し、整数だけを捕捉するラムダ式のワーカーは複製も確保も行わない。
  - 検証結果（PS02 の修正 `drops_unseen` の切り出しを含むツリー）: `cargo nextest run --locked --no-fail-fast --test suite_codegen --test suite_ownership --test suite_types`（1,611 件通過、1 件はスキップ指定）、`node tests/control.mjs target/debug/tsuzuri`（755 ケース通過）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`。`node tests/primitives.mjs target/debug/tsuzuri` は `lent_capture(): 1 heap allocations` の 1 件だけが失敗し、この失敗は別の修正の対象である。
- **統合後の修正（テストフィクスチャ）**: `targets.yml` が実行する `tests/llvm_handoff.mjs` は、`-O3` の実行ファイルの IR に `@inline(never)` の `apply_twice` が残ることを検査する。読み取りのコールバック引数を特殊化するようになり、`apply_twice add_three 10` の呼び出しが `@inline(never)` を引き継いだ複製への呼び出しに変わったので、元の関数は未使用の関数として除去される。フィクスチャの `tests/fixtures/llvm_handoff/reach/Main.tz` を、実行時に決まる関数値を渡す形へ変更した。
- **チケット記述の訂正**: 起票時の記述のうち、コードと合わなかった次の点を本文で直した。
  - 特殊化の対象外にしていた場所は `src/call_specialization.rs:766-805` ではなく、`src/llvm/emitter_expr.rs` の `collect_specialized_callbacks` である。`src/closures.rs` は変更していない。
  - 関数値の表現は `{ fn_ptr, drop_ptr, env_ptr }` ではなく、`{ ptr ディスクリプタ, ptr 環境 }` とディスクリプタ `{ ptr code, ptr clone, ptr drop }` である。
  - `fn2/curried-call` と `hof/partial-binop` という変種は存在しない（`hof` グループの `partial2` などは変更前から基準と同等である）。`fn2` はプローブのプログラム名で、その `callback` グループと `table` グループが本チケットの対象である。受け入れ条件の `fn2/*` は `callback` グループの全変種として評価した。
  - `callback/param-direct` の変更前の時間比はレポートでは 13.00〜13.31 で（12.5〜13.7 ではない）、レポートはこの変種を FP-C06・FP-C01 に割り当てている。
  - `def sum_by (f: i64 -> i64) (xs: ref [i64])` は Tsuzuri の構文ではないため、`def sum_by :: (i64 -> i64) -> ref [i64] -> i64` に直した。
