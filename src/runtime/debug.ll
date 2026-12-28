@tz.debug.newline = private unnamed_addr constant [1 x i8] c"\0A"

declare i64 @write(i32, ptr, i64)

define internal void @tz.debug.write(%tz.utf8string %text) nounwind {
entry:
  %slot = alloca %tz.utf8string, align 8
  store %tz.utf8string %text, ptr %slot, align 8
  %raw_data = extractvalue %tz.utf8string %text, 0
  %raw_word = extractvalue %tz.utf8string %text, 1
  %inl_bit = and i64 %raw_word, 2305843009213693952
  %is_inl = icmp ne i64 %inl_bit, 0
  %data = select i1 %is_inl, ptr %slot, ptr %raw_data
  %top = lshr i64 %raw_word, 56
  %small = and i64 %top, 15
  %length = select i1 %is_inl, i64 %small, i64 %raw_word
  br label %body
body:
  %offset = phi i64 [ 0, %entry ], [ %next, %advance ]
  %done = icmp eq i64 %offset, %length
  br i1 %done, label %newline, label %bytes
bytes:
  %pointer = getelementptr inbounds i8, ptr %data, i64 %offset
  %remaining = sub i64 %length, %offset
  %written = call i64 @write(i32 2, ptr %pointer, i64 %remaining)
  %progress = icmp sgt i64 %written, 0
  br i1 %progress, label %advance, label %bad
advance:
  %next = add i64 %offset, %written
  br label %body
newline:
  %line = call i64 @write(i32 2, ptr @tz.debug.newline, i64 1)
  %line_ok = icmp eq i64 %line, 1
  br i1 %line_ok, label %finish, label %bad
finish:
  %free_data = select i1 %is_inl, ptr null, ptr %raw_data
  call void @tz.free(ptr %free_data)
  ret void
bad:
  call void @llvm.trap()
  unreachable
}
