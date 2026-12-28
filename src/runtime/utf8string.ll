define internal void @tz.utf8string.copy(ptr %to, ptr %from, i64 %length) nounwind {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %next, %copy ]
  %done = icmp eq i64 %i, %length
  br i1 %done, label %exit, label %copy
copy:
  %source = getelementptr inbounds i8, ptr %from, i64 %i
  %destination = getelementptr inbounds i8, ptr %to, i64 %i
  %byte = load i8, ptr %source
  store i8 %byte, ptr %destination
  %next = add i64 %i, 1
  br label %loop
exit:
  ret void
}

define internal %tz.utf8string @tz.utf8string.allocate(i64 %length) nounwind {
entry:
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %allocate
zero:
  ret %tz.utf8string zeroinitializer
allocate:
  %data = call ptr @tz.alloc(i64 %length)
  %a = insertvalue %tz.utf8string zeroinitializer, ptr %data, 0
  %b = insertvalue %tz.utf8string %a, i64 %length, 1
  ret %tz.utf8string %b
}

define internal %tz.utf8string @tz.utf8string.new(ptr %source, i64 %length) nounwind {
entry:
  %out_slot = alloca %tz.utf8string, align 8
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %check_inline
zero:
  ret %tz.utf8string zeroinitializer
check_inline:
  %sso = call i1 @tz.string.sso_enabled()
  %fits = icmp ule i64 %length, 15
  %use_inl = and i1 %sso, %fits
  br i1 %use_inl, label %inline, label %heap
inline:
  store %tz.utf8string zeroinitializer, ptr %out_slot, align 8
  call void @tz.utf8string.copy(ptr %out_slot, ptr %source, i64 %length)
  %len8 = trunc i64 %length to i8
  %tag = or i8 %len8, 32
  %tag_ptr = getelementptr inbounds i8, ptr %out_slot, i64 15
  store i8 %tag, ptr %tag_ptr, align 1
  %packed = load %tz.utf8string, ptr %out_slot, align 8
  ret %tz.utf8string %packed
heap:
  %result = call %tz.utf8string @tz.utf8string.allocate(i64 %length)
  %data = extractvalue %tz.utf8string %result, 0
  call void @tz.utf8string.copy(ptr %data, ptr %source, i64 %length)
  ret %tz.utf8string %result
}

; PM32: materializes an inline SSO `utf8string` (bit 61 set) into a heap `{ ptr, i64 }` buffer for
; C ABI returns and `Utf8String.to_bytes`; heap and empty values pass through unchanged.
define internal %tz.utf8string @tz.utf8string.to_heap(%tz.utf8string %text) nounwind {
entry:
  %slot = alloca %tz.utf8string, align 8
  %word = extractvalue %tz.utf8string %text, 1
  %inl_bit = and i64 %word, 2305843009213693952
  %is_inl = icmp ne i64 %inl_bit, 0
  br i1 %is_inl, label %materialize, label %already_heap
already_heap:
  ret %tz.utf8string %text
materialize:
  store %tz.utf8string %text, ptr %slot, align 8
  %top = lshr i64 %word, 56
  %len = and i64 %top, 15
  %result = call %tz.utf8string @tz.utf8string.allocate(i64 %len)
  %data = extractvalue %tz.utf8string %result, 0
  call void @tz.utf8string.copy(ptr %data, ptr %slot, i64 %len)
  ret %tz.utf8string %result
}

define internal %tz.utf8string @tz.utf8string.concat(%tz.utf8string %left, %tz.utf8string %right) nounwind {
entry:
  %left_slot = alloca %tz.utf8string, align 8
  %right_slot = alloca %tz.utf8string, align 8
  %out_slot = alloca %tz.utf8string, align 8
  store %tz.utf8string %left, ptr %left_slot, align 8
  store %tz.utf8string %right, ptr %right_slot, align 8
  %a_raw = extractvalue %tz.utf8string %left, 0
  %aw = extractvalue %tz.utf8string %left, 1
  %a_inl_bit = and i64 %aw, -2305843009213693952
  %a_inl = icmp eq i64 %a_inl_bit, 2305843009213693952
  %a = select i1 %a_inl, ptr %left_slot, ptr %a_raw
  %a_top = lshr i64 %aw, 56
  %a_small = and i64 %a_top, 15
  %an = select i1 %a_inl, i64 %a_small, i64 %aw
  %b_raw = extractvalue %tz.utf8string %right, 0
  %bw = extractvalue %tz.utf8string %right, 1
  %b_inl_bit = and i64 %bw, -2305843009213693952
  %b_inl = icmp eq i64 %b_inl_bit, 2305843009213693952
  %b = select i1 %b_inl, ptr %right_slot, ptr %b_raw
  %b_top = lshr i64 %bw, 56
  %b_small = and i64 %b_top, 15
  %bn = select i1 %b_inl, i64 %b_small, i64 %bw
  %length = add i64 %an, %bn
  %overflow = icmp ult i64 %length, %an
  br i1 %overflow, label %fail, label %check_empty
fail:
  call void @llvm.trap()
  unreachable
check_empty:
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %check_inline
zero:
  ret %tz.utf8string zeroinitializer
check_inline:
  %sso = call i1 @tz.string.sso_enabled()
  %fits = icmp ule i64 %length, 15
  %use_inl = and i1 %sso, %fits
  br i1 %use_inl, label %inline, label %allocate
inline:
  store %tz.utf8string zeroinitializer, ptr %out_slot, align 8
  call void @tz.utf8string.copy(ptr %out_slot, ptr %a, i64 %an)
  %inl_second = getelementptr inbounds i8, ptr %out_slot, i64 %an
  call void @tz.utf8string.copy(ptr %inl_second, ptr %b, i64 %bn)
  %len8 = trunc i64 %length to i8
  %tag = or i8 %len8, 32
  %tag_ptr = getelementptr inbounds i8, ptr %out_slot, i64 15
  store i8 %tag, ptr %tag_ptr, align 1
  %packed = load %tz.utf8string, ptr %out_slot, align 8
  ret %tz.utf8string %packed
allocate:
  %result = call %tz.utf8string @tz.utf8string.allocate(i64 %length)
  %data = extractvalue %tz.utf8string %result, 0
  call void @tz.utf8string.copy(ptr %data, ptr %a, i64 %an)
  %second = getelementptr i8, ptr %data, i64 %an
  call void @tz.utf8string.copy(ptr %second, ptr %b, i64 %bn)
  ret %tz.utf8string %result
}

define internal %tz.utf8string @tz.utf8string.append(%tz.utf8string %left, %tz.utf8string %right) nounwind {
entry:
  %right_slot = alloca %tz.utf8string, align 8
  %a = extractvalue %tz.utf8string %left, 0
  %aw = extractvalue %tz.utf8string %left, 1
  %a_inl_bit = and i64 %aw, -2305843009213693952
  %a_inl = icmp eq i64 %a_inl_bit, 2305843009213693952
  %a_empty = icmp eq i64 %aw, 0
  %use_concat = or i1 %a_inl, %a_empty
  br i1 %use_concat, label %via_concat, label %heap_left
via_concat:
  %concat_res = call %tz.utf8string @tz.utf8string.concat(%tz.utf8string %left, %tz.utf8string %right)
  %free_a = select i1 %a_inl, ptr null, ptr %a
  call void @tz.free(ptr %free_a)
  ret %tz.utf8string %concat_res
heap_left:
  store %tz.utf8string %right, ptr %right_slot, align 8
  %b_raw = extractvalue %tz.utf8string %right, 0
  %bw = extractvalue %tz.utf8string %right, 1
  %b_inl_bit = and i64 %bw, -2305843009213693952
  %b_inl = icmp eq i64 %b_inl_bit, 2305843009213693952
  %b = select i1 %b_inl, ptr %right_slot, ptr %b_raw
  %b_top = lshr i64 %bw, 56
  %b_small = and i64 %b_top, 15
  %bn = select i1 %b_inl, i64 %b_small, i64 %bw
  %length = add i64 %aw, %bn
  %overflow = icmp ult i64 %length, %aw
  br i1 %overflow, label %fail, label %grow
fail:
  call void @llvm.trap()
  unreachable
grow:
  %data = call ptr @tz.realloc(ptr %a, i64 %aw, i64 %length)
  %second = getelementptr i8, ptr %data, i64 %aw
  call void @tz.utf8string.copy(ptr %second, ptr %b, i64 %bn)
  %result0 = insertvalue %tz.utf8string zeroinitializer, ptr %data, 0
  %result = insertvalue %tz.utf8string %result0, i64 %length, 1
  ret %tz.utf8string %result
}

define internal %tz.utf8string @tz.utf8string.concat_into(ptr %buffer, i64 %capacity, %tz.utf8string %left, %tz.utf8string %right) nounwind {
entry:
  %left_slot = alloca %tz.utf8string, align 8
  %right_slot = alloca %tz.utf8string, align 8
  store %tz.utf8string %left, ptr %left_slot, align 8
  store %tz.utf8string %right, ptr %right_slot, align 8
  %a_raw = extractvalue %tz.utf8string %left, 0
  %aw = extractvalue %tz.utf8string %left, 1
  %a_inl_bit = and i64 %aw, -2305843009213693952
  %a_inl = icmp eq i64 %a_inl_bit, 2305843009213693952
  %a = select i1 %a_inl, ptr %left_slot, ptr %a_raw
  %a_top = lshr i64 %aw, 56
  %a_small = and i64 %a_top, 15
  %an = select i1 %a_inl, i64 %a_small, i64 %aw
  %b_raw = extractvalue %tz.utf8string %right, 0
  %bw = extractvalue %tz.utf8string %right, 1
  %b_inl_bit = and i64 %bw, -2305843009213693952
  %b_inl = icmp eq i64 %b_inl_bit, 2305843009213693952
  %b = select i1 %b_inl, ptr %right_slot, ptr %b_raw
  %b_top = lshr i64 %bw, 56
  %b_small = and i64 %b_top, 15
  %bn = select i1 %b_inl, i64 %b_small, i64 %bw
  %length = add i64 %an, %bn
  %overflow = icmp ult i64 %length, %an
  br i1 %overflow, label %fail, label %size
fail:
  call void @llvm.trap()
  unreachable
size:
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %zero, label %choose
zero:
  ret %tz.utf8string zeroinitializer
choose:
  %fits = icmp ule i64 %length, %capacity
  br i1 %fits, label %stack, label %heap
stack:
  br label %copy
heap:
  %allocated = call %tz.utf8string @tz.utf8string.allocate(i64 %length)
  %heapdata = extractvalue %tz.utf8string %allocated, 0
  br label %copy
copy:
  %data = phi ptr [ %buffer, %stack ], [ %heapdata, %heap ]
  call void @tz.utf8string.copy(ptr %data, ptr %a, i64 %an)
  %second = getelementptr i8, ptr %data, i64 %an
  call void @tz.utf8string.copy(ptr %second, ptr %b, i64 %bn)
  %result0 = insertvalue %tz.utf8string zeroinitializer, ptr %data, 0
  %result = insertvalue %tz.utf8string %result0, i64 %length, 1
  ret %tz.utf8string %result
}
