export function storageBridges(compactStrings = false) {
  const utf8Helper = compactStrings
    ? `define internal %tz.utf8string @test.utf8_to_heap(%tz.utf8string %v) nounwind {
entry:
  %slot = alloca %tz.utf8string, align 8
  %w = extractvalue %tz.utf8string %v, 1
  %bit = and i64 %w, 2305843009213693952
  %inl = icmp ne i64 %bit, 0
  br i1 %inl, label %unpack, label %done
done:
  ret %tz.utf8string %v
unpack:
  store %tz.utf8string %v, ptr %slot, align 8
  %top = lshr i64 %w, 56
  %len = and i64 %top, 15
  %heap = call %tz.utf8string @tz.utf8string.allocate(i64 %len)
  %dst = extractvalue %tz.utf8string %heap, 0
  call void @tz.utf8string.copy(ptr %dst, ptr %slot, i64 %len)
  ret %tz.utf8string %heap
}
`
    : "";
  return utf8Helper + ["16", "8"].map((bits) => {
    const type = bits === "16" ? "string" : "utf8string";
    const descriptor = (arg) => `  %${arg}0 = insertvalue %tz.${type} zeroinitializer, ptr %${arg}, 0
  %${arg}1 = insertvalue %tz.${type} %${arg}0, i64 %${arg}n, 1
`;
    const result = (normalize) => `${normalize ? `  %wide = call %tz.${type} @${normalize}(%tz.${type} %value)\n` : ""}  %data = extractvalue %tz.${type} %${normalize ? "wide" : "value"}, 0
  %size = extractvalue %tz.${type} %${normalize ? "wide" : "value"}, 1
  store ptr %data, ptr %out
  ret i64 %size
}
`;
    const widen = compactStrings && bits === "16";
    const heapifyUtf8 = compactStrings && bits === "8";
    const suffix = widen ? ".utf16" : "";
    const cloneNorm = widen ? "tz.string.to_utf16" : heapifyUtf8 ? "test.utf8_to_heap" : null;
    const appendNorm = heapifyUtf8 ? "test.utf8_to_heap" : null;
    return `define i64 @test_clone${bits}(ptr %input, i64 %length, ptr %out) {
  %value = call %tz.${type} @tz.${type}.new(ptr %input, i64 %length)
${result(cloneNorm)}
define i64 @test_append${bits}(ptr %a, i64 %an, ptr %b, i64 %bn, ptr %out) {
${descriptor("a")}${descriptor("b")}  %value = call %tz.${type} @tz.${type}.append${suffix}(%tz.${type} %a1, %tz.${type} %b1)
${result(appendNorm)}
define i64 @test_concat_into${bits}(ptr %buffer, i64 %capacity, ptr %a, i64 %an, ptr %b, i64 %bn, ptr %out) {
${descriptor("a")}${descriptor("b")}  %value = call %tz.${type} @tz.${type}.concat_into${suffix}(ptr %buffer, i64 %capacity, %tz.${type} %a1, %tz.${type} %b1)
${result(null)}`;
  }).join("");
}
