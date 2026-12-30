# GE12: `Effects::expr_disjoint_with_env` が `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の要素インスタンスを辿らない

| 項目 | 内容 |
| --- | --- |
| ID | GE12 |
| 分類 | 不具合（効果検査・ストリーム融合の前提判定の抜け） |
| 優先度 | P2（`pure def` の検査は [GC78](GC78-pure-check-misses-element-instances.md) で修正済みであり、特殊化コールグラフ上の `@no_trap`・`@no_alloc` も要素インスタンスを検出する。一方、ストリーム融合の `p_is_silent` などが呼ぶ `Effects::expr_disjoint_with_env` が要素インスタンスの効果を見落とす） |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [GC78](GC78-pure-check-misses-element-instances.md)（`src/pure_rules.rs` の同型不具合。修正済み）, [GB89](GB89-fusion-loses-negative-length-and-heap-limit-traps.md)（`fusion_law.rs` の `p_is_silent` 判定）, [GD14](GD14-fused-output-allocated-before-producer-traps.md)（`fusion_law.rs` の確保失敗遅延と `p_is_silent`） |
| 親 | [PW32](../../_perfs/_completed/PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md) |
| 状態 | done |
| 起票 | 2026-12-25（PW14 統合レビュー中の範囲外調査で発見。`src/effects.rs:5292-5307` と `src/fusion_law.rs` の呼び出し経路を確認） |
| 承認 | 不要（`GC78` および言語仕様どおり、要素インスタンスの効果を正しく保守的に反映する修正） |
| 影響 | `src/fusion_law.rs` のストリーム融合において、プロデューサまたは `between_bindings` がタプル・配列・リストの `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` を含み、その要素のユーザー定義 `Eq`・`Ord`・`Hash`・`Display`・`Format` インスタンスが `Trap`・`Alloc`・`Diverge`・`Extern` を起こすケース |
| 主な影響ファイル | `src/effects.rs`（`Effects::expr_disjoint_with_env`、`:5292-5307`）, `tests/fusion_law.rs`, `tests/fixtures/fusion_traps/Main.tz` |
| 再現 | 「現状」を参照 |

## 現状

- `src/effects.rs:2681-2689`（特殊化コールグラフ上で `@no_trap`・`@no_alloc` を検査する経路）は、`$intrinsic.Eq.eq`・`$intrinsic.Ord.lt`・`$intrinsic.Hash.hash`・`$intrinsic.Display.display` 経由で要素インスタンスを辿るため、PW14 統合前の `target/debug/tsuzuri check` でも `Boom`（`1 / 0`）および `AllocEq`（`Array.init 500 ...`）を含むペアに対する `@no_trap`・`@no_alloc` は `E1031` で拒否されることを確認済み。
- 一方、`Effects::expr_disjoint_with_env`（`src/effects.rs:4951-`、特に `:5292-5307`）は `src/fusion_law.rs`（`:233`・`:2337`・`:2415`・`:2472`）から呼ばれるが、以下の式でオペランド（`args` / `hole.operand`）しかスタックに積まず、要素の `Eq`・`Ord`・`Hash`・`Display`・`Format` インスタンスの関数（`args` の 3 要素目以降・2 要素目以降・`hole.method`）を検査していない。
  - `TypedExprKind::StructuralCompare(_, args)`
  - `TypedExprKind::StructuralHash(args)`
  - `TypedExprKind::StructuralDisplay(args)`（`Effect::Alloc` のみ無条件拒否し、要素メソッドの `Trap`・`Diverge`・`Extern` を辿らない）
  - `TypedExprKind::Interpolated(interp)`（`Effect::Alloc` のみ無条件拒否し、`hole.method` の `Trap`・`Diverge`・`Extern` を辿らない）
- これにより、要素インスタンスがトラップする式をストリーム融合が「無音（`!Trap`）」と誤判定し、早期リターンを持つコンシューマとの融合でトラップが失われるほか、`Atomic` などの副作用を持つ要素インスタンスを含むプロデューサが融合対象として受理される。具体的な再現ケースは `tests/fusion_law.rs`（`ge12_fusion_checks_structural_and_interpolation_element_instances`）および `tests/fixtures/fusion_traps/Main.tz`（`struct_eq_before_exit`）へ追加して検証した。

## 修正方針

- `Effects::expr_disjoint_with_env`（現行の `FusionEffects::expr_disjoint_with_env`）の `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の各アームで、[GC78](GC78-pure-check-misses-element-instances.md)（`src/pure_rules.rs` の `Scanner::check_call`）と同様に要素メソッドの式／関数 ID も検査対象に含め、既存の `Call` と同じく `forbidden` および再帰・予算制限に従って効果を確認する。
- 回帰テストを `tests/fusion_law.rs`（必要なら `tests/fixtures/fusion_traps/Main.tz`）に追加し、要素インスタンスがトラップするプロデューサが融合のトラップ順序保証を壊さないことを確認する。

## 受け入れ条件

- [x] `FusionEffects::expr_disjoint_with_env` が `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の要素インスタンスを検査し、禁止効果（`Trap`・`Alloc`・`Diverge`・`Extern`）を含む場合に `false` を返す。
- [x] 副作用もトラップも持たない通常の構造比較・ハッシュ・表示・文字列補間に対する既存の融合テストと `-O3` IR で既存の融合が維持される。
- [x] 回帰テストを追加し、`cargo nextest run --locked --test suite_stdlib -E 'test(fusion_law)'`（`tests/fusion_law.rs` は `suite_stdlib` バイナリに属する）および `node tests/features.mjs target/debug/tsuzuri fusion_traps` が通過する。

## 実装と検証（2026-12-30）

### 変更内容

- `src/effects.rs`: `FusionEffects::expr_disjoint_with_env` に `check_element_method` 補助クロージャを追加し、`K::StructuralCompare`（`expr.ty == Type::I64` のときは `args[3..]`、それ以外は `args[2..]`）、`K::StructuralHash`（`args[1..]`）、`K::StructuralDisplay`（`expr.ty == Type::Unit` のときは `args[2..]`、それ以外は `args[1..]`）、`K::Interpolated`（各 `hole.method`）の要素インスタンスメソッドを検査対象に含めた。組み込みメソッドは `stack` 上の既存の `K::Function(FunctionRef::Builtin(_))` 検査へ委譲し、ユーザー定義メソッドは `check_resolved_call` で `forbidden` と再帰・予算制限に従って検査する。
- `tests/fusion_law.rs`: `ge12_fusion_checks_structural_and_interpolation_element_instances` を追加し、(a) `Eq`・`Ord`・`Hash` の要素インスタンスがゼロ除算トラップを起こす場合に早期リターン手前の融合が抑止されトラップが保持されること（IR で `@tz.alloc(` を確認し、`Domain.run` で Native `-O0`・`-O3` を実行）、(b) `Display`・`Format`・`Eq`・`Hash` の要素インスタンスが `Atomic.fetch_add` を呼ぶ場合に融合が抑止され `between_bindings` の `Atomic.load` 順序が保たれること（Native・WASM32 の `-O0`・`-O3` および Fast `-O0` で実行）、(c) 純粋でトラップしない要素インスタンス（`Eq`・`Ord`・`Hash`・`Display`・`Format`）では中間配列の `@tz.alloc(` が 0 件のまま融合が維持されることを検証した。
- `tests/fixtures/fusion_traps/Main.tz`・`tests/features.mjs`: `struct_eq_before_exit` を末尾に追記し、`fusion_traps` スイートの Native・WASM（`-O0`・`-O3`）で通常値（`n = 1` → `1`）とゼロ除算トラップ（`n = 3` → `"integer division by zero"`）を検証するケースを追加した。
- `docs/architecture/04-ownership-and-lowering.md`: `FusionEffects` の記述へ、`expr_disjoint_with_env` が `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の要素インスタンスメソッドも検査する旨を追記した（`docs/architecture.md` の再生成は統合フェーズで実施）。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過（終了コード 0）
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo clippy --workspace --test suite_stdlib -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(fusion_law)'`: 24 件通過・0 件失敗（414 件スキップ）
- `node scripts/slot.mjs -- cargo build --locked && node tests/features.mjs target/debug/tsuzuri fusion_traps`: 通過（`fusion_traps: native/WASM at O0/O3 passed`、`features: 4 cases passed`）

### 変更したファイル

- `src/effects.rs`
- `tests/fusion_law.rs`
- `tests/fixtures/fusion_traps/Main.tz`
- `tests/features.mjs`
- `docs/architecture/04-ownership-and-lowering.md`
- `_features/_completed/GE12-effects-expr-disjoint-skips-structural-and-interpolation-element-instances.md`（`_features/` から移動）
