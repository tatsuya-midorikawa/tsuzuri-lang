# PS05: クロージャ記述子の多引数直接エントリ、借用キャプチャの中間クローン除去、および読み取り専用コールバック引数の借用特殊化

| 項目 | 内容 |
| --- | --- |
| ID | PS05 |
| 分類 | 実行速度（クロージャ呼び出し規約・キャプチャ所有権・高階関数特殊化の抜本改善） |
| 優先度 | P0（`table/read-capture` の **13,173〜14,470 倍**という全ベンチマーク最大の劣化、および `callback/param-direct` の **12.5〜13.7 倍**・`fn2/curried-call` の多段カリー化コストを解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md), ([PS06](PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A03、FP-C01、FP-C02、FP-C03）・[PR55](_completed/PR55-generic-pipeline-callback-specialization-and-uncurried-apply.md)・[PR75](_completed/PR75-pipeline-function-value-callee-escape-classification.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A03, FP-C01, FP-C02, FP-C03 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（言語上の型・借用規則・エフェクト検査を変えず、カリー化中間環境と読み取りキャプチャ配列の不要なヒープ複製を除去する内部表現・特殊化改善） |
| 主な影響ファイル | `src/call_specialization.rs`, `src/closures.rs`, `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- 高階関数とカリー化クロージャにおける最大の 4 ボトルネックを一体で解決します。
  1. **FP-A03 / FP-C01（多引数クロージャ直接エントリと借用キャプチャの中間クローン除去）**:
     - 現在、`let f = \i -> acc + table[i]` のような複数段カリー化ラムダ（例: `\table acc i -> acc + table[i]` の部分適用または動的呼び出し）では、外側呼び出しが内側クロージャ環境を作るたびに読み取り専用キャプチャ `table: [i64]` をディープクローンしており、`table/read-capture` で $N$ 要素配列 × $N$ 回呼び出しの **$\Theta(N^2)$ クローン（時間比 13,173〜14,470 倍）**を引き起こしています。
     - 2〜4 引数クロージャにアンカリー化直接エントリ（`fn_uncurried(env, a1, a2, ...)`）を持たせ、全引数を渡す通常の呼び出しでは中間クロージャ確保・キャプチャ複製・多段間接呼び出しを完全にバイパスします。
     - さらに部分適用で実際に内側クロージャを生成する場合も、内側ラムダが読み取りしか行わず外側スコープより長生きしない非エスケープ借用キャプチャでは配列本体をクローンせず借用参照ビューを格納し、エスケープする動的クロージャの場合も複数引数まとめて 1 回の環境構築に畳み込みます。
  2. **FP-C02 / FP-C03（`own` 修飾なしの読み取り専用コールバック引数の特殊化と多引数コールバック展開）**:
     - `def sum_by (f: i64 -> i64) (xs: ref [i64])` のように関数型パラメータに `own` が付いていない（借用モード `BorrowOperand` の）ユーザー定義高階関数は、現在 `src/call_specialization.rs:766-805` で特殊化対象外になっており、`callback/param-direct` で **12.5〜13.7 倍**（100 万回の間接クロージャ呼び出し）かかっています。
     - コールバックパラメータが関数本体内でエスケープせず呼び出しのみに使われる場合は、借用モード（`own` なし）および 2〜4 引数コールバック（`a -> b -> c`）であっても呼び出し元の具体ラムダ／関数で特殊化し、ループ内の間接呼び出しを完全インライン化します。

## 目的

1. `table/read-capture`（13,173〜14,470 倍 → 同等）、`callback/param-direct`（12.5〜13.7 倍 → 同等）、`fn2/curried-call`・`hof/partial-binop` の間接呼び出しと中間確保を解消する。
2. ユーザーがコールバック引数にわざわざ `own` を付けなくても、標準的な高階関数定義 `def apply_all (f: 'a -> 'b) ...` が手書きループと同等の機械語へ特殊化されるようにする。

## 現状と計測

- `src/call_specialization.rs` は `own` 値渡しの関数引数や標準ライブラリパイプラインを中心に特殊化しており、`BorrowOperand` 扱いになる通常の関数型パラメータをスキップしている。
- また 1 引数ずつのクロージャ表現 `{ fn_ptr, drop_ptr, env_ptr }` しかないため、未知の 2 引数関数値 `f x y` は必ず `tmp = f(x)` で中間クロージャをヒープまたはスタックに構築してから `tmp(y)` を間接呼び出しし、その過程で非 `Copy` キャプチャを複製している。

## 変えてはいけない意味

- 部分適用結果のクロージャ `let g = f table` が `table` の生存期間を超えて関数の外へ返却・保存される（エスケープする）ケースでは、ダングリング参照を防ぐため所有権規則どおりの所有保持（または移動）を維持すること。
- 1 引数ずつ段階的に部分適用して副作用を起こす関数（`\x -> (io_effect x; \y -> x + y)`）に対し、`f a` だけ評価された時点で `y` 側の本体が先行実行されたり、`g = f a; g 1 + g 2` で `a` 側の副作用が 2 回実行されたりしないこと（アンカリー化直接エントリは本体が純粋な連続ラムダ `\a b -> body` に全引数を渡す通常の呼び出し `f a b` にのみ使う）。
- `@no_alloc` エフェクト検査の意味論を緩めないこと（静的保証ではなく最適化による除去であるため、言語仕様上のエフェクト判定とは区別する）。

## 進め方

### Phase 1: 借用モード（`own` なし）および多引数コールバックパラメータの呼び出し特殊化（FP-C02、FP-C03）
- `src/call_specialization.rs` の対象パラメータ判定を拡張し、非エスケープの借用関数パラメータ（単一引数および 2〜4 引数カリー化型）を呼び出し元のラムダ／トップレベル関数ごとに特殊化して直接呼び出しへ置換する。

### Phase 2: 多引数クロージャの直接エントリと非エスケープ読み取りキャプチャのゼロクローン化（FP-A03、FP-C01）
- 連続ラムダ `\a b -> body`（2〜4 引数）のクロージャ記述子／ヘッダにアンカリー化エントリを追加し、動的関数値であっても全引数を渡す通常の呼び出し `f a b` が 1 回の間接呼び出しで完了するようにする（1 引数部分適用時のみ従来のカリー化サンクを経由する）。
- 非エスケープの内側クロージャが外側の所有コレクション（配列・文字列・リスト等）を読み取り専用でキャプチャする際、ディープクローンではなく借用ポインタを環境へ格納する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `table/read-capture` の `-O3` 時間比・命令数比が 13,000 倍超から **1.10 以下**になり、配列クローン確保回数が **0 回**になる。
- [ ] `callback/param-direct` および `fn2/*` の `-O3` 時間比・命令数比が **1.10 以下**になる。
- [ ] エスケープする部分適用クロージャと段階的副作用を持つカリー化関数の回帰テストが `-O0`・`-O3` 双方で全件通過する。
