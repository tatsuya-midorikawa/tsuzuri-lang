# PR99: `tsuzuri_tz_scope_run` のスタック一括確保、呼び出しスレッド計算参加、およびバッチ投入・並列起床（`tzr_wakep_n`）

| 項目 | 内容 |
| --- | --- |
| ID | PR99 |
| 分類 | 性能（並行ランタイム `tzroutine`・フォークジョイン低遅延化） |
| 優先度 | P2（`cpp/task_parallel` の 1 呼び出しあたり 18 回ヒープ確保・50 回超ロック獲得・直列カーネル起床連鎖・呼び出しスレッド休眠を解消し、0.2911 ms 対 Blood 0.2506 ms の 40.5 µs 差を詰める） |
| 規模 | M |
| 依存 | ([GC19](../_features/_completed/GC19-wake-an-idle-processor-after-handoff-and-yield.md)) |
| 後続 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PR46](_completed/PR46-tzroutine-worker-burst-adaptive-spin.md)・[TZ01](../_features/_completed/TZ01-tzroutine-runtime.md)・[TZ11](../_features/_completed/TZ11-parallel-on-scheduler.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max / `generic` 計測と `src/runtime/tzroutine.c` 監査から起票） |
| 承認 | 不要（公開 API・デッドロック検出・プリエンプション・トラップ伝播の意味論不変） |
| 主な影響ファイル | `src/runtime/tzroutine.c`, `src/llvm_parallel.rs`, `tests/tzroutine.rs`, `tests/parallel.rs` |

## 目的

`Routine.scope` および `Parallel.*` のフォークジョイン（特にホストスレッドからの短時間バースト）で発生しているクロススレッド確保、ロック嵐、呼び出しスレッド遊休、直列カーネル起床連鎖を除去し、persistent ワーカープール（Blood `PoolTasks` / C++ / Rust）と同等以下の起動・合流遅延を達成する。

## 現状

`benchmarks/cpp/Kernels.tz:131-138` の `cpp/task_parallel`（16 分割、Apple M1 Max 10 コア、`-O3 --cpu generic`）:

- Blood `0.0.22`（`PoolTasks` / `run_workers`、ワーカー 0 を呼び出しスレッドで実行）: **0.2506 ms**
- Tsuzuri（`Routine.scope` → `tsuzuri_tz_scope_run`、`src/runtime/tzroutine.c:3934-3949`）: **0.2911 ms**（差 **+40.5 µs**）

`src/runtime/tzroutine.c` に次の 4 つの複合オーバーヘッドがある。

1. **1 呼び出しあたり 18 回の `malloc`/`calloc`/`free`（うち 16 回がクロススレッド解放）**:
   - `tsuzuri_tz_scope_enter` と `tsuzuri_tz_scope_run` がそれぞれ `calloc(1, sizeof(tzr_scope))` + `free`（`tzroutine.c:2704, 2750, 3948`）し、さらに `16 × malloc(sizeof(tzr_scope_child))` を呼び出しスレッドで確保してワーカースレッド側で `free` する（`tzroutine.c:3930, 3944`）。
2. **ホスト呼び出しスレッド（pseudo-G、`m == NULL`）が計算ゼロで 2 回の OS スリープ／起床を払う**:
   - `tsuzuri_tz_scope_run` は 16 個の G を spawn した直後に `tzr_scope_wait` → `tzr_park` → `ulock_wait`（`tzroutine.c:2081, 3947`）で休眠し、最後の子完了時の `ulock_wake` を待つ（Blood や C++・Tsuzuri 自身の `tsuzuri_tz_parallel` は呼び出しスレッドでチャンク 0 を直接実行する）。
3. **50 回超のグローバルロック獲得**:
   - `m == NULL` のため 16 回の `tzr_spawn` ごとに `gfree_lock`（`tzroutine.c:2369`）・`scope->lock`（`tzroutine.c:2727`）・`tzr_sched.lock`（`tzroutine.c:1308`）を個別に獲得する。
4. **`tzr_wakep` の直列デイジーチェーン起床（`tzroutine.c:1388-1402, 1793`）**:
   - [PR46](_completed/PR46-tzroutine-worker-burst-adaptive-spin.md) の `tzr_park_spin`（`(cur + 1) * 2 < nprocs`、`tzroutine.c:1618`）は 10 コア環境でスピン数を最大 4 に制限するため、残り 5〜6 ワーカーがカーネル休眠に入る。
   - `tzr_wakep()` の `nmspinning: 0 → 1` CAS が 1 体だけ起こし、起きた M がロック獲得・G 取得・`nmspinning` 減少後に次の M を起こす直列連鎖（5〜6 ホップ × 5〜7 µs ≈ **25〜35 µs**）が発生する。

## 進め方

[GC19](../_features/_completed/GC19-wake-an-idle-processor-after-handoff-and-yield.md) 完了後に同じファイル（`src/runtime/tzroutine.c`）を触る前提で以下を実装する。

1. **`tzr_scope` と `tzr_scope_child[<= 32]` のスタック一括確保**: `n <= 32` では呼び出しスタック（超過時のみ 1 回の連続ヒープ確保）に配置し、16〜18 回の `malloc`/`free` とクロススレッド解放をゼロにする。
2. **バッチ G 確保・一括投入（`tzr_spawn_batch`）**: `tsuzuri_tz_scope_run` および `tsuzuri_tz_parallel`（`tzroutine.c:3844-3860`）で、`k` 個の G を `gfree_lock` 1 回・`tzr_sched.lock` 1 回で一括確保・一括投入する。
3. **並列起床（`tzr_wakep_n(need)`）**: `need` 個の仕事を投入した際、最大 `min(need, idle_p)` 個の休眠 P/M を 1 度のロック区間で取り出し、`tzr_note_wake` を一斉に発行して直列起床連鎖を解消する。
4. **呼び出しスレッドのインライン実行**: `tsuzuri_tz_scope_run` のチャンク 0（トラップ捕捉・`scope` 記録と整合させた範囲）を呼び出しスレッドで直接実行し、他ワーカー完了待ちが必要な場合のみ残りの期間だけ待機する。

## 受け入れ条件

- [x] `cpp/task_parallel` で `tsuzuri_tz_scope_run` の `malloc`/`free` が 0 回（`n <= 32`）になり、Blood（`0.2506 ms`）との 40.5 µs 差が大幅に短縮される。
- [x] `n = 0, 1, 16, 32, 33`、子タスク内トラップ伝播、ネスト `Routine.scope`、デッドロック検出が `tests/tzroutine.rs`・`tests/parallel.rs`（TSan・ASan 含む）で全件通過する。
- [x] `sh scripts/check-runtime-includes.sh` が通過し、`tests/platforms.mjs` 契約を保つ。

## 実装と検証（2026-12-28）

### 実装内容
1. **スタック一括確保とクロススレッド `free` 解消 (`src/runtime/tzroutine.c`)**:
   - `tsuzuri_tz_scope_run` で `n == 0` を即時返却し、ネイティブ側で `tzr_scope local_scope` と最大 32 件の `tzr_scope_child stack_children[32]` を呼び出しスタック上に配置（超過時のみ呼び出しスレッド側で 1 回の連続ヒープ確保・解放）。`tzr_scope_child_run` からの `free(arg)`（クロススレッド解放）を完全に除去。
   - `tzr_g` に非ネスト境界用の再利用スロット `boundary_scope` を埋め込み、`tsuzuri_tz_scope_enter` / `tsuzuri_tz_scope_leave` / `tsuzuri_tz_boundary_leave` の通常境界でも `calloc`/`free` をゼロ化。
   - デッドロック検出による早期返却（`tzr_scope_wait` が 1）時はコールドパス `tzr_scope_reparent_deadlocked` で残存 G の `scope`/`spawn_scope` をヒープ `tzr_scope` へ移し替え、ASan / `--trap-mode return` 環境でもスタック解放後参照を防止。
2. **バッチ G 確保・一括投入 (`tzr_galloc_batch`, `tzr_globrunqput_batch`, `tzr_runqput_batch`, `tzr_spawn_batch`)**:
   - `tzr_spawn_batch` を新設し、`scope->live`・`ngoroutines`・`next_id` の更新を各 1 回、`gfree_lock` と `tzr_sched.lock`（ホストスレッド投入時）の獲得をチャンク単位 1 回へ集約。
   - `tsuzuri_tz_scope_run`・`tsuzuri_tz_parallel`・`tsuzuri_tz_parallel_worker` の全ヘルパー投入を `tzr_spawn_batch` に統一（WASM `TZR_JSPI` 向けに `src/runtime/tzroutine-jspi.h` へ互換 `tzr_spawn_batch` を追加）。
3. **並列マルチ起床 (`tzr_wakep_n_locked`, `tzr_wakep_n_finish`, `tzr_wakep_n`)**:
   - `tzr_sched.lock` 1 回のクリティカルセクションで `min(need - nmspinning, npidle, 64)` 個の休眠 P/M ペアを一括取得し、`nmspinning` を事前加算した上でアンロック後に `tzr_note_wake`（および初回起動 M の `tzr_thread_start`）を並列発行して直列デイジーチェーン起床を解消。
4. **呼び出しスレッドのインライン参加 (`tsuzuri_tz_scope_run`)**:
   - トラップ境界外（`!tzr_trap_boundary()`）かつネイティブ実行時、チャンク `1..n-1` を `tzr_spawn_batch` で投入した直後に `g->spawn_scope = &local_scope` を設定してチャンク 0 を呼び出しスレッド上で直接実行し、戻った後に `g->spawn_scope` を復元して残り完了のみ待機。
5. **回帰テスト (`tests/tzroutine_runtime.c`, `tests/tzroutine.rs`, `tests/parallel.rs`)**:
   - `tests/tzroutine_runtime.c` (`test_scope_run`): `n = 0, 1, 16, 32, 33, 34`、ネスト `tsuzuri_tz_scope_run`＋チャンク 0 子 spawn、スタック `tzr_scope` デッドロック検出・reparent (`child-deadlock-scope-run`) を追加（通常 / ASan / TSan・`-O0` / `-O3`・`P=1` / `P=4` で検証）。
   - `tests/tzroutine.rs` (`pr99_scope_run_sizes_nested_trap_and_deadlock`): `n = 0, 1, 16, 32, 33`、ネスト `Routine.scope`、チャンク 0（インライン）およびワーカー子タスクのトラップ伝播、デッドロック検出を `-O0` / `-O3`・`P=1` / `P=4` で検証。
   - `tests/parallel.rs` (`pr99_parallel_batch_spawn_and_multi_wakeup`): `Parallel.init` / `map` / `reduce` / `init_with_worker` を `n = 0, 1, 16, 32, 33, 1024`・`-O0` / `-O3`・`P=1` / `P=4` で検証。

### 検証コマンドと結果
- `sh scripts/check-runtime-includes.sh`: PASS（74 files）
- `node tests/platforms.mjs`: PASS
- `cargo fmt --all -- --check`: PASS
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins --test suite_concurrency -- -D warnings`: PASS
- `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_concurrency -E 'test(tzroutine::) | test(parallel::)' | cat`: PASS（39/39）
- `node scripts/slot.mjs -- node tests/tzroutine_runtime.mjs target/debug/tsuzuri`: PASS（1276/1276 runs、`-O0` / `-O3`・ASan・TSan 含む）
- `node scripts/slot.mjs -- node tests/tzroutine_wasm.mjs target/debug/tsuzuri`: PASS（`-O0` / `-O3` JSPI 全件通過）
- `benchmarks/cpp/Kernels.tz` (`tz_task_parallel`, `-O3 --cpu generic`, Apple Silicon):
  - `count=500000`: BEFORE med `2.1610 ms` -> AFTER med `1.9238 ms`（-237 µs）
  - `count=10000`: BEFORE min `0.0774 ms` / med `0.0818 ms` -> AFTER min `0.0677 ms` / med `0.0767 ms`
  - `tsuzuri_tz_scope_run`（`n <= 32`）および非ネスト `tsuzuri_tz_scope_enter` のホットパス `malloc`/`calloc`/`free` 回数: 0 回。

### 文書更新
- 並行ランタイムの内部最適化（公開 API・意味論・診断不変）のためユーザー向け仕様・`tsuzuri-docs` の更新は不要。

### 主な変更ファイル
- `src/runtime/tzroutine.c`, `src/runtime/tzroutine-jspi.h`, `tests/tzroutine_runtime.c`, `tests/tzroutine.rs`, `tests/parallel.rs`
