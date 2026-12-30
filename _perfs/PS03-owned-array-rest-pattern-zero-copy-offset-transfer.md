# PS03: 最終使用所有配列の先頭分解パターン `[v, ..rest]` のゼロコピーオフセット転送

| 項目 | 内容 |
| --- | --- |
| ID | PS03 |
| 分類 | 実行速度（所有配列パターンマッチの $O(N)$ 再確保・コピー除去と $O(N^2)$ 再帰の $O(N)$ 化） |
| 優先度 | P0（所有配列を `match xs with | [v, ..rest] -> loop rest` で走査する再帰が毎回 `len - 1` の新規配列を確保・コピーして $\Theta(N^2)$ になっている罠を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A07）・[PR68](_completed/PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md)・[GE20](../_features/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A07 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（最終使用所有値のバッファ所有権引き継ぎと自己末尾ループまたは基底ポインタ保持デストラクタによる内部最適化） |
| 主な影響ファイル | `src/llvm_control.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_drop_plan.rs`, `src/self_tail.rs`, `tests/suite_ownership.rs`, `tests/suite_codegen.rs` |

## 実装者向け早見

- リストの `v :: rest` には PR68 で最終使用時の残り要素ゼロコピームーブが入っている一方、所有配列 `[T]` の `[v, ..rest]`（および `[.., rest, v]`）パターンは最終使用であっても残り `len - 1` 要素の新規配列を毎回ヒープ確保してコピーしているため、再帰走査が $\Theta(N^2)$ になる非対称性を解消します（FP-A07）。
- `rest` が自己末尾再帰の次反復に渡される場合（最頻出パターン）は基底バッファを保持したままスライスオフセットのみを `+1` 進める定数スタックループへ変換し、一般のローカル消費でも基底ポインタとオフセットを引き継いで最終破棄時に元バッファ先頭を 1 回だけ解放します（`rest` が外部へ返却・長期保存されて元配列の大半を保持し続ける可能性があるパターンは `GE20` の警告と連携し、空間リークを起こさない条件に限定します）。

## 目的

1. `def sum (xs: own [i64]) = match xs with | [] -> 0 | [v, ..rest] -> v + sum rest`（およびアキュムレータ付き末尾再帰）の計算量を $\Theta(N^2)$（$N$ 回のヒープ確保）から $\Theta(N)$（確保 0 回）へ改善する。
2. 非 `Copy` 要素（`String`・レコード・共用体）を含む所有配列の先頭分解でも、先頭 `v` をムーブ抽出しつつ残り要素のクローンと再確保を発生させない。

## 現状と計測

- 現行の配列残余パターン `[v, ..rest]` は `rest` の型が所有配列 `[T]`（`{ ptr, len }`、先頭 `ptr` を直接 `@tz.free` に渡すコントラクト）であるため、`ptr + sizeof(T)` をそのまま `rest.ptr` に入れることができず、毎回 `len - 1` 要素の新規バッファを確保してコピーまたはムーブしている。

## 変えてはいけない意味

- `@tz.free`／`@tz.realloc` には必ず**元の確保先頭ポインタ（base pointer）**を渡すこと（オフセットを進めた内部ポインタを `@tz.free` に渡すと即座にヒープ破壊になる）。
- 非 `Copy` 要素配列で先頭 `v` をムーブした後、ループ途中でトラップや早期 `return` が起きた際に、既にムーブ済みの `0..offset` 要素を二重破棄せず、未消費の `offset..orig_len` 要素だけを破棄した上で元の `base_ptr` を解放すること。
- `rest` が関数戻り値やデータ構造フィールドへエスケープする経路では、元配列表現 `{ ptr, len }` の単一コントラクトを壊さないため従来の exact-size 切り出しを維持すること。

## 進め方

### Phase 1: 自己末尾再帰における所有配列 `[v, ..rest]`／`[..init, v]` のインプレースオフセットループ化
- `src/self_tail.rs` および `src/llvm_control.rs` で、最終使用の所有配列パラメータを `[v, ..rest]`（または末尾分解）でマッチして `rest` を自己再帰呼び出しへ渡す形を検出し、`base_ptr`・`orig_len`・現在範囲 `[start, end)` を保持するゼロ確保ループへ変換する。
- ループ正常終了時および途中トラップ／早期脱出時の未消費範囲 `[start, end)` の要素ドロップと `base_ptr` 解放を生成する。

### Phase 2: 関数内ローカル消費の `rest` スライス昇格
- `rest` が関数内で読み取り専用または更なる分解のみで消費されエスケープしない場合に、新規配列確保を省いてオフセット付きローカルビューとして扱う。

## テスト計画

- `cargo nextest run --locked --test suite_ownership --test suite_codegen`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 要素数 $50,000$ の所有配列（`[i64]` および `[String]`）を `[v, ..rest]` 末尾再帰で走査した際、追加のヒープ確保回数が **0 回**になり線形時間で完了する。
- [ ] 非 `Copy` 要素（`[String]`）の走査途中で意図的にトラップさせたテストで、リークも二重解放も起きないことが確認できる。
