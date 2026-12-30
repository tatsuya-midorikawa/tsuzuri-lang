# PM36: メインスレッドおよび再帰 `tzroutine` の仮想スタック予約サイズ拡大とマニフェスト・CLI 上限設定

| 項目 | 内容 |
| --- | --- |
| ID | PM36 |
| 分類 | メモリ・ランタイム（深い非末尾再帰におけるスタックオーバーフロー回避と仮想スタック予約サイズ設定） |
| 優先度 | P1（TRMC やアキュムレータ変換の対象外となる一般の深い再帰がメインスレッド 8 MiB・`tzroutine` 1 MiB で早期トラップする制限を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A04 の 3、FP-L11）・[PM13](_completed/PM13-tzroutine-static-stack-sizing-and-tiered-pools.md)・[E14](../_features/_completed/E14-trap-boundary-and-stack-guard.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A04（スタック予約部）, FP-L11 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（既定の仮想アドレス予約サイズおよび `Tsuzuri.toml`／CLI オプションの追加を伴うため、浅い再帰プログラムでのピーク RSS 非増加を実測提示した上で承認を得る。`ci:full` 対象） |
| 主な影響ファイル | `src/driver.rs`, `src/llvm_tzroutine_stack.rs`, `src/package.rs`, `src/runtime/tzroutine.c`, `src/runtime/stack.c`, `tests/stack_overflow.mjs`, `docs/language/06-numerics-recursion-abi.md` |

## 実装者向け早見

- ループ化できない一般の非末尾再帰（複数再帰や複雑な後処理を伴う木走査など）が、メインスレッドの OS 既定スタック（macOS 8 MiB、Windows 1 MiB 等）および再帰呼び出しを含む `tzroutine` の既定スタック（1 MiB、`src/llvm_tzroutine_stack.rs:14-17`）で早期にスタックオーバーフローを起こす制限を緩和します（FP-A04 の 3、FP-L11）。
- OS のデマンドページング（仮想アドレス予約のみを拡大し、実際にアクセスされたページのみが物理 RSS になる性質）を活用し、マニフェスト（`Tsuzuri.toml`）および CLI オプションから上限を制御できるようにします。

## 目的

1. 深い再帰を使わない通常のプログラムや非再帰 `tzroutine`（PM13 の 48 KiB／128 KiB ティア）の物理 RSS を一切増やさずに、再帰処理の完走可能深さを引き上げる。
2. 利用者がワークロードに応じてスタック予約上限を明示設定できるようにし、一度アクセスした物理ページはスレッド／`tzroutine` 終了まで保持される特性を仕様書に明記する。

## 現状と計測

- `lists-owned/map-rec` は 100,000 要素では完走するが 1,000,000 要素では 8 MiB スタック上限に達してトラップする。再帰を含む `tzroutine` は既定 1 MiB のためさらに浅い段数でトラップする。

## 変えてはいけない意味

- ガードページによる安全なスタックオーバーフロートラップ検出（E14、`tests/stack_overflow.mjs`、SIGSEGV 暴走ではなく言語トラップとして捕捉・終了する保証）を全 5 ホスト＋WASM で維持すること。
- 非再帰 `tzroutine` の C10K〜C100K 省メモリ階層プール（PM13）の仮想・物理メモリ使用量を悪化させないこと。

## 進め方

### Phase 1: リンカ／ランタイムの仮想スタック予約制御と `tzroutine` 再帰ティア拡張
- ネイティブリンカ引数（macOS `-Wl,-stack_size`、Windows `/STACK`、Linux `setrlimit` またはワーカー起動）および `src/llvm_tzroutine_stack.rs` の再帰ティア予約サイズを設定可能にする。
- `examples/hello` および `apps` 11 種目のピーク RSS が変化しないことと、1,000,000 段の非末尾再帰が完走することを実測する。

### Phase 2: CLI／マニフェスト設定と仕様書・CLI ドキュメント更新（要承認）
- CLI／`Tsuzuri.toml` のスタックサイズ指定と `docs/language/06-numerics-recursion-abi.md`・`tsuzuri-docs` を更新する。

## テスト計画

- `node tests/stack.mjs target/debug/tsuzuri`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/tzroutine_runtime.mjs target/debug/tsuzuri`
- `sh scripts/check-runtime-includes.sh`

## 受け入れ条件

- [ ] 浅いスタックしか使わない既存プログラム（`hello`・`apps`・非再帰 `tzroutine`）のピーク RSS が増加しない。
- [ ] 無限再帰に対して全ホストで従来どおり安全なスタックオーバーフロートラップが報告される（`stack_overflow.mjs` 通過）。
- [ ] 深い再帰が拡張後の予約スタック内で完走し、設定方法と物理ページ保持特性がドキュメントに明記されている。
