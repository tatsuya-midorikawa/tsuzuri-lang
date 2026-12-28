; PM03 / PM16 / PR44: the integer parsers for compact strings with inline SSO length decoding
; and 8-digit SWAR base-10 Latin-1 parsing (self-contained so modules that parse without calling
; `tz.string.*` stay linkable).

define internal i1 @tz.integer.parse.latin1(ptr %input, i64 %length, i32 %bits, i1 %signed, ptr %out) nounwind {
entry:
  %meta = call i64 @tz.integer.scan.latin1(ptr %input, i64 %length, i1 %signed)
  %rejected = icmp eq i64 %meta, -1
  br i1 %rejected, label %fail, label %start
start:
  %first = and i64 %meta, 4294967295
  %base.shifted = lshr i64 %meta, 32
  %base = and i64 %base.shifted, 255
  %negative.shifted = lshr i64 %meta, 40
  %negative = trunc i64 %negative.shifted to i1
  %sign.bit = zext i1 %signed to i32
  %width = sub i32 %bits, %sign.bit
  %spare = sub i32 64, %width
  %spare.wide = zext i32 %spare to i64
  %ceiling = lshr i64 -1, %spare.wide
  %extra = and i1 %signed, %negative
  %extra.wide = zext i1 %extra to i64
  %limit = add i64 %ceiling, %extra.wide
  %decimal = icmp eq i64 %base, 10
  %reach = add i64 %first, 19
  %short = icmp ult i64 %reach, %length
  %lead.end = select i1 %short, i64 %reach, i64 %length
  br i1 %decimal, label %swar, label %prepare
swar:
  %swar.index = phi i64 [ %first, %start ], [ %swar.next, %swar.digits ]
  %swar.value = phi i64 [ 0, %start ], [ %swar.grown, %swar.digits ]
  %swar.next = add i64 %swar.index, 8
  %swar.has8 = icmp ule i64 %swar.next, %lead.end
  br i1 %swar.has8, label %swar.body, label %lead
swar.body:
  %swar.at = getelementptr inbounds i8, ptr %input, i64 %swar.index
  %swar.word = load i64, ptr %swar.at, align 1
  %swar.sub0 = sub i64 %swar.word, 3472328296227680304
  %swar.sub9 = sub i64 4123389851770370361, %swar.word
  %swar.borrows = or i64 %swar.sub0, %swar.sub9
  %swar.bad = and i64 %swar.borrows, -9187201950435737472
  %swar.ok = icmp eq i64 %swar.bad, 0
  br i1 %swar.ok, label %swar.digits, label %lead
swar.digits:
  %swar.m1 = mul i64 %swar.sub0, 2561
  %swar.s1 = lshr i64 %swar.m1, 8
  %swar.p1 = and i64 %swar.s1, 71777214294589695
  %swar.m2 = mul i64 %swar.p1, 6553601
  %swar.s2 = lshr i64 %swar.m2, 16
  %swar.p2 = and i64 %swar.s2, 281470681808895
  %swar.m3 = mul i64 %swar.p2, 42949672960001
  %swar.chunk = lshr i64 %swar.m3, 32
  %swar.scaled = mul i64 %swar.value, 100000000
  %swar.grown = add i64 %swar.scaled, %swar.chunk
  br label %swar
lead:
  %lead.index = phi i64 [ %swar.index, %swar ], [ %swar.index, %swar.body ], [ %lead.next, %lead.digit ]
  %lead.value = phi i64 [ %swar.value, %swar ], [ %swar.value, %swar.body ], [ %lead.grown, %lead.digit ]
  %lead.more = icmp ult i64 %lead.index, %lead.end
  br i1 %lead.more, label %lead.body, label %lead.exit
lead.body:
  %lead.at = getelementptr inbounds i8, ptr %input, i64 %lead.index
  %lead.char.byte = load i8, ptr %lead.at
  %lead.char = zext i8 %lead.char.byte to i16
  %lead.offset = sub i16 %lead.char, 48
  %lead.is = icmp ult i16 %lead.offset, 10
  br i1 %lead.is, label %lead.digit, label %lead.exit
lead.digit:
  %lead.digit.wide = zext i16 %lead.offset to i64
  %lead.scaled = mul i64 %lead.value, 10
  %lead.grown = add i64 %lead.scaled, %lead.digit.wide
  %lead.next = add i64 %lead.index, 1
  br label %lead
lead.exit:
  %lead.over = icmp ugt i64 %lead.value, %limit
  br i1 %lead.over, label %fail, label %lead.check
lead.check:
  %lead.complete = icmp eq i64 %lead.index, %length
  %lead.entered = icmp ne i64 %lead.index, %first
  br i1 %lead.complete, label %finish, label %lead.check20
lead.check20:
  %next20 = add i64 %lead.index, 1
  %one.more = icmp eq i64 %next20, %length
  %at.nineteen = icmp eq i64 %lead.index, %lead.end
  %try20 = and i1 %one.more, %at.nineteen
  br i1 %try20, label %lead.last, label %prepare
lead.last:
  %last.at = getelementptr inbounds i8, ptr %input, i64 %lead.index
  %last.char.byte = load i8, ptr %last.at
  %last.char = zext i8 %last.char.byte to i16
  %last.offset = sub i16 %last.char, 48
  %last.is = icmp ult i16 %last.offset, 10
  br i1 %last.is, label %lead.last.check, label %fail
lead.last.check:
  %last.digit = zext i16 %last.offset to i64
  %c10 = udiv i64 %limit, 10
  %c10.times = mul i64 %c10, 10
  %r10 = sub i64 %limit, %c10.times
  %over10 = icmp ugt i64 %lead.value, %c10
  %eq10 = icmp eq i64 %lead.value, %c10
  %past10 = icmp ugt i64 %last.digit, %r10
  %edge10 = and i1 %eq10, %past10
  %ovf10 = or i1 %over10, %edge10
  br i1 %ovf10, label %fail, label %lead.last.ok
lead.last.ok:
  %scaled10 = mul i64 %lead.value, 10
  %final20 = add i64 %scaled10, %last.digit
  br label %finish
prepare:
  %slow.index = phi i64 [ %first, %start ], [ %lead.index, %lead.check20 ]
  %slow.value = phi i64 [ 0, %start ], [ %lead.value, %lead.check20 ]
  %slow.previous = phi i1 [ false, %start ], [ %lead.entered, %lead.check20 ]
  %cutoff = udiv i64 %limit, %base
  %cutoff.times = mul i64 %cutoff, %base
  %last = sub i64 %limit, %cutoff.times
  br label %loop
loop:
  %index = phi i64 [ %slow.index, %prepare ], [ %after, %separator ], [ %next, %accumulate ]
  %value = phi i64 [ %slow.value, %prepare ], [ %value, %separator ], [ %grown, %accumulate ]
  %previous = phi i1 [ %slow.previous, %prepare ], [ false, %separator ], [ true, %accumulate ]
  %done = icmp eq i64 %index, %length
  br i1 %done, label %finish, label %body
body:
  %at = getelementptr inbounds i8, ptr %input, i64 %index
  %char.byte = load i8, ptr %at
  %char = zext i8 %char.byte to i16
  %underscore = icmp eq i16 %char, 95
  br i1 %underscore, label %separator, label %digit
separator:
  %after = add i64 %index, 1
  %trailing = icmp eq i64 %after, %length
  %lonely = xor i1 %previous, true
  %misplaced = or i1 %trailing, %lonely
  br i1 %misplaced, label %fail, label %loop
digit:
  %value.of = call i64 @tz.integer.digit(i16 %char)
  %valid = icmp ult i64 %value.of, %base
  %beyond = icmp ugt i64 %value, %cutoff
  %at.cutoff = icmp eq i64 %value, %cutoff
  %past.last = icmp ugt i64 %value.of, %last
  %edge = and i1 %at.cutoff, %past.last
  %overflow = or i1 %beyond, %edge
  %in.range = xor i1 %overflow, true
  %accepted = and i1 %valid, %in.range
  br i1 %accepted, label %accumulate, label %fail
accumulate:
  %scaled = mul i64 %value, %base
  %grown = add i64 %scaled, %value.of
  %next = add i64 %index, 1
  br label %loop
finish:
  %final = phi i64 [ %value, %loop ], [ %lead.value, %lead.check ], [ %final20, %lead.last.ok ]
  %negated = sub i64 0, %final
  %result = select i1 %negative, i64 %negated, i64 %final
  store i64 %result, ptr %out
  ret i1 true
fail:
  ret i1 false
}

define internal i1 @tz.integer.parse(ptr %input, i64 %length, i32 %bits, i1 %signed, ptr %out) nounwind {
entry:
  %inl_bit = and i64 %length, 2305843009213693952
  %is_inl = icmp ne i64 %inl_bit, 0
  %heap_len = and i64 %length, 2305843009213693951
  %top = lshr i64 %length, 56
  %inl_len = and i64 %top, 15
  %count = select i1 %is_inl, i64 %inl_len, i64 %heap_len
  %marked = and i64 %length, 4611686018427387904
  %latin1 = icmp ne i64 %marked, 0
  br i1 %latin1, label %bytes, label %units
bytes:
  %parsed = call i1 @tz.integer.parse.latin1(ptr %input, i64 %count, i32 %bits, i1 %signed, ptr %out)
  ret i1 %parsed
units:
  %legacy = call i1 @tz.integer.parse.utf16(ptr %input, i64 %count, i32 %bits, i1 %signed, ptr %out)
  ret i1 %legacy
}

define internal i1 @tz.integer.parse128(ptr %input, i64 %length, i1 %signed, ptr %out) nounwind {
entry:
  %inl_bit = and i64 %length, 2305843009213693952
  %is_inl = icmp ne i64 %inl_bit, 0
  %heap_len = and i64 %length, 2305843009213693951
  %top = lshr i64 %length, 56
  %inl_len = and i64 %top, 15
  %count = select i1 %is_inl, i64 %inl_len, i64 %heap_len
  %marked = and i64 %length, 4611686018427387904
  %latin1 = icmp ne i64 %marked, 0
  br i1 %latin1, label %bytes, label %units
bytes:
  %parsed = call i1 @tz.integer.parse128.latin1(ptr %input, i64 %count, i1 %signed, ptr %out)
  ret i1 %parsed
units:
  %legacy = call i1 @tz.integer.parse128.utf16(ptr %input, i64 %count, i1 %signed, ptr %out)
  ret i1 %legacy
}

; PR98 Phase 3: cold fallback for signs, '_', '0x'/'0b', leading zeros, UTF-16, or >20-byte inputs.
define internal { i64, i1 } @tz.integer.parse_64.slow(ptr %input, i64 %length, i1 %signed, i1 %latin1) nounwind cold noinline {
entry:
  %slot = alloca i64, align 8
  br i1 %latin1, label %bytes, label %units
bytes:
  %ok.b = call i1 @tz.integer.parse.latin1(ptr %input, i64 %length, i32 64, i1 %signed, ptr %slot)
  br label %done
units:
  %ok.u = call i1 @tz.integer.parse.utf16(ptr %input, i64 %length, i32 64, i1 %signed, ptr %slot)
  br label %done
done:
  %ok = phi i1 [ %ok.b, %bytes ], [ %ok.u, %units ]
  br i1 %ok, label %some, label %none
some:
  %val = load i64, ptr %slot, align 8
  %r0 = insertvalue { i64, i1 } zeroinitializer, i64 %val, 0
  %r1 = insertvalue { i64, i1 } %r0, i1 true, 1
  ret { i64, i1 } %r1
none:
  ret { i64, i1 } zeroinitializer
}

; PR98 Phase 3: register-returning specialized unsigned 64-bit decimal Latin-1 direct parser.
; Handles 1..=3 unrolled, 4..=7 i32 SWAR + tail, 8..=19 i64 SWAR + tail, and 20-digit compile-time
; constant overflow check (u64::MAX / 10 = 1844674407370955161, rem = 5) with zero alloca and zero udiv.
define internal { i64, i1 } @tz.integer.parse_u64.latin1(ptr %input, i64 %length) nounwind {
entry:
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %fail, label %check.max
check.max:
  %too.long = icmp ugt i64 %length, 20
  br i1 %too.long, label %fallback, label %check.one
check.one:
  %b0 = load i8, ptr %input, align 1
  %is.one = icmp eq i64 %length, 1
  br i1 %is.one, label %len1, label %check.lead
len1:
  %d0.1 = sub i8 %b0, 48
  %ok1 = icmp ult i8 %d0.1, 10
  br i1 %ok1, label %ret1, label %fail
ret1:
  %v1 = zext i8 %d0.1 to i64
  %r1.0 = insertvalue { i64, i1 } zeroinitializer, i64 %v1, 0
  %r1.1 = insertvalue { i64, i1 } %r1.0, i1 true, 1
  ret { i64, i1 } %r1.1
check.lead:
  %lead.off = sub i8 %b0, 49
  %lead.ok = icmp ult i8 %lead.off, 9
  br i1 %lead.ok, label %dispatch, label %fallback
dispatch:
  %lt4 = icmp ult i64 %length, 4
  br i1 %lt4, label %len23, label %ge4
len23:
  %d0.23 = sub i8 %b0, 48
  %v0.23 = zext i8 %d0.23 to i64
  %p1.23 = getelementptr inbounds i8, ptr %input, i64 1
  %b1.23 = load i8, ptr %p1.23, align 1
  %d1.23 = sub i8 %b1.23, 48
  %ok1.23 = icmp ult i8 %d1.23, 10
  br i1 %ok1.23, label %len23.d1, label %fallback
len23.d1:
  %v1.23.d = zext i8 %d1.23 to i64
  %v0.10 = mul i64 %v0.23, 10
  %v2.23 = add i64 %v0.10, %v1.23.d
  %is2 = icmp eq i64 %length, 2
  br i1 %is2, label %ret.ok, label %len3
len3:
  %p2.23 = getelementptr inbounds i8, ptr %input, i64 2
  %b2.23 = load i8, ptr %p2.23, align 1
  %d2.23 = sub i8 %b2.23, 48
  %ok2.23 = icmp ult i8 %d2.23, 10
  br i1 %ok2.23, label %len3.ok, label %fallback
len3.ok:
  %v2.23.d = zext i8 %d2.23 to i64
  %v2.10 = mul i64 %v2.23, 10
  %v3.23 = add i64 %v2.10, %v2.23.d
  br label %ret.ok
ge4:
  %lt8 = icmp ult i64 %length, 8
  br i1 %lt8, label %len47, label %ge8
len47:
  %w4 = load i32, ptr %input, align 1
  %s4.0 = sub i32 %w4, 808464432
  %s4.9 = sub i32 960051513, %w4
  %b4 = or i32 %s4.0, %s4.9
  %bad4 = and i32 %b4, -2139062144
  %ok4 = icmp eq i32 %bad4, 0
  br i1 %ok4, label %len47.swar, label %fallback
len47.swar:
  %m4.1 = mul i32 %s4.0, 2561
  %sh4.1 = lshr i32 %m4.1, 8
  %p4.1 = and i32 %sh4.1, 16711935
  %m4.2 = mul i32 %p4.1, 6553601
  %c4 = lshr i32 %m4.2, 16
  %v4 = zext i32 %c4 to i64
  %ptr4 = getelementptr inbounds i8, ptr %input, i64 4
  %rem4 = sub i64 %length, 4
  br label %tail
ge8:
  %w8.0 = load i64, ptr %input, align 1
  %s8.0.0 = sub i64 %w8.0, 3472328296227680304
  %s8.0.9 = sub i64 4123389851770370361, %w8.0
  %b8.0 = or i64 %s8.0.0, %s8.0.9
  %bad8.0 = and i64 %b8.0, -9187201950435737472
  %ok8.0 = icmp eq i64 %bad8.0, 0
  br i1 %ok8.0, label %swar8.0, label %fallback
swar8.0:
  %m8.0.1 = mul i64 %s8.0.0, 2561
  %sh8.0.1 = lshr i64 %m8.0.1, 8
  %p8.0.1 = and i64 %sh8.0.1, 71777214294589695
  %m8.0.2 = mul i64 %p8.0.1, 6553601
  %sh8.0.2 = lshr i64 %m8.0.2, 16
  %p8.0.2 = and i64 %sh8.0.2, 281470681808895
  %m8.0.3 = mul i64 %p8.0.2, 42949672960001
  %v8.0 = lshr i64 %m8.0.3, 32
  %lt16 = icmp ult i64 %length, 16
  br i1 %lt16, label %len815, label %ge16
len815:
  %lt12 = icmp ult i64 %length, 12
  br i1 %lt12, label %len811, label %len1215
len811:
  %ptr8 = getelementptr inbounds i8, ptr %input, i64 8
  %rem8 = sub i64 %length, 8
  br label %tail
len1215:
  %p12.in = getelementptr inbounds i8, ptr %input, i64 8
  %w12 = load i32, ptr %p12.in, align 1
  %s12.0 = sub i32 %w12, 808464432
  %s12.9 = sub i32 960051513, %w12
  %b12 = or i32 %s12.0, %s12.9
  %bad12 = and i32 %b12, -2139062144
  %ok12 = icmp eq i32 %bad12, 0
  br i1 %ok12, label %len1215.swar, label %fallback
len1215.swar:
  %m12.1 = mul i32 %s12.0, 2561
  %sh12.1 = lshr i32 %m12.1, 8
  %p12.1 = and i32 %sh12.1, 16711935
  %m12.2 = mul i32 %p12.1, 6553601
  %c12 = lshr i32 %m12.2, 16
  %c12.64 = zext i32 %c12 to i64
  %v8.10k = mul i64 %v8.0, 10000
  %v12 = add i64 %v8.10k, %c12.64
  %ptr12 = getelementptr inbounds i8, ptr %input, i64 12
  %rem12 = sub i64 %length, 12
  br label %tail
ge16:
  %p16.in = getelementptr inbounds i8, ptr %input, i64 8
  %w8.1 = load i64, ptr %p16.in, align 1
  %s8.1.0 = sub i64 %w8.1, 3472328296227680304
  %s8.1.9 = sub i64 4123389851770370361, %w8.1
  %b8.1 = or i64 %s8.1.0, %s8.1.9
  %bad8.1 = and i64 %b8.1, -9187201950435737472
  %ok8.1 = icmp eq i64 %bad8.1, 0
  br i1 %ok8.1, label %swar8.1, label %fallback
swar8.1:
  %m8.1.1 = mul i64 %s8.1.0, 2561
  %sh8.1.1 = lshr i64 %m8.1.1, 8
  %p8.1.1 = and i64 %sh8.1.1, 71777214294589695
  %m8.1.2 = mul i64 %p8.1.1, 6553601
  %sh8.1.2 = lshr i64 %m8.1.2, 16
  %p8.1.2 = and i64 %sh8.1.2, 281470681808895
  %m8.1.3 = mul i64 %p8.1.2, 42949672960001
  %v8.1 = lshr i64 %m8.1.3, 32
  %v8.0.scaled = mul i64 %v8.0, 100000000
  %v16 = add i64 %v8.0.scaled, %v8.1
  %is20 = icmp eq i64 %length, 20
  br i1 %is20, label %len20, label %len1619
len1619:
  %ptr16 = getelementptr inbounds i8, ptr %input, i64 16
  %rem16 = sub i64 %length, 16
  br label %tail
len20:
  %p20.0 = getelementptr inbounds i8, ptr %input, i64 16
  %w20 = load i32, ptr %p20.0, align 1
  %s20.0 = sub i32 %w20, 808464432
  %s20.9 = sub i32 960051513, %w20
  %b20 = or i32 %s20.0, %s20.9
  %bad20 = and i32 %b20, -2139062144
  %ok20 = icmp eq i32 %bad20, 0
  br i1 %ok20, label %len20.digits, label %fallback
len20.digits:
  %d16.b = and i32 %s20.0, 255
  %d17.s = lshr i32 %s20.0, 8
  %d17.b = and i32 %d17.s, 255
  %d18.s = lshr i32 %s20.0, 16
  %d18.b = and i32 %d18.s, 255
  %d19.b = lshr i32 %s20.0, 24
  %d16.100 = mul i32 %d16.b, 100
  %d17.10 = mul i32 %d17.b, 10
  %d1617 = add i32 %d16.100, %d17.10
  %d1618 = add i32 %d1617, %d18.b
  %d1618.64 = zext i32 %d1618 to i64
  %v16.1000 = mul i64 %v16, 1000
  %v19 = add i64 %v16.1000, %d1618.64
  %d19 = zext i32 %d19.b to i64
  %over20 = icmp ugt i64 %v19, 1844674407370955161
  %eq20 = icmp eq i64 %v19, 1844674407370955161
  %past20 = icmp ugt i64 %d19, 5
  %edge20 = and i1 %eq20, %past20
  %ovf20 = or i1 %over20, %edge20
  br i1 %ovf20, label %fail, label %len20.ok
len20.ok:
  %v19.10 = mul i64 %v19, 10
  %v20 = add i64 %v19.10, %d19
  br label %ret.ok
tail:
  %t.ptr = phi ptr [ %ptr4, %len47.swar ], [ %ptr8, %len811 ], [ %ptr12, %len1215.swar ], [ %ptr16, %len1619 ]
  %t.rem = phi i64 [ %rem4, %len47.swar ], [ %rem8, %len811 ], [ %rem12, %len1215.swar ], [ %rem16, %len1619 ]
  %t.acc = phi i64 [ %v4, %len47.swar ], [ %v8.0, %len811 ], [ %v12, %len1215.swar ], [ %v16, %len1619 ]
  %t.zero = icmp eq i64 %t.rem, 0
  br i1 %t.zero, label %ret.ok, label %tail1
tail1:
  %tb0 = load i8, ptr %t.ptr, align 1
  %td0 = sub i8 %tb0, 48
  %tok0 = icmp ult i8 %td0, 10
  br i1 %tok0, label %tail1.ok, label %fallback
tail1.ok:
  %td0.64 = zext i8 %td0 to i64
  %t.acc1.m = mul i64 %t.acc, 10
  %t.acc1 = add i64 %t.acc1.m, %td0.64
  %t.is1 = icmp eq i64 %t.rem, 1
  br i1 %t.is1, label %ret.ok, label %tail2
tail2:
  %tp1 = getelementptr inbounds i8, ptr %t.ptr, i64 1
  %tb1 = load i8, ptr %tp1, align 1
  %td1 = sub i8 %tb1, 48
  %tok1 = icmp ult i8 %td1, 10
  br i1 %tok1, label %tail2.ok, label %fallback
tail2.ok:
  %td1.64 = zext i8 %td1 to i64
  %t.acc2.m = mul i64 %t.acc1, 10
  %t.acc2 = add i64 %t.acc2.m, %td1.64
  %t.is2 = icmp eq i64 %t.rem, 2
  br i1 %t.is2, label %ret.ok, label %tail3
tail3:
  %tp2 = getelementptr inbounds i8, ptr %t.ptr, i64 2
  %tb2 = load i8, ptr %tp2, align 1
  %td2 = sub i8 %tb2, 48
  %tok2 = icmp ult i8 %td2, 10
  br i1 %tok2, label %tail3.ok, label %fallback
tail3.ok:
  %td2.64 = zext i8 %td2 to i64
  %t.acc3.m = mul i64 %t.acc2, 10
  %t.acc3 = add i64 %t.acc3.m, %td2.64
  br label %ret.ok
ret.ok:
  %out.val = phi i64 [ %v2.23, %len23.d1 ], [ %v3.23, %len3.ok ], [ %v20, %len20.ok ], [ %t.acc, %tail ], [ %t.acc1, %tail1.ok ], [ %t.acc2, %tail2.ok ], [ %t.acc3, %tail3.ok ]
  %ro0 = insertvalue { i64, i1 } zeroinitializer, i64 %out.val, 0
  %ro1 = insertvalue { i64, i1 } %ro0, i1 true, 1
  ret { i64, i1 } %ro1
fallback:
  %fb = call { i64, i1 } @tz.integer.parse_64.slow(ptr %input, i64 %length, i1 false, i1 true)
  ret { i64, i1 } %fb
fail:
  ret { i64, i1 } zeroinitializer
}

; PR98 Phase 3: register-returning specialized signed 64-bit decimal Latin-1 direct parser.
; Handles positive 1..=19 digit decimal inputs with zero alloca and zero udiv, delegating signs,
; '_', '0x'/'0b', leading zeros, or >19-byte inputs to @tz.integer.parse_64.slow.
define internal { i64, i1 } @tz.integer.parse_i64.latin1(ptr %input, i64 %length) nounwind {
entry:
  %empty = icmp eq i64 %length, 0
  br i1 %empty, label %fail, label %check.max
check.max:
  %too.long = icmp ugt i64 %length, 19
  br i1 %too.long, label %fallback, label %check.one
check.one:
  %b0 = load i8, ptr %input, align 1
  %is.one = icmp eq i64 %length, 1
  br i1 %is.one, label %len1, label %check.lead
len1:
  %d0.1 = sub i8 %b0, 48
  %ok1 = icmp ult i8 %d0.1, 10
  br i1 %ok1, label %ret1, label %fail
ret1:
  %v1 = zext i8 %d0.1 to i64
  %r1.0 = insertvalue { i64, i1 } zeroinitializer, i64 %v1, 0
  %r1.1 = insertvalue { i64, i1 } %r1.0, i1 true, 1
  ret { i64, i1 } %r1.1
check.lead:
  %lead.off = sub i8 %b0, 49
  %lead.ok = icmp ult i8 %lead.off, 9
  br i1 %lead.ok, label %dispatch, label %fallback
dispatch:
  %lt4 = icmp ult i64 %length, 4
  br i1 %lt4, label %len23, label %ge4
len23:
  %d0.23 = sub i8 %b0, 48
  %v0.23 = zext i8 %d0.23 to i64
  %p1.23 = getelementptr inbounds i8, ptr %input, i64 1
  %b1.23 = load i8, ptr %p1.23, align 1
  %d1.23 = sub i8 %b1.23, 48
  %ok1.23 = icmp ult i8 %d1.23, 10
  br i1 %ok1.23, label %len23.d1, label %fallback
len23.d1:
  %v1.23.d = zext i8 %d1.23 to i64
  %v0.10 = mul i64 %v0.23, 10
  %v2.23 = add i64 %v0.10, %v1.23.d
  %is2 = icmp eq i64 %length, 2
  br i1 %is2, label %ret.ok, label %len3
len3:
  %p2.23 = getelementptr inbounds i8, ptr %input, i64 2
  %b2.23 = load i8, ptr %p2.23, align 1
  %d2.23 = sub i8 %b2.23, 48
  %ok2.23 = icmp ult i8 %d2.23, 10
  br i1 %ok2.23, label %len3.ok, label %fallback
len3.ok:
  %v2.23.d = zext i8 %d2.23 to i64
  %v2.10 = mul i64 %v2.23, 10
  %v3.23 = add i64 %v2.10, %v2.23.d
  br label %ret.ok
ge4:
  %lt8 = icmp ult i64 %length, 8
  br i1 %lt8, label %len47, label %ge8
len47:
  %w4 = load i32, ptr %input, align 1
  %s4.0 = sub i32 %w4, 808464432
  %s4.9 = sub i32 960051513, %w4
  %b4 = or i32 %s4.0, %s4.9
  %bad4 = and i32 %b4, -2139062144
  %ok4 = icmp eq i32 %bad4, 0
  br i1 %ok4, label %len47.swar, label %fallback
len47.swar:
  %m4.1 = mul i32 %s4.0, 2561
  %sh4.1 = lshr i32 %m4.1, 8
  %p4.1 = and i32 %sh4.1, 16711935
  %m4.2 = mul i32 %p4.1, 6553601
  %c4 = lshr i32 %m4.2, 16
  %v4 = zext i32 %c4 to i64
  %ptr4 = getelementptr inbounds i8, ptr %input, i64 4
  %rem4 = sub i64 %length, 4
  br label %tail
ge8:
  %w8.0 = load i64, ptr %input, align 1
  %s8.0.0 = sub i64 %w8.0, 3472328296227680304
  %s8.0.9 = sub i64 4123389851770370361, %w8.0
  %b8.0 = or i64 %s8.0.0, %s8.0.9
  %bad8.0 = and i64 %b8.0, -9187201950435737472
  %ok8.0 = icmp eq i64 %bad8.0, 0
  br i1 %ok8.0, label %swar8.0, label %fallback
swar8.0:
  %m8.0.1 = mul i64 %s8.0.0, 2561
  %sh8.0.1 = lshr i64 %m8.0.1, 8
  %p8.0.1 = and i64 %sh8.0.1, 71777214294589695
  %m8.0.2 = mul i64 %p8.0.1, 6553601
  %sh8.0.2 = lshr i64 %m8.0.2, 16
  %p8.0.2 = and i64 %sh8.0.2, 281470681808895
  %m8.0.3 = mul i64 %p8.0.2, 42949672960001
  %v8.0 = lshr i64 %m8.0.3, 32
  %lt16 = icmp ult i64 %length, 16
  br i1 %lt16, label %len815, label %ge16
len815:
  %lt12 = icmp ult i64 %length, 12
  br i1 %lt12, label %len811, label %len1215
len811:
  %ptr8 = getelementptr inbounds i8, ptr %input, i64 8
  %rem8 = sub i64 %length, 8
  br label %tail
len1215:
  %p12.in = getelementptr inbounds i8, ptr %input, i64 8
  %w12 = load i32, ptr %p12.in, align 1
  %s12.0 = sub i32 %w12, 808464432
  %s12.9 = sub i32 960051513, %w12
  %b12 = or i32 %s12.0, %s12.9
  %bad12 = and i32 %b12, -2139062144
  %ok12 = icmp eq i32 %bad12, 0
  br i1 %ok12, label %len1215.swar, label %fallback
len1215.swar:
  %m12.1 = mul i32 %s12.0, 2561
  %sh12.1 = lshr i32 %m12.1, 8
  %p12.1 = and i32 %sh12.1, 16711935
  %m12.2 = mul i32 %p12.1, 6553601
  %c12 = lshr i32 %m12.2, 16
  %c12.64 = zext i32 %c12 to i64
  %v8.10k = mul i64 %v8.0, 10000
  %v12 = add i64 %v8.10k, %c12.64
  %ptr12 = getelementptr inbounds i8, ptr %input, i64 12
  %rem12 = sub i64 %length, 12
  br label %tail
ge16:
  %p16.in = getelementptr inbounds i8, ptr %input, i64 8
  %w8.1 = load i64, ptr %p16.in, align 1
  %s8.1.0 = sub i64 %w8.1, 3472328296227680304
  %s8.1.9 = sub i64 4123389851770370361, %w8.1
  %b8.1 = or i64 %s8.1.0, %s8.1.9
  %bad8.1 = and i64 %b8.1, -9187201950435737472
  %ok8.1 = icmp eq i64 %bad8.1, 0
  br i1 %ok8.1, label %swar8.1, label %fallback
swar8.1:
  %m8.1.1 = mul i64 %s8.1.0, 2561
  %sh8.1.1 = lshr i64 %m8.1.1, 8
  %p8.1.1 = and i64 %sh8.1.1, 71777214294589695
  %m8.1.2 = mul i64 %p8.1.1, 6553601
  %sh8.1.2 = lshr i64 %m8.1.2, 16
  %p8.1.2 = and i64 %sh8.1.2, 281470681808895
  %m8.1.3 = mul i64 %p8.1.2, 42949672960001
  %v8.1 = lshr i64 %m8.1.3, 32
  %v8.0.scaled = mul i64 %v8.0, 100000000
  %v16 = add i64 %v8.0.scaled, %v8.1
  %ptr16 = getelementptr inbounds i8, ptr %input, i64 16
  %rem16 = sub i64 %length, 16
  br label %tail
tail:
  %t.ptr = phi ptr [ %ptr4, %len47.swar ], [ %ptr8, %len811 ], [ %ptr12, %len1215.swar ], [ %ptr16, %swar8.1 ]
  %t.rem = phi i64 [ %rem4, %len47.swar ], [ %rem8, %len811 ], [ %rem12, %len1215.swar ], [ %rem16, %swar8.1 ]
  %t.acc = phi i64 [ %v4, %len47.swar ], [ %v8.0, %len811 ], [ %v12, %len1215.swar ], [ %v16, %swar8.1 ]
  %t.zero = icmp eq i64 %t.rem, 0
  br i1 %t.zero, label %check.signed, label %tail1
tail1:
  %tb0 = load i8, ptr %t.ptr, align 1
  %td0 = sub i8 %tb0, 48
  %tok0 = icmp ult i8 %td0, 10
  br i1 %tok0, label %tail1.ok, label %fallback
tail1.ok:
  %td0.64 = zext i8 %td0 to i64
  %t.acc1.m = mul i64 %t.acc, 10
  %t.acc1 = add i64 %t.acc1.m, %td0.64
  %t.is1 = icmp eq i64 %t.rem, 1
  br i1 %t.is1, label %check.signed, label %tail2
tail2:
  %tp1 = getelementptr inbounds i8, ptr %t.ptr, i64 1
  %tb1 = load i8, ptr %tp1, align 1
  %td1 = sub i8 %tb1, 48
  %tok1 = icmp ult i8 %td1, 10
  br i1 %tok1, label %tail2.ok, label %fallback
tail2.ok:
  %td1.64 = zext i8 %td1 to i64
  %t.acc2.m = mul i64 %t.acc1, 10
  %t.acc2 = add i64 %t.acc2.m, %td1.64
  %t.is2 = icmp eq i64 %t.rem, 2
  br i1 %t.is2, label %check.signed, label %tail3
tail3:
  %tp2 = getelementptr inbounds i8, ptr %t.ptr, i64 2
  %tb2 = load i8, ptr %tp2, align 1
  %td2 = sub i8 %tb2, 48
  %tok2 = icmp ult i8 %td2, 10
  br i1 %tok2, label %tail3.ok, label %fallback
tail3.ok:
  %td2.64 = zext i8 %td2 to i64
  %t.acc3.m = mul i64 %t.acc2, 10
  %t.acc3 = add i64 %t.acc3.m, %td2.64
  br label %check.signed
check.signed:
  %cand = phi i64 [ %t.acc, %tail ], [ %t.acc1, %tail1.ok ], [ %t.acc2, %tail2.ok ], [ %t.acc3, %tail3.ok ]
  %fits = icmp sge i64 %cand, 0
  br i1 %fits, label %ret.ok, label %fail
ret.ok:
  %out.val = phi i64 [ %v2.23, %len23.d1 ], [ %v3.23, %len3.ok ], [ %cand, %check.signed ]
  %ro0 = insertvalue { i64, i1 } zeroinitializer, i64 %out.val, 0
  %ro1 = insertvalue { i64, i1 } %ro0, i1 true, 1
  ret { i64, i1 } %ro1
fallback:
  %fb = call { i64, i1 } @tz.integer.parse_64.slow(ptr %input, i64 %length, i1 true, i1 true)
  ret { i64, i1 } %fb
fail:
  ret { i64, i1 } zeroinitializer
}
