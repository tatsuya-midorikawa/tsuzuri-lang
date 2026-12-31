# GE20: 2 乗時間になる反復累積・添字走査パターンの静的パフォーマンス警告と、`--emit llvm --allocator small` および関数型性能ガイドの整備

| 項目 | 内容 |
| --- | --- |
| ID | GE20 |
| 分類 | 機能（静的パフォーマンス警告・技術文書整備） |
| 優先度 | P2（ビルダ昇格の対象外となる $O(N^2)$ パターンをコンパイル時に利用者に通知し、IR 調査手順と関数型記述の性能ガイドを整備する） |
| 規模 | M |
| 依存 | ([PS01](../../_perfs/_completed/PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md)) |
| 後続 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-N05、FP-N08、FP-N15、および FP-A01・FP-A02・FP-A07・FP-H07 の警告部）・[A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) |
| 親 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N05, FP-N08, FP-N15（および FP-A01・FP-A02・FP-A07・FP-H07 の警告案内） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（新規パフォーマンス警告の追加を伴うため、A61 の `--warn stack-escape` と同様に opt-in `--warn perf` とするか既定警告にするかを既存コードベースでの発火件数実測を添えて確認する）。判断は実装者へ委任され、発火件数の実測に基づいて opt-in の `--warn perf` に決定した（決定事項 D1） |
| 主な影響ファイル | `src/llvm_quadratic.rs`（新規）, `src/llvm_accumulate.rs`, `src/self_tail.rs`, `src/copies.rs`, `src/main.rs`, `src/cache.rs`, `src/doctest.rs`, `src/explain.rs`, `src/explain/codes/W1016.md` と種類のページ 3 件（新規）, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `std/Array.tz`, `std/List.tz`, `tests/diagnostics.rs`（`suite_frontend`）, `docs/language/05-control-and-expressions.md`, `docs/language/07-diagnostics.md`, `docs/architecture/01-overview-and-principles.md`, `docs/architecture/04-ownership-and-lowering.md`, `docs/benchmarks.md`, `README.md` |

## 実装者向け早見

- ループ・`fold`・再帰の中で借用配列に `Array.append` を繰り返す記述、ビルダ昇格対象外の文字列補間累積、`List.item i xs` による連結リストの反復添字アクセス、および最終使用でない所有配列の `[v, ..rest]` 再帰分解に対して、計算量が $O(N^2)$ になる旨と代替手段（`Vec`・`String.concat`／`String.join`・`List.fold`／`for`・スライス参照）を案内するパフォーマンス警告を追加します（FP-N08）。
- 併せて、`--emit llvm` が既定でシステムアロケータの IR を出力するのに対し、実行ファイルと同じ `small` アロケータ展開後の IR を得るには `tsuzuri build -O3 --emit llvm --allocator small`（および ThinLTO 分割条件）を指定する手順を `docs/architecture`・`docs/benchmarks.md` に明記し（FP-N05）、利用者向けの関数型パフォーマンスガイドを整備します（FP-N15）。

## 目的

1. コンパイラ最適化で線形時間へ変換できない $O(N^2)$ パターンを静的に検出し、具体的な書き換え案を提示する。
2. IR 調査時のアロケータ・ThinLTO 条件の不一致による見落としを防ぎ、利用者ドキュメントに関数型スタイルの性能指針を整備する。

## 現状と計測

- `push-append/append-fold`（N = 20,000 で時間比 1,907〜2,137 倍）、`format-fold/format-fold`（114〜119 倍）、`lists/item`（単一チャンクでも 2.20〜2.27 倍、複数チャンクではチャンク数に比例）など、2 乗時間またはチャンク走査反復になる記述に対して現在コンパイラ警告は存在しない。
- `tsuzuri build -O3 --emit llvm --allocator small` 自体は `src/driver.rs:2201-2206` に実装済みだが、`docs/architecture.md` に記載がないため `--emit llvm` 単独出力と実行ファイルの機械語の差異（FP-L01 の `noalias` 消失など）が見落とされやすい。

## 変えてはいけない意味

- 既存の `std/`・`examples/`・`tests/` に対して既定ビルドで誤警告を出さないこと（opt-in `--warn` フラグで導入するか、PS01・PS03 完了後に変換対象外の明確な 2 乗パターンのみに絞る）。

## 進め方

### Phase 1: `docs/architecture`・`docs/benchmarks.md`・`tsuzuri-docs` の性能ガイド追記（FP-N05、FP-N15）
- `docs/architecture/04-ownership-and-lowering.md` と `docs/benchmarks.md` に `--emit llvm --allocator small` および 192 KiB 自動 ThinLTO 境界の確認手順を追記する。
- 関数型スタイルの性能ガイド（`own` コールバック指定、`Vec`／`String.concat`／`String.join` の使い分け、`tsuzuri run` と `tsuzuri build -O3` の違い）を `docs/language/05-control-and-expressions.md` の「関数型の書き方の性能指針」に追加する。`tsuzuri-docs` への反映は、バッチトレインの統合後に親ブランチの担当者が行う（決定事項 D8）。
- `std/Array.tz` の `Array.append` と `std/List.tz` の `List.item`・`List.try_item` のドキュメントコメントに、計算量の注記を追加する。

### Phase 2: 2 乗時間パターンの静的パフォーマンス警告（FP-N08）
- `A61` の `--warn stack-escape` と同じ枠組みで、ループ・`fold`・自己再帰内の非昇格 `Array.append`、非昇格文字列連結、`List.item` ループ変数添字、非最終使用の配列 rest 再帰を検出する警告を追加する。

## テスト計画

- `cargo nextest run --locked --test suite_frontend`（`tests/diagnostics.rs`・`tests/explain.rs`・`tests/diagnostic_kinds.rs` はこのスイートに含まれる。起票時の `suite_tooling` は誤りだった）
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/gen-docs.mjs --check`（`TSUZURI_BIN` を指定しないと `target/release/tsuzuri` が使われる）
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [x] 対象 4 パターンの 2 乗時間コードに対して警告と代替 API を示すヘルプが出力され、`Vec`・`String.join`・`List.fold` 等の線形時間コードでは警告が出ない（`diagnostics::ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form`。15 か所の位置・種類・メッセージ・ヘルプと、線形時間の 21 関数で警告が 0 件であることを検査する）。
- [x] `docs/architecture.md` と `docs/benchmarks.md` に `--emit llvm --allocator small` と自動 ThinLTO の調査手順が記載され、`gen-docs.mjs --check` と `check-cli-docs.mjs` が通過する（章ファイル `docs/architecture/04-ownership-and-lowering.md` と `docs/benchmarks.md` に記載した。`docs/architecture.md`・`docs/language.md` と `diagnostic-kinds` ブロックの再生成は、G70 の手順に従って親ブランチの統合時に 1 回だけ行う。再生成した作業ツリーでは 2 つの検査が通過することを確認した。このチケットのコミット単体では、再生成前の差分が報告される。内訳は「実装と検証」に記録した）。

## 決定事項

- **D1（承認事項: opt-in の `--warn perf` にする）**: 新しい警告は、A61 の `--warn stack-escape` と同じ形式の opt-in（`--warn perf`、コード `W1016`）にする。理由は次の 3 点である。
  1. ループの追記の判定は、`tsuzuri build -O3` と同じ簡約・融合・昇格（`lower_std_builders`）を実行した結果を読む。既定の警告にすると、コード生成を行わない `tsuzuri check` と、簡約を行わない `-O0` のビルドでも毎回この処理が実行される。
  2. `quadratic_list_index` が指す添字アクセスは、chunk が複数あるリスト（`List.cons` で伸ばしたリスト）でだけ 2 乗時間になり、一度に作った 1 chunk のリストでは $O(1)$ である。chunk の数は型付き AST からわからないので、既定の警告にすると 1 chunk のリストの添字ループにも表示される。下の実測の 2 件はどちらもこの場合にあたる。
  3. 既定の診断の件数が変わらないので、既存のテストの期待出力と `--deny-warnings` を使うビルドの合否が変わらない。
- **D1 の根拠にした発火件数の実測（2026-12-31、Apple M3、macOS 27.2、dev プロファイルの `target/debug/tsuzuri`）**: `examples/` と `benchmarks/` の、`Main.tz` を持つディレクトリ（プロジェクト）と、`Main.tz` を持たないディレクトリの個々の `.tz` ファイルの計 76 個を、キャッシュを無効にして 1 個ずつ `TSUZURI_CACHE_DIR= tsuzuri check <対象> --warn perf --json` で検査し、JSON 診断の `code` が `W1016` の行を数えた。

  | 対象 | 対象数 | 検査できた数 | `W1016` | 内訳 |
  | --- | ---: | ---: | ---: | --- |
  | `examples/` | 10 | 10 | 0 | – |
  | `benchmarks/` | 66 | 58 | 2 | `quadratic_list_index` が 2 件（`benchmarks/list-memory/Main.tz:58:45` の `for i in 0 ..= n - 1 do total = total + values[i]`、`benchmarks/styles/lists/Main.tz:63:63` の `by_item xs (i + 1) (acc + (List.item i xs) * 3 + 1)`） |
  | `std/` の関数（参考） | 上の 68 個が読み込む分 | – | 0 | 報告対象を標準ライブラリの関数へ広げた計測用のビルド（コミットしていない）で同じ 68 個を検査し、追加の報告は 0 件だった |

  - 検査できなかった 8 個は、エラーの診断を出すことを目的にした `benchmarks/ai/corpus/diag/c01`〜`c07` の 7 個と、単一ファイルとして渡すと `benchmarks/` 全体を読み込んで前記のエラーで止まる `benchmarks/Mix.tz` である。
  - 報告された 2 件は、どちらもカウンタによるリストの添字アクセスを測るベンチマーク（`list-memory` の `index_walk`、`styles/lists` の `lists/item`）で、チケットが対象にした形である。2 件のリストは一度に作った 1 chunk のリストなので、この 2 つのプログラムの実行は 2 乗時間にならない（理由 2）。
  - `quadratic_append` と `quadratic_array_part_copy` は 0 件だった。ループの外の `Array.append`（`benchmarks/styles/multi/Main.tz:152` のクイックソートの連結、`benchmarks/tzroutine/Main.tz:67`、`benchmarks/styles/records/Main.tz:124`、`benchmarks/deflate/tsuzuri_fp/Main.tz:430`）と、PS01 が昇格する畳み込みの追記（`benchmarks/styles/multi/Main.tz:114` の `append-fold`）は報告されない。親チケット PW33 の停止条件（`std/`・`examples/`・`benchmarks/` の正当な小配列の操作での誤検出）にあたる報告は 0 件だった。
  - 標準ライブラリの関数は、利用者が書き換えられないので、A61 の `W1015` と同じく報告の対象にしない。`std/` を文字列検索した結果でも、`x = Array.append (ref x) ..` の形の更新と `List.item`・`List.try_item` の呼び出しは 0 件で、ループの中の文字列の追記（`std/Tensor.tz` の `spaces`・`format_axis`）は単純な `for` の中の `out = out + ..` だった。
- **D2（コードと種類）**: コードは `W1016` を新しく割り当て、種類は `quadratic_append`・`quadratic_array_part_copy`・`quadratic_list_index` の 3 つにする（`since` は `2026.12.30+stable.2`）。ループの追記と自己呼び出しの引数への追記は、書き換え方が同じ（`Vec` へ集めて 1 回だけ変換する）なので 1 つの種類にまとめ、メッセージとヘルプだけを分ける。`--warn` の名前は固定順（D-55）の `implicit-copy` の次に `perf` を置く。`_features/GUIDE.md` の D-55 の表への `W1016` の追記は、共有ファイルなので親ブランチの統合時に行う。
- **D3（PS01 の判定を再利用し、昇格の条件を複製しない）**: ループの追記は、`lower_std_builders` で昇格が終わったモジュールに残った追記の更新を、`src/llvm_accumulate.rs` の `Judge` の調査モード（`kept_appends`）で読む。昇格したループには追記の更新が残らないので、昇格の条件が変わると警告の対象も同じように変わる。自己呼び出しの引数への追記は、同じファイルの `appends_to`（昇格と同じ `pieces` を呼ぶ）で判定する。所有配列の残りのコピーは、PS03 の規則 8 を判定する `src/self_tail.rs` の `build_plan` が `Plan::copied_parts` に記録した位置を使う。解析は `--warn perf` を指定したときだけ実行され、`lower_std_builders` とコード生成の経路は変更していない。
- **D4（誤検出を避ける条件）**: 親チケット PW33 の停止条件に従い、ループの外の追記と PS01 が昇格する追記は報告しない。試作した判定で見つかった次の誤検出も除いた。
  - ループの途中で `line = ""` のように作り直す変数への追記（行バッファ。`Judge` の `replaced`）。
  - 自己呼び出しが末尾位置以外にもある関数の引数への追記（木構造をたどる再帰でパスを伸ばす形。`Plan::has_non_jump_self`）と、ある自己呼び出しが元の値を読まない値を渡す引数（字句解析で単語を作り直す形）。
  - 固定個でない要素を除くスライスを渡す自己呼び出し（`ref xs[..<middle]` の分割統治。`Part::Computed`）。
  - 1 ずつ進むカウンタ以外の添字（二分探索の `xs[(low + high) / 2]`、`for x in xs` の要素を添字にする `table[key]`）と、ループの中で作るリスト・変更するリストの添字アクセス。
- **D5（検出しない形）**: 次の形は 2 乗時間になり得るが報告しない。インライン展開されない畳み込みの中の追記（名前付きの関数を渡した `Array.fold` など）、先頭への追加（`Array.append (ref [x]) (ref acc)`、`piece + out`）、昇格しない外側のループの中で昇格した内側のループだけが追記する形、コールバックの引数を添字にするリストの読み取り（`Array.init n (\i -> List.item i xs)`）、末尾位置にない自己呼び出しによる再帰の中の添字アクセス、所有配列の残りを終端を含む `..` の終端（`ref xs[..xs.length - 2]`）または末尾からの位置 `^k` で指定するスライス（固定個として判定するのは、整数リテラルの始端と `..<xs.length - k` の終端だけである）。
- **D6（警告が示すビルド条件）**: 警告は `tsuzuri build -O3` のネイティブビルド（簡約あり、`--trap-info` なし）で線形時間にならない箇所を示す。PS01 の昇格が行われないビルド（`-O0`・`-Os`・`-Oz`・`-g`、ヒープに上限のある WebAssembly）では、報告されないループの追記も 2 乗時間になる。`tsuzuri run` の既定（`-O3 --trap-info`）では、単純な `for` の追記は昇格するが、標準ライブラリの畳み込みがインライン展開されないので `Array.fold` の中の追記は昇格しない（IR で確認した）。`--trap-info` と `-g` での簡約・融合の有効化は PB57 の範囲である。PB57 の統合後は、`-O1`〜`-O3` の `-g`・`--trap-info`・`--overflow-report` でも両方が昇格するので、文書の一覧から `-g` を除いた。
- **D7（起票時の記述との差）**:
  - `docs/language/07-tooling-and-cli.md` は存在しない。`--warn perf` と `W1016` は `docs/language/07-diagnostics.md` に記載した。
  - 診断の登録簿は `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs` にあり、`--warn` の解析と警告の収集は `src/main.rs` にある。`src/driver.rs` は変更していない。
  - 配列のヘルプは、要素を追加して単位値を返す `Vec.push_mut`（ループ）と、`Vec` を受け取って返す `Vec.add`（再帰の引数）を案内する。文字列のヘルプは、部品を `Vec<string>` に集めて `String.concat` または `String.join` で連結する形を案内する。
  - 「最終使用でない所有配列の `[v, ..rest]` 再帰分解」は、PS03 の規則 8 でコピーなしにならない自己呼び出し（結果を `Int.max v (go rest)` のように関数へ渡す形など）として判定し、`ref xs[1..]` のスライスも同じ種類で報告する。
- **D8（`tsuzuri-docs`）**: バッチトレインのレーンでは `tsuzuri-docs` を変更しない。追加するページと文案は実装者の最終報告に記載し、親ブランチの担当者が統合後に反映する。このリポジトリでは、性能ガイドを `docs/language/05-control-and-expressions.md` の「関数型の書き方の性能指針」に置いた。
- **D9（MCP と `guide/`）**: MCP の `check` ツールの引数は `implicit_copy` だけで、A61 の `stack-escape` も追加されていないので、`perf` も追加しない。`guide/workflow.md` は変更していない（文字数の上限 2,990 に対して現在 2,812 文字）。
- **D10（開始位置が同じ箇所は 1 件にする）**: 警告のテキスト出力は行と列（開始位置）だけを示すので、開始位置が同じ箇所は 1 件にまとめる。入れ子のリストの `grid[i][j]` では、`grid[i]` と `grid[i][j]` の 2 つの添字アクセスが同じ位置から始まり、同じ文面になる。この場合は範囲が長い方（式全体の `grid[i][j]`）を残す。`quadratic::sites` は `(ソース, 開始位置, 終了位置の降順)` で整列してから `(ソース, 開始位置)` で重複を除くので、残る 1 件と `--json` の出力順は実行ごとに変わらない。統合ブランチのセルフレビュー（GE20-1）で、変更前は同じ行・列の警告が 2 件出力されることが見つかり、修正した。

## 実装と検証（2026-12-31）

- **変更内容**:
  - `src/llvm_quadratic.rs`（新規、`crate::llvm::quadratic`）: `Quadratic`（6 つの形）と `sites`。`tsuzuri build -O3` と同じ設定で `lower_std_builders` を実行して `accumulate::kept_appends` を読み、元のモジュールから自己呼び出しの引数への追記・所有配列の残りのコピー・カウンタによるリストの添字アクセスを読む。開始位置が同じ箇所は 1 件にする（D10）。
  - `src/llvm_accumulate.rs`: `Judge` に調査モード（`surveys`・`appended`・`refused`・`replaced`）を追加し、`kept_appends` と `appends_to` を追加した。昇格の判定（`judge`）の結果は変わらない。
  - `src/self_tail.rs`: `is_array_part` を `array_part`（`Part::FixedCount`・`Part::Computed`）に置き換え、`Plan::copied_parts` と `copied_array_parts` を追加した。ループ化の計画は変わらない。
  - `src/copies.rs`: `quadratic_warnings`（メッセージとヘルプ）。`src/main.rs`・`src/cache.rs`・`src/doctest.rs`: `--warn perf` の解析、ヘルプ、フロントエンドキャッシュのキー、doctest への引き渡し。
  - `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`・`src/explain.rs`・`src/explain/`: `W1016` と 3 つの種類の登録と `tsuzuri explain` のページ。
  - `std/Array.tz`・`std/List.tz`: `Array.append`・`List.item`・`List.try_item` のドキュメントコメントに計算量の注記を追加した。
  - 文書: `docs/language/05-control-and-expressions.md`（関数型の書き方の性能指針）、`docs/language/07-diagnostics.md`（`--warn perf` と `W1016`）、`docs/architecture/04-ownership-and-lowering.md`（警告の判定、`--emit llvm` と実行ファイルで異なるアロケータと LTO の条件）、`docs/architecture/01-overview-and-principles.md`（モジュール表）、`docs/benchmarks.md`（実行ファイルと同じ条件の LLVM IR を調べる手順）、`README.md`（オプション表）。
- **FP-N05 の確認（Apple M3、macOS 27.2、`distribution: none`、Apple clang 21.0.0、dev プロファイルのコンパイラ）**:

  | コマンド（`benchmarks/styles/lists`、`-O3 --cpu generic --no-kg`） | 結果 |
  | --- | --- |
  | `--emit llvm` | IR は 443,857 バイトで、`@tz.alloc.fast` の呼び出しは 0 個 |
  | `--emit llvm --allocator small` | IR は 477,237 バイトで、`@tz.alloc.fast` の定義があり、呼び出しは 18 個 |
  | `TSUZURI_TIME_PASSES=1` を付けた実行ファイルのビルド | `phases` に `split` と `units` がある（自動 ThinLTO）。`--lto full` を付けたビルドと `examples/hello` のビルドにはない |

- **PS01 の昇格とビルド条件の確認（決定事項 D6）**: 単純な `for` の追記と `Array.fold` の追記を持つプログラムの IR を調べた。`-O3` は両方を昇格し、`-O3 --trap-info` は `for` の追記だけを昇格し、`-O3 -g`・`-O0`・`-Os` はどちらも昇格しなかった。
- **検証結果**（スロット経由で実行。Apple M3、macOS 27.2）:
  - `cargo fmt --all -- --check`、`cargo clippy --workspace --lib --bins -- -D warnings`、`cargo clippy --locked --test suite_frontend -- -D warnings` は通過した。
  - `cargo nextest run --locked --test suite_frontend` は 702 件のうち 701 件が通過した。失敗した 1 件は `explain::the_docs_list_every_kind` で、`docs/language.md` の `diagnostic-kinds` ブロックに `W1016` の行がないことを報告する（再生成で解消する）。
  - 変更したファイルに関係するテストを名前で選んで実行し、すべて通過した。単体テスト（`cargo nextest run --locked --workspace --lib --bins -E 'test(/explain|cache|accumulate|self_tail|parses_warn|rejects_removed|diagnostic_kind|doctest/)'`）は 83 件、`suite_stdlib` の `fusion_law::`（PS01）・`std_tags::`・`std_examples::`・`std_name_ledger::`・`std_argument_order::` は 66 件、`suite_ownership` の `ownership::`・`slices::`・`last_use::`・`copy_cost::` は 122 件、`suite_codegen` の `tail_recursion::`（PS02・PS03）・`call_specialization::` は 66 件、`suite_tooling` の `kg_std::`・`docs::`・`doc_tags::`・`doctest::`・`guide::`・`mcp::` は 115 件である。
  - このコミット単体の `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs` は、4 つの検査のうち `codes` が「`W1016` is emitted but missing from docs/language.md」で失敗する。`node scripts/gen-docs.mjs --check` は、`docs/language.md`・`docs/architecture.md` と `diagnostic-kinds` ブロックが古いと報告する。
  - 作業ツリーで `node scripts/gen-docs.mjs` を実行した状態（「11 blocks checked, 1 updated」。生成物はコミットせず、検査のあとで元に戻した）では、`gen-docs.mjs --check` が「0 stale」、`check-cli-docs.mjs` が「4 checks, 0 failed」になり、`suite_frontend` の `explain::`・`diagnostic_kinds::` とこのチケットのテストの 28 件がすべて通過した。変更した Markdown への `node scripts/check-links.mjs --into` の結果は、移動したこのチケットへの他ファイルからのリンク 6 件（`_features/README.md` の 2 件、`_perfs/README.md` の 1 件、PW33 の 2 件、PS03 の 1 件）だけが切れている状態で、親ブランチの統合時に修正する。
- **統合ブランチのセルフレビューの修正（GE20-1、2026-12-31）**: 入れ子のリストの `grid[i][j]` で同じ行・列の `W1016` が 2 件出力される不具合を修正した（D10）。テストに、内側のループの上限で読む行（`List.len (ref grid[i])`）と要素（`grid[i][j]`）の 2 か所を追加し、`grid[i][j]` の警告の範囲が式全体であることを検査する。あわせて、テストのプログラムと文書の分割統治の例を `xs[..<middle]` に直した。素の `..` のスライスは終端を含むので、変更前のテストのプログラムの `halves`（`xs[..middle]`）は要素数 2 の配列で再帰が終わらなかった（テストは `check` だけを実行するので、結果には影響していなかった）。固定個として判定されるスライスの表記も `ref xs[..<xs.length - k]` に直し、終端を含む `..` と `^k` の形を検出しない形に追記した（D5）。
  - 修正後の `tsuzuri check --warn perf --json` は、レビューの再現プログラムで 6 件（`grid[i][j]` の位置は 1 件で、範囲は 10 バイト）、テストのプログラムで 15 件になり、3 回の実行の出力は同一だった。テストのプログラムは `tsuzuri run` で終了コード 0 で完走した。
  - `cargo fmt --all -- --check`、`cargo clippy --workspace --lib --bins -- -D warnings`、`cargo clippy --locked --test suite_frontend -- -D warnings` は通過した。`cargo nextest run --locked --test suite_frontend` は 702 件のうち 701 件が通過し、失敗した 1 件は再生成待ちの `explain::the_docs_list_every_kind` である。
- **PR レビューの修正（2026-12-31、PR #416）**: Copilot の指摘 2 件を再現し、修正した。
  - カウンタを含むが、カウンタとともに増減しない添字（`List.item (i % 2) xs`、`xs[i - i]`）が `quadratic_list_index` として報告されていた。添字がカウンタそのもの、またはカウンタとともに増減する値とカウンタを読まない値の和・差・積である場合だけを報告する（`moves_with`）。`xs[table[i]]` のような添字は、読む位置がわからないので報告しない。ビット数の少ない型への変換を通る添字（`(i as i8u) as i64`）も、上限があるので報告しない（2 回目のレビューの指摘）。
  - 本体に `return` がある関数の `[v, ..rest] -> v + f rest` が報告されていなかった。コード生成は、この関数の自己呼び出しをループにしないので、残りの配列が毎回コピーされる（2,000 要素から 4,000 要素で、プログラム全体の命令数が 25.4 M から 58.1 M に増える）。コード生成の `wrap_plan` の条件を `io_direct::may_jump_wrapped` に切り出し、`copied_array_parts` の呼び出し元と共有した。
  - テスト: `ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form` に、`return` のある再帰、`ws[2 * i + 1]`・`ws[^i]`（報告する）、`vs[i as i64]`（32 ビットのカウンタ。報告する）、`i % 2`・`i - i`・`(i as i8u) as i64`（報告しない）を追加した。
