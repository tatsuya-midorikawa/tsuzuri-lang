; LLVM merges the equality tests of adjacent fields into one memcmp (MergeICmps) and keeps the call above 64 bytes.
; "no-builtins" keeps LLVM from merging the comparisons of this body into a call of itself.
define weak hidden i32 @memcmp(ptr %a, ptr %b, iSIZE %n) nounwind noinline "no-builtins" {
entry:
  br label %words
words:
  %i = phi iSIZE [ 0, %entry ], [ %next, %word ]
  %left = sub iSIZE %n, %i
  %whole = icmp uge iSIZE %left, 8
  br i1 %whole, label %word, label %bytes
word:
  %pa = getelementptr inbounds i8, ptr %a, iSIZE %i
  %pb = getelementptr inbounds i8, ptr %b, iSIZE %i
  %wa = load i64, ptr %pa, align 1
  %wb = load i64, ptr %pb, align 1
  %next = add iSIZE %i, 8
  %equal = icmp eq i64 %wa, %wb
  br i1 %equal, label %words, label %bytes
bytes:
  %j = phi iSIZE [ %i, %words ], [ %i, %word ], [ %after, %byte ]
  %end = icmp eq iSIZE %j, %n
  br i1 %end, label %same, label %byte
byte:
  %qa = getelementptr inbounds i8, ptr %a, iSIZE %j
  %qb = getelementptr inbounds i8, ptr %b, iSIZE %j
  %ba = load i8, ptr %qa, align 1
  %bb = load i8, ptr %qb, align 1
  %after = add iSIZE %j, 1
  %match = icmp eq i8 %ba, %bb
  br i1 %match, label %bytes, label %different
different:
  %ea = zext i8 %ba to i32
  %eb = zext i8 %bb to i32
  %order = sub i32 %ea, %eb
  ret i32 %order
same:
  ret i32 0
}
