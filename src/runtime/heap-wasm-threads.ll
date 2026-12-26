declare void @tsuzuri_threads_heap_lock()
declare void @tsuzuri_threads_heap_unlock()

define i32 @tsuzuri_thread_stack_probe() {
entry:
  %slot = alloca i32, align 16
  store volatile i32 1, ptr %slot
  %address = ptrtoint ptr %slot to i32
  ret i32 %address
}

define internal noalias ptr @tz.alloc(i64 %size) {
entry:
  call void @tsuzuri_threads_heap_lock()
  %result = call ptr @tz.heap.alloc.unlocked(i64 %size)
  call void @tsuzuri_threads_heap_unlock()
  ret ptr %result
}

; The slot of a moved value holds null: its drops do not take the lock (PR61).
define internal void @tz.free(ptr %pointer) {
entry:
  %null = icmp eq ptr %pointer, null
  br i1 %null, label %done, label %release
release:
  call void @tsuzuri_threads_heap_lock()
  call void @tz.heap.free.unlocked(ptr %pointer)
  call void @tsuzuri_threads_heap_unlock()
  br label %done
done:
  ret void
}

define internal ptr @tz.realloc(ptr %old, i64 %old_size, i64 %new_size) {
entry:
  call void @tsuzuri_threads_heap_lock()
  %result = call ptr @tz.heap.realloc.unlocked(ptr %old, i64 %old_size, i64 %new_size)
  call void @tsuzuri_threads_heap_unlock()
  ret ptr %result
}

define i32 @tsuzuri_thread_stack_alloc() {
entry:
  %pointer = call ptr @tz.alloc(i64 262144)
  %address = ptrtoint ptr %pointer to i32
  ret i32 %address
}

; The bytes of the blocks in use: flush cached blocks and spare empty slabs, then walk the heap from
; its start to its end and sum the capacities of the blocks that are not free.
define i64 @tsuzuri_thread_heap_live_bytes() {
entry:
  call void @tsuzuri_threads_heap_lock()
  call void @tz.heap.flush()
  %end = load i32, ptr @tz.heap.end
  %base = ptrtoint ptr @__heap_base to i32
  %rounded = add i32 %base, 15
  %aligned = and i32 %rounded, -16
  br label %walk
walk:
  %block = phi i32 [ %aligned, %entry ], [ %next, %step ]
  %live = phi i32 [ 0, %entry ], [ %updated, %step ]
  %done = icmp uge i32 %block, %end
  br i1 %done, label %exit, label %step
step:
  %pointer = inttoptr i32 %block to ptr
  %flags = load i32, ptr %pointer
  %capacity = and i32 %flags, -16
  %freebit = and i32 %flags, 1
  %inuse = icmp eq i32 %freebit, 0
  %added = add i32 %live, %capacity
  %updated = select i1 %inuse, i32 %added, i32 %live
  %next = add i32 %block, %capacity
  br label %walk
exit:
  call void @tsuzuri_threads_heap_unlock()
  %result = zext i32 %live to i64
  ret i64 %result
}
