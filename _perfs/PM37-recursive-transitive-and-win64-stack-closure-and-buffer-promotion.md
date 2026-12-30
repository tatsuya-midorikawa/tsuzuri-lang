# PM37: 非エスケープクロージャ環境の再帰関数・推移キャプチャ・Windows スタック配置拡張と一時小バッファのスタック昇格拡大

| 項目 | 内容 |
| --- | --- |
| ID | PM37 |
| 分類 | メモリ・エスケープ解析（クロージャ環境および一時小バッファのヒープ確保除去とスタック配置範囲の拡大） |
| 優先度 | P1（再帰関数内・ネストラムダ・Windows ターゲット・小実行時サイズの一時バッファで不必要に残っているヒープ確保を除去する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-C10、FP-L08）・[PM12](_completed/PM12-non-escaping-small-array-stack-promotion.md)・[PM29](_completed/PM29-non-escaping-ce-thunk-and-small-buffer-stack-promotion.md)・[PR55](_completed/PR55-generic-pipeline-callback-specialization-and-uncurried-apply.md) |
| 親 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 担当提案 ID | FP-C10, FP-L08 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（フレーム予算 4,096 B を守る内部スタック昇格条件の精密化であり、言語意味論を変更しない） |
| 主な影響ファイル | `src/llvm_escape.rs`, `src/llvm_frame.rs`, `src/llvm/emitter_expr.rs`, `tests/suite_codegen.rs`, `tests/windows.mjs` |

## 実装者向け早見

- 現行のエスケープ解析とフレーム配置（`src/llvm_escape.rs:68-175, 593`、`src/llvm_frame.rs:15-19, 379-391`、`src/llvm/emitter_expr.rs:258-266`）にある過度な保守的制限を解消します。
  1. **FP-C10**: (a) 非エスケープの別クロージャにキャプチャされた内側クロージャへの非エスケープ性の推移伝播、(b) 再帰関数内であっても当該フレーム内で寿命が完結し末尾呼び出し引数へ渡されないクロージャの固定エントリ `alloca` 配置、(c) Windows ターゲットにおける固定サイズエントリフレーム予算内でのスタック環境配置（`_chkstk` 爆発を起こさないエントリ固定枠のみ）。
  2. **FP-L08**: 小バッファのスタック昇格（PM12・PM29）について、再帰関数内でも当該呼び出しフレーム内で寿命が完結する非エスケープバッファ、および `once` クロージャ内・実行時サイズでも小上限（例: 256〜512 B）以下であれば固定スタック枠（超過時はヒープへフォールバック）を使えるように拡張する。

## 目的

1. LLVM がインライン展開しきれない再帰関数や多段コンビネータ・Windows ビルドでのクロージャ環境ヒープ確保を削減する。
2. 小規模な一時配列を反復生成する関数型コードの `@tz.alloc`／`@tz.free` 回数を削減する。

## 変えてはいけない意味

- ループ内で動的 `alloca` を成長させないこと（すべてのスタックスロットは関数のエントリブロックに固定サイズで配置し、1 関数あたりのスタック昇格予算 4,096 B を厳守する）。
- 再帰呼び出しや `musttail` 呼び出し先へ自身のフレーム上のスタックアドレスを渡して Use-After-Return（UAR）を起こさないこと（実引数や戻り値へ到達し得る値、および `musttail` 呼び出しをまたいで生存するスロットは厳密に除外する）。
- WebAssembly 上限付きヒープにおける過大サイズの確保失敗（`WasmHeapFits`）トラップ意味論を維持すること。

## 進め方

### Phase 1: 推移的非エスケープ伝播と Windows 固定エントリスタック環境（FP-C10）
- `src/llvm_escape.rs` で非エスケープクロージャへのキャプチャを推移的に追跡し、Windows でもエントリ固定 4,096 B 予算内のスタック環境を有効化する。
- 再帰関数内で再帰呼び出し実引数に渡らない局所寿命クロージャをエントリ固定スロットへ配置する。

### Phase 2: 一時小バッファのスタック昇格拡大（FP-L08）
- `llvm_escape.rs`／`llvm_frame.rs` で、再帰関数内の単一フレーム完結バッファ、`once` クロージャ内バッファ、および小上限分岐付き実行時長バッファの固定枠利用を追加する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/windows-pe.mjs target/debug/tsuzuri`
- ASan／UBSan 付きテストおよび深い再帰でのスタック消費非増加テスト

## 受け入れ条件

- [ ] ネストした非エスケープラムダ、再帰関数内の局所コールバック、および Windows ターゲットの非エスケープクロージャで `@tz.alloc` が出力されない。
- [ ] 小上限内の非エスケープ一時配列がスタック固定枠を利用し、上限超過時はヒープ確保へ安全にフォールバックする。
- [ ] 全 `alloca` がエントリブロックにのみ存在し、`musttail` と ASan テストがすべて通過する。
