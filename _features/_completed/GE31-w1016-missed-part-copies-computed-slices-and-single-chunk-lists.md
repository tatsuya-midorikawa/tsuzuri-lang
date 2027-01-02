# GE31: `W1016`（`--warn perf`）の見逃し（ループにならない自己呼び出しの残りの複写、終端を含む `..` と `^k` のスライス）と、1 chunk のリストへの報告を減らす

| 項目 | 内容 |
| --- | --- |
| ID | GE31 |
| 分類 | 診断の精度（GE20 の `W1016` が報告しない 2 乗時間の形と、2 乗時間にならないのに報告する形） |
| 優先度 | P3（opt-in の警告で、生成コードには影響しない。報告されない形は利用者が 2 乗時間に気付けず、1 chunk のリストへの報告は不要な書き換えを促す） |
| 規模 | M |
| 依存 | [GE20](GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md), ([GE25](GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md)) |
| 後続 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [PS02](../../_perfs/_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)（決定事項 D8・D10）・[PS03](../../_perfs/_completed/PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md)（規則 8）・[GE25](GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md)・[PS25](../../_perfs/_completed/PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md)・[PS28](../../_perfs/PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md)・[PB57](../../_perfs/_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。GE20 の実装報告の起票候補 4・6、GE20 の追加修正（`fixup`）の報告の起票候補、PS02 の追加修正の報告の起票候補 D） |
| 承認 | 不要（opt-in の警告の対象の変更。コード・種類・既定の動作を変えない） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm_quadratic.rs`, `src/llvm/emitter_expr.rs`, `tests/diagnostics.rs`, `benchmarks/list-memory/Main.tz`, `_docs/language/05-control-and-expressions.md`, `_docs/language/07-diagnostics.md`, `_docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- GE20 は、実行時間が要素数の 2 乗に比例する箇所を `--warn perf` で報告します（`W1016`。種類は `quadratic_append`・`quadratic_array_part_copy`・`quadratic_list_index`）。判定は `src/llvm_quadratic.rs` の `quadratic::sites` にあります。
- このチケットは、報告と実際の動作が食い違う 4 つの項目を扱います。
  1. **ループにならない自己呼び出しの残りの複写（見逃し）**: `v + sum rest` のような「結果に演算を 1 つ適用する自己呼び出し」は、コード生成がループにしない関数（早期 `return`、保証された末尾呼び出し、オーバーフローレポート有効時の `+`・`*`、PS02 の決定事項 D10）では `rest` を毎回複写します。警告はループになる前提で判定するので、報告しません。
  2. **終端を含む `..` と `^k` のスライス（見逃し）**: 所有配列の残りを `ref xs[..xs.length - 2]` または `ref xs[..<^0]` で渡す自己呼び出しは、報告されません。`ref xs[..<xs.length - 1]` は報告されます。
  3. **GE20 の決定事項 D5 のそのほかの形（見逃し）**: 名前付きの関数を渡した `Array.fold` の中の追記、先頭への追加などです。誤検出を出さずに判定できる形だけを追加します。
  4. **1 chunk のリストへの報告**: `new [|i64|](n, …)` で作ったリストは 1 chunk で、添字アクセスは 2 乗時間になりません。`quadratic_list_index` は、このリストへの添字アクセスも報告します。
- GE20 は、PW33 の停止条件に従って誤検出を 0 件にしています（決定事項 D4）。対象を広げるときは、`examples/` と `benchmarks/` の発火件数を変更の前後で比べてください。

## 目的

1. `quadratic_array_part_copy` が、実際に複写が実行される自己呼び出しを、スライスの書き方とループ化の有無によらず報告するようにする。
2. `quadratic_list_index` が、1 chunk と判定できるリストへの添字アクセスを報告しないようにする。
3. GE20 の決定事項 D5 の「検出しない形」を、誤検出を増やさずに減らす。

## 現状と計測

### ループにならない自己呼び出しの残りの複写

- `self_tail::copied_array_parts`（`src/self_tail.rs`。GE20 が追加）は、`Wraps` を渡した `build_plan` の結果（`Plan::copied_parts`）を条件なしで返す。`build_plan` は、`plan_wrapped` と同じく、結果に演算を 1 つ適用する自己呼び出しをジャンプとして数える。
- コード生成は、`FunctionEmitter::wrap_plan`（`src/llvm/emitter_expr.rs`）で `plan_wrapped` の計画を採用するかどうかを決める。早期 `return` を持つ関数、保証された末尾呼び出しを持つ関数、オーバーフローレポートが有効なときの `+`・`*`、解放の時点を観測できる関数（PS02 の決定事項 D10）では、計画を返さない。
- 計画が採用されない関数では、`v + sum rest` の `rest` は自己呼び出しのたびに複写されるが、`W1016` は報告されない（PS02 の追加修正の報告）。`copies_of_parts` が、ジャンプになる呼び出しのうち `ParamPass::ArrayView` で渡す引数を除くためである。
- この形の実行時間の計測値は、報告にない。

### 終端を含む `..` と `^k` のスライス

- 再現: 所有配列の仮引数に、`Int.max xs[xs.length - 1] (f (ref xs[..xs.length - 2]))` の形で自己呼び出しする関数を `tsuzuri check --warn perf` で検査する。
- 結果: `..<xs.length - 1` の形は報告される。`ref xs[..xs.length - 2]`（終端を含む `..`）と `ref xs[..<^0]`（末尾からの位置 `^k`）の形は報告されない。
- 原因: `src/self_tail.rs` の `array_part` は、スライスの始端が整数リテラルで、終端が `counts_from_end`（「スライスする配列の長さ − 整数リテラル」）を満たすときだけ `Part::FixedCount` に分類する。この 2 つの形は `Part::Computed` に分類され、`copies_of_parts` の対象にならない。
- GE20 の決定事項 D5 は、この 2 つの形を「検出しない形」として記録している（「固定個として判定するのは、整数リテラルの始端と `..<xs.length - k` の終端だけである」）。

### GE20 の決定事項 D5 のそのほかの形

- D5 が挙げる形: インライン展開されない畳み込みの中の追記（名前付きの関数を渡した `Array.fold` など）、先頭への追加（`Array.append (ref [x]) (ref acc)`、`piece + out`）、昇格しない外側のループの中で昇格した内側のループだけが追記する形、コールバックの引数を添字にするリストの読み取り（`Array.init n (\i -> List.item i xs)`）、末尾位置にない自己呼び出しによる再帰の中の添字アクセス。
- GE20 の決定事項 D4 は、試作した判定で見つかった誤検出を除いた形を記録している（行バッファのように途中で作り直す変数、木構造をたどる再帰のパス、分割統治の `ref xs[..<middle]`、二分探索の添字、`for x in xs` の要素を添字にする読み取り、ループ内で作るか変更するリスト）。
- `--trap-info`・`-g`・`--overflow-report` の `-O1`〜`-O3` のビルドでは、PB57 の統合後は `Array.fold` の中の追記も昇格する（PB57 の決定事項 D3、GE20 の決定事項 D6）。警告が前提にするビルド条件（`-O3`）との差は、`-O0`・`-Os`・`-Oz` と、ヒープに上限のある WebAssembly に残る。昇格の範囲は [PS28](../../_perfs/PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md) で扱い、このチケットでは扱わない。

### 1 chunk のリストへの報告

- GE20 の発火件数の実測（2026-12-31、Apple M3、macOS 27.2、dev プロファイルの `target/debug/tsuzuri`。`examples/`・`benchmarks/` の 76 個を `TSUZURI_CACHE_DIR= tsuzuri check <対象> --warn perf --json` で 1 個ずつ検査）:

  | 対象 | 対象数 | 検査できた数 | `W1016` | 内訳 |
  | --- | ---: | ---: | ---: | --- |
  | `examples/` | 10 | 10 | 0 | – |
  | `benchmarks/` | 66 | 58 | 2 | `quadratic_list_index` 2 件: `benchmarks/list-memory/Main.tz:58:45`、`benchmarks/styles/lists/Main.tz:63:63` |

- 2 件はどちらも、カウンタによるリストの添字アクセスを測るベンチマークである。リストは `new [|i64|](n, …)` で作った 1 chunk なので、この 2 つの実行は 2 乗時間にならない（GE20 の実装報告）。
- GE20 の決定事項 D1 の理由 2: 「`quadratic_list_index` が指す添字アクセスは、chunk が複数あるリスト（`List.cons` で伸ばしたリスト）でだけ 2 乗時間になり、一度に作った 1 chunk のリストでは $O(1)$ である。chunk の数は型付き AST からわからないので、既定の警告にすると 1 chunk のリストの添字ループにも表示される。」
- 言語仕様（`_docs/language/03-types-and-memory.md`）: 「一度に作ったリスト（`new`、リテラル、複製、`Array.to_list`、`List.map`、`List.rev`）は要素数ちょうどの 1 つの chunk で、`List.cons` で伸ばしたリストは chunk の連なりです。」
- `benchmarks/list-memory/Main.tz` のコメント「Indexing a node list walks from the head, so it is quadratic there.」は、現在のリストの表現（`new [|i64|](n, …)` は 1 chunk で、添字アクセスは O(1)）と合っていない。

## 変えてはいけない意味

- 生成される IR を変えない。変更するのは、`--warn perf` を指定したときの解析だけである。
- `--warn perf` を指定しない `check`・`build` の診断と所要時間を変えない。
- 誤検出を増やさない。GE20 の決定事項 D4 が除いた形と、ループの外の追記、PS01 が昇格する追記は、引き続き報告しない。`examples/` と `benchmarks/` の `quadratic_append`・`quadratic_array_part_copy` は 0 件のままである。
- コード `W1016`、種類の名前 3 つ、開始位置が同じ箇所を 1 件にまとめる規則（GE20 の決定事項 D10）、出力順を変えない。
- 警告が示すビルド条件（`tsuzuri build -O3` のネイティブビルド。GE20 の決定事項 D6）を変えない。オーバーフローレポートが有効なビルドでだけ複写が残る形（`+`・`*`）を報告するかどうかは、Phase 1 で決めて仕様書に記載する。

## 進め方

### Phase 1: ループにならない自己呼び出しの残りの複写
- `FunctionEmitter::wrap_plan` が計画を採用する条件（早期 `return`、保証された末尾呼び出し、PS02 の D10 の `io_direct::watches` と `io_direct::drops_unseen`）を、コード生成の外から呼び出せる 1 つの関数にまとめる。[GE25](GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md) の Phase 1 も同じ関数を必要とするので、先に着手したチケットがこの関数を用意する。
- `copied_array_parts` が、計画が採用されない関数では、結果に演算を適用する自己呼び出しを通常の呼び出しとして数えるようにする（`ParamPass::ArrayView` で渡す引数を除かない）。
- 複写が残る 4 つの形（早期 `return`、保証された末尾呼び出し、D10、オーバーフローレポート有効時の `+`・`*`）のそれぞれで、`-O3` の IR に `rest` の複写の確保があることを確認してから、テストの期待値にする。

### Phase 2: 終端を含む `..` と `^k` のスライス
- `counts_from_end` を、終端を含む `..` の終端（`xs.length - k`）と、末尾からの位置 `^k` の終端・始端へ広げる。型付き AST でこれらの形がどの式になるかを確認し、「配列の両端から固定個を除いた残り」と判定できる形だけを `Part::FixedCount` にする。
- PS03 の規則 8（コード生成が残りをビューで渡す対象）は、`array_part` が `Part::FixedCount`・`Part::Computed` のどちらを返す形にも適用される。`Part` の分類は警告（`copies_of_parts`）だけが使うので、分類を広げても IR は変わらない。`tests/tail_recursion.rs` の `ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy` が変更なしで通過することを確認する。

### Phase 3: 1 chunk のリスト
- 添字でアクセスするリストが、同じ関数の中の 1 chunk を作る式（`new`、リテラル、`Array.to_list`、`List.map`、`List.rev`）の結果に束縛された、再代入されないローカルである場合は、`quadratic_list_index` を報告しない。仮引数とフィールドのリストは、chunk の数が分からないので、引き続き報告する。
- `benchmarks/list-memory/Main.tz` のコメントを、現在のリストの表現に合わせて修正する。`benchmarks/list-memory`・`benchmarks/styles/lists` の 2 件が報告されなくなる場合は、発火件数の表を更新する。

### Phase 4: GE20 の決定事項 D5 のそのほかの形
- D5 の形ごとに、誤検出を出さない判定条件があるかを検討する。条件を決められない形は、D5 に残す理由をこのチケットに記録する。
- `_docs/language/05-control-and-expressions.md` の「関数型の書き方の性能指針」の「報告されません」の一覧と、`_docs/language/07-diagnostics.md` の `W1016` の説明、`_docs/architecture/04-ownership-and-lowering.md` の警告の節を更新し、`node scripts/gen-docs.mjs` で再生成する。`tsuzuri-docs` の該当ページも更新する。

## テスト計画

- `cargo nextest run --locked --test suite_frontend`（`diagnostics` の `ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form`）
- `cargo nextest run --locked --test suite_codegen`（`tail_recursion`）
- `node tests/benchmark_list_memory.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`
- 発火件数の再計測: `examples/`・`benchmarks/` の 76 個を `TSUZURI_CACHE_DIR= tsuzuri check <対象> --warn perf --json` で 1 個ずつ検査する（GE20 と同じ手順）。

## 受け入れ条件

- [x] 所有配列の `[v, ..rest] -> v + sum rest` を持つ関数が、早期 `return` を持つ場合、保証された末尾呼び出しを持つ場合、`Drop` を実装した値を扱うプログラムで該当する型の値を持つ場合に、`quadratic_array_part_copy` が報告される。同じ関数がループになるプログラムでは報告されない。
- [x] 上の各形で、報告の有無と `-O3` の IR の `rest` の複写の確保の有無が一致することを、テストが検査する。
- [x] 終端を含む `ref xs[..xs.length - 2]` と末尾からの位置 `ref xs[..<^0]`（および `ref xs[..^1]`・`ref xs[1..^1]`・`ref xs[0<..]`）で所有配列の残りを渡す非ループの自己呼び出しが、`..<xs.length - 1` の形と同じく `quadratic_array_part_copy` として報告される（なお起票時の例にあった `Int.max` は PS25 によりラップ済み自己末尾ループとなり複写しないため、非ループの整数 `-` で検証し、`Int.max` は `-O3` IR でループ化・非報告であることをあわせて検証した）。
- [x] 分割統治の `ref xs[..<middle]`（計算した境界）は、変更後も報告されない。
- [x] 同じ関数の中で `new [|i64|](n, …)`（およびリテラル・`Array.to_list`・`List.map`・`List.rev`）に束縛したリストへのカウンタによる添字アクセスが報告されず、仮引数・フィールドのリストへの同じアクセスは報告される。
- [x] `benchmarks/list-memory/Main.tz` のコメントが、1 chunk のリストの添字アクセスが O(1) であることと矛盾しない。
- [x] `examples/`・`benchmarks/` の発火件数を変更の前後で計測し、表をこのチケットに記録する。`quadratic_append`・`quadratic_array_part_copy` は 0 件のままである。
- [x] GE20 の決定事項 D5 の残りの形のそれぞれについて、追加した判定、または追加しなかった理由がこのチケットに記録される。
- [x] `_docs/language/05-control-and-expressions.md`・`_docs/language/07-diagnostics.md`・`_docs/architecture/04-ownership-and-lowering.md` の記述が実装と一致する（共有合成ファイル `_docs/language.md`・`_docs/architecture.md` の再生成と `gen-docs.mjs --check` / `check-cli-docs.mjs` はバッチトレイン統合ステップでまとめて実行する）。

## 決定事項

- **D1（共通判定の単一ソース化と `--overflow-report` の扱い）**: `FunctionEmitter::guaranteed_tail` / `has_guaranteed_tail_in` を `src/llvm/emitter_expr.rs` の `GuaranteedTailContext` へ抽出し、`src/llvm_quadratic.rs` がコード生成と同一の `GuaranteedTailContext::has_guaranteed_tail_in` および GE25 の `self_tail::adopt_wrapped_plan` を呼ぶ。`self_tail::effective_plan` は `adopt_wrapped_plan` が `Some` を返したときはラップ済み計画を、それ以外のときは `wraps: None` の通常自己末尾計画（`jump_count == 0` でも `copied_parts` を保持）を返す。`W1016` は GE20 D6 と同じく既定ネイティブ `-O3` 構成（`overflow_counted: false`、`wasm_limited_heap: false`）で判定する（PS25 の導入後は `--overflow-report` 有効時でも `+`・`*` は `Wrap::Defer` でループ化され、通常の呼び出しのまま残るのは `@no_alloc` 関数やヒープに上限のある WebAssembly に限られる）。
- **D2（固定個スライス判定の拡張）**: `src/self_tail.rs` に `counts_from_start`・`counts_from_end`・`is_int_literal` を追加し、始端の整数リテラルおよび `<..`（`wrapping_add_one` による `k + 1`）、終端の `^k`（`FromEnd` の整数リテラルオフセット）・`xs.length`・`xs.length - k` および終端を含む `..` の `(bound) + 1` を `Part::FixedCount` に分類する。計算した境界（`ref xs[..<middle]`・`ref xs[..middle]`・`ref xs[..<^middle]`）と末尾の固定長部分だけを切り出す `ref xs[^k..]` は `Part::Computed` のままとする。`classify_arguments`（PS03 規則 8）は `array_part(...).is_some()` のままであり、生成 IR は変わらない。
- **D3（1 chunk ローカルの除外と自己呼び出し重複の抑止）**: `src/llvm_quadratic.rs` の `Reader` が、`Block` の束縛を走査しながら、`mutated` に含まれず `is_single_chunk_list`（`NewList`・`List` リテラル・`NewLiteral`・`Array.to_list`・`List.map`・`List.mapr`・`List.rev`、および本体が直接 `NewList` / `List` である標準ライブラリラッパ）で初期化されたローカルを `single_chunk` に記録し、`direct_list_local` で直接参照されるアクセスのみを `quadratic_list_index` から除外する。フィールド（`holder.items[i]`）や入れ子リストの要素（`grid[i][j]`）は `direct_list_local` が `None` になるため引き続き報告される。また `Reader::visit` で `call.function == self.function_id` をスキップし、本体内に `xs[i]` を持つ再帰関数自身の自己呼び出しが `List.item` ラッパと誤認されて二重報告される不具合を防いだ。
- **D4（GE20 D5 の監査結果）**:
  - **追加した形**:
    1. 所有配列の残りを終端を含む `..`・開始端 `<..`・末尾からの位置 `^k` で指定するスライス（Phase 2、`counts_from_start` / `counts_from_end`）。
    2. ラップ済み自己末尾ループ（`xs[i] + f xs (i + 1)` 等）の中のカウンタによるリスト添字アクセス（`effective_plan` の `Round` を共有することで誤検出ゼロで検出）。
  - **D5 に残した形と理由**:
    1. *インライン展開されない畳み込みの中の追記（名前付き関数を渡した `Array.fold` 等）*: 小さい名前付き関数は既に簡約でインライン展開され PS01 / `kept_appends` が扱う。非インライン関数は呼び出し元が複数回またはループ外にある場合や途中で初期化する形を関数単体で区別できず、関数間サマリ解析なしでは誤検出を防ぐ条件を固定できない。
    2. *先頭への追加（`Array.append (ref [x]) (ref acc)`、`piece + out`）*: PS01 の `Judge` は末尾追記のみを対象としており、進数変換（`while n > 0 do s = digit + s; n = n / 10`）のような $O(\log n)$ 回で終わる先頭付加イディオムへ誤検出が出るリスクがあるため追加しない。
    3. *昇格しない外側のループの中で昇格した内側のループだけが追記する形*: PS01 適用後の IR では内側の追記が `Vec` へ置き換わっており、内側昇格によって外側ループのコピーが残る形を検出するには PS01 の昇格前候補と入れ子ループの結合が必要になる（PS28 の昇格範囲拡張で扱う）。
    4. *コールバックの引数を添字にするリストの読み取り（`Array.init n (\i -> List.item i xs)`）*: クロージャ持ち上げ後のモジュールではラムダが独立関数（`Closure`）になっており、呼び出し元の 1 chunk ローカル判定や定数長コンテキストを引き継げないため誤検出なしに判定できない。
    5. *ループ化されない非末尾再帰の中の添字アクセス*: 木構造再帰や複数分岐再帰（深さが定数や対数で抑えられる形）と線形深さの再帰を一般には区別できないため、ラップ済み自己末尾ループ以外（非ループ再帰）は引き続き対象外とする。

## 実装と検証（2027-01-02）

- **実装した Phase**: Phase 1〜4 を完了。
  - Phase 1: `src/llvm/emitter_expr.rs` に `GuaranteedTailContext` を抽出し、`src/self_tail.rs` の `effective_plan`（`adopt_wrapped_plan` を呼び、`Plan::copied_parts` を公開）経由で `src/llvm_quadratic.rs` に接続。
  - Phase 2: `src/self_tail.rs` の `array_part` を `counts_from_start`・`counts_from_end`・`is_int_literal` へ拡張。
  - Phase 3: `src/llvm_quadratic.rs` に `direct_list_local`・`is_single_chunk_list`・`Reader::single_chunk`・`call.function == self.function_id` 除外を追加し、`benchmarks/list-memory/Main.tz` のコメントを修正。
  - Phase 4: D5 各形の監査結果を決定事項 D4 へ記録し、`examples/` + `benchmarks/` 全件スキャンを実施。`_docs/language/05-control-and-expressions.md`・`_docs/language/07-diagnostics.md`・`_docs/architecture/04-ownership-and-lowering.md` を更新。
- **`examples/`・`benchmarks/` の `W1016` 発火件数（前後比較）**:
  dev プロファイルの `target/debug/tsuzuri` を使い、`TSUZURI_CACHE_DIR= target/debug/tsuzuri check <対象> --warn perf --json` で全件検査（`Main.tz` を持つディレクトリはディレクトリ指定、持たないディレクトリは各 `.tz` ファイルを指定）。

  | 時点 | 対象 | 対象数 | 検査できた数 | `W1016` | 内訳 |
  | --- | --- | ---: | ---: | ---: | --- |
  | 変更前（GE20、2026-12-31） | `examples/` | 10 | 10 | 0 | – |
  | 変更前（GE20、2026-12-31） | `benchmarks/` | 66 | 58 | 2 | `quadratic_list_index` 2 件: `benchmarks/list-memory/Main.tz:58:45`, `benchmarks/styles/lists/Main.tz:63:63` |
  | 変更後（GE31、2027-01-02） | `examples/` | 10 | 10 | 0 | – |
  | 変更後（GE31、2027-01-02） | `benchmarks/` | 67（+`styles/fuse_ps26`） | 59 | 1 | `quadratic_list_index` 1 件: `benchmarks/styles/lists/Main.tz:63:63`（仮引数 `ref [|i64|]`）。`quadratic_append` 0 件、`quadratic_array_part_copy` 0 件、`benchmarks/list-memory/Main.tz:58:45` は 1 chunk ローカルとして抑止 |

- **実行した検証コマンドと結果**:
  - `cargo fmt --all -- --check`: pass
  - `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: pass
  - `node scripts/slot.mjs -- cargo build --locked --bin tsuzuri`: pass
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_frontend -E 'test(/diagnostics::/)'`: pass（`ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form` および新規 `ge31_warn_perf_w1016_wrapped_adoption_slices_and_single_chunk_lists` を含む全件通過）
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/tail_recursion::/)'`: pass（`ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy` 変更なし通過）
  - `node scripts/slot.mjs -- node tests/benchmark_list_memory.mjs target/debug/tsuzuri`: pass
- **変更ファイル**:
  - `src/llvm/emitter_expr.rs`
  - `src/self_tail.rs`
  - `src/llvm_quadratic.rs`
  - `tests/diagnostics.rs`
  - `benchmarks/list-memory/Main.tz`
  - `_docs/language/05-control-and-expressions.md`
  - `_docs/language/07-diagnostics.md`
  - `_docs/architecture/04-ownership-and-lowering.md`
  - `_features/_completed/GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md`
- **`tsuzuri-docs` 同期メモ**: `W1016`（`--warn perf`）および関数型の書き方の性能指針のページで、ラップ済みループ採用条件（早期 `return`・保証された相互末尾呼び出し・`Drop` 観測・PS25 の `Int.min`/`Int.max`・遅延ループ）、終端を含む `..` / `^k` スライスの検出対応、同一関数内の 1 chunk ローカルリスト除外を同期する。
