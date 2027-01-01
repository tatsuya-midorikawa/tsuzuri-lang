//! The representation of a list `[|T|]`: the emitters that create, walk, index, skip, grow, shrink,
//! copy and free its storage live here, and the rest of the emitter calls them without knowing the
//! layout.
//!
//! A list is `%tz.list = { ptr, i64 }`: the first chunk of its storage and its length. The empty
//! list is `zeroinitializer`. A chunk of `T` is `{ ptr next, i64 rest, i64 capacity, [0 x T] slots }`
//! in one allocation; the header is 24 bytes on every target and the slots follow it, aligned like
//! `T`. For a list `(c, len)`, the list order is the address order inside a chunk and the chunks
//! follow each other in list order:
//!
//! - I1: `len == 0` exactly when `c` is null.
//! - I2: `c.rest < len <= c.rest + c.capacity`; the first chunk holds `live = len - c.rest` elements.
//! - I3: they are the last `live` slots of `c`: the first element is slot `c.capacity - live`.
//!   The slots before it are free; `List.cons` fills them downwards.
//! - I4: every other chunk is full, so its first element is slot 0 (`d = c.next` has
//!   `d.rest + d.capacity == c.rest`).
//! - `next`, `rest`, and `capacity` never change after the chunk is made (an abandoned heap
//!   literal drops elements `0..count` in reverse via `Frame::ListPrefix`).
//!
//! A suffix of a list is the same chunks with a shorter length, so skipping elements costs no
//! more than finding the chunk. A list that is built at once is one chunk of exactly its length;
//! `List.cons` adds chunks that grow by half up to `LIST_CHUNK_MAX_BYTES`.
use super::drop_plan::Owned;
use super::*;
use crate::check::{PatternStep, TypeContext};

/// The bytes of a chunk header: the next pointer, `rest` and `capacity`.
pub(super) const LIST_HEADER_BYTES: usize = 24;
/// The most bytes, header included, of a chunk that `List.cons` adds. A chunk that is built at
/// once has no limit but the allocation size. A chunk has one slot at least, so an element of more
/// than `LIST_CHUNK_MAX_BYTES - LIST_HEADER_BYTES` bytes gets a chunk that is larger.
const LIST_CHUNK_MAX_BYTES: usize = 32_768;
/// The bytes, header included, that the first chunk of a list built by `List.cons` fits, with one
/// slot at least: that holds for an element of 8 bytes or less, and the chunk of an element of
/// more bytes is larger (40 bytes for a `string`, 48 for an `i128` or a 24-byte record).
const LIST_FIRST_CHUNK_BYTES: usize = 32;

/// PS21 / FP-H03: plan for lowering a single-element list-walking self-tail recursion (`v :: rest`
/// or `List.tail`) into an outer chunk loop + inner contiguous slice loop.
pub(super) struct ListTwoLevelPlan<'a> {
    pub(super) list_param: usize,
    pub(super) owned: bool,
    pub(super) element: Type,
    pub(super) empty_body: &'a TypedExpr,
    pub(super) cons_body: &'a TypedExpr,
    pub(super) head_binding: Option<(&'a Local, bool)>,
    pub(super) by_tail_mode: bool,
}

/// Active state while emitting the inner loop body of a `ListTwoLevelPlan`.
#[derive(Clone)]
pub(super) struct ListTwoLevelState {
    pub(super) list_param: usize,
    pub(super) list_local_id: usize,
    pub(super) owned: bool,
    pub(super) element: Type,
    pub(super) outer_chunk: String,
    pub(super) next_chunk: String,
    pub(super) chunk_rest: String,
    pub(super) chunk_cap: String,
    pub(super) chunk_first: String,
    pub(super) idx: String,
    pub(super) elem_ptr: String,
    pub(super) inner_latch: String,
    pub(super) inner_scope_base: usize,
    pub(super) by_tail_mode: bool,
    pub(super) carried_indices: Vec<usize>,
    pub(super) inner_back_edges: Vec<(String, Vec<String>)>,
}

/// A list under construction. `list_builder` allocates its only chunk, `list_append` or
/// `list_prepend` store the elements, and `list_finish` yields the list.
pub(super) struct ListBuilder {
    pub(super) chunk: String,
}

/// The element that a list loop is at: its address, the labels that leave the loop and that go on
/// to the next element, and the two numbers that make up its position in the list.
struct ListStep {
    pointer: String,
    position: String,
    offset: String,
    exit: String,
    advance: String,
}

impl ListStep {
    /// The position of the element in the list, a value that a body asks for only if it uses it.
    fn index(&self, emitter: &mut FunctionEmitter<'_, '_>) -> String {
        emitter.value(format!("add i64 {}, {}", self.position, self.offset))
    }
}

impl FunctionEmitter<'_, '_> {
    /// A node of the list that this representation replaced: its size bounds the length of a
    /// list, which `list_guard_length` checks before anything is allocated.
    fn list_node_type(&self, element: &Type) -> String {
        format!("{{ ptr, {} }}", self.ty(element))
    }

    fn list_chunk_type(&self, element: &Type) -> String {
        format!("{{ ptr, i64, i64, [0 x {}] }}", self.ty(element))
    }

    /// The capacity of the first chunk of a list built by `List.cons`, and the largest capacity of
    /// a chunk that it adds, in slots of `element` on the largest layout of its type.
    fn list_capacities(&self, element: &Type) -> (usize, usize) {
        let (size, align) = storage_layout(element, self.module);
        let offset = LIST_HEADER_BYTES.next_multiple_of(align.max(1));
        let stride = size.max(1);
        let fit = |bytes: usize| (bytes.saturating_sub(offset) / stride).max(1);
        (fit(LIST_FIRST_CHUNK_BYTES), fit(LIST_CHUNK_MAX_BYTES))
    }

    /// The address of header field `field` of `chunk`: 1 is `rest` and 2 is `capacity`.
    fn list_field(&mut self, element: &Type, chunk: &str, field: usize) -> String {
        self.value(format!(
            "getelementptr inbounds {}, ptr {chunk}, i32 0, i32 {field}",
            self.list_chunk_type(element)
        ))
    }

    fn list_load_field(&mut self, element: &Type, chunk: &str, field: usize) -> String {
        let pointer = self.list_field(element, chunk, field);
        self.value(format!("load i64, ptr {pointer}"))
    }

    fn list_store_field(&mut self, element: &Type, chunk: &str, field: usize, value: &str) {
        let pointer = self.list_field(element, chunk, field);
        self.instruction(format!("store i64 {value}, ptr {pointer}"));
    }

    /// The address of slot `slot` of `chunk`.
    pub(super) fn list_slot(&mut self, element: &Type, chunk: &str, slot: &str) -> String {
        self.value(format!(
            "getelementptr inbounds {}, ptr {chunk}, i32 0, i32 3, i64 {slot}",
            self.list_chunk_type(element)
        ))
    }

    /// The size in bytes of a chunk of `capacity` slots, an integer literal or a value.
    fn list_chunk_bytes(&mut self, element: &Type, capacity: &str) -> String {
        let ty = self.ty(element);
        if capacity.bytes().all(|byte| byte.is_ascii_digit()) {
            return format!(
                "ptrtoint (ptr getelementptr ({{ ptr, i64, i64, [{capacity} x {ty}] }}, ptr null, i32 1) to i64)"
            );
        }
        let slots = self.value(format!(
            "mul i64 {capacity}, ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64)"
        ));
        self.value(format!(
            "add i64 {slots}, ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)",
            self.list_chunk_type(element)
        ))
    }

    /// Allocates a chunk of `capacity` slots with its header written.
    fn list_alloc_chunk(
        &mut self,
        element: &Type,
        capacity: &str,
        next: &str,
        rest: &str,
    ) -> String {
        let bytes = self.list_chunk_bytes(element, capacity);
        let chunk = self.value(format!("call ptr @tz.alloc(i64 {bytes})"));
        self.list_write_header(element, &chunk, next, rest, capacity);
        chunk
    }

    fn list_write_header(
        &mut self,
        element: &Type,
        chunk: &str,
        next: &str,
        rest: &str,
        capacity: &str,
    ) {
        self.instruction(format!("store ptr {next}, ptr {chunk}"));
        self.list_store_field(element, chunk, 1, rest);
        self.list_store_field(element, chunk, 2, capacity);
    }

    /// The slot of the first element of the list `(chunk, length)`, whose length is above zero.
    fn list_first_slot(&mut self, element: &Type, chunk: &str, length: &str) -> String {
        let rest = self.list_load_field(element, chunk, 1);
        let capacity = self.list_load_field(element, chunk, 2);
        let live = self.value(format!("sub i64 {length}, {rest}"));
        self.value(format!("sub i64 {capacity}, {live}"))
    }

    /// Traps unless a list of `length` elements has an allocation size that the program can
    /// address, before the elements are computed.
    pub(super) fn list_guard_length(&mut self, element: &Type, length: &str) {
        self.allocation_size(&self.list_node_type(element), length);
    }

    /// Allocates the only chunk of a list of `length` elements, no chunk if `length` is zero.
    pub(super) fn list_builder(&mut self, element: &Type, length: &str) -> ListBuilder {
        if length.bytes().all(|byte| byte.is_ascii_digit()) && length != "0" {
            let chunk = self.list_alloc_chunk(element, length, "null", "0");
            return ListBuilder { chunk };
        }
        let entry = self.block.clone();
        let allocate = self.label();
        let join = self.label();
        let empty = self.value(format!("icmp eq i64 {length}, 0"));
        self.branch(&empty, &join, &allocate);
        self.begin(&allocate);
        let chunk = self.list_alloc_chunk(element, length, "null", "0");
        self.jump(&join);
        self.begin(&join);
        let chunk = self.value(format!(
            "phi ptr [ null, %{entry} ], [ {chunk}, %{allocate} ]"
        ));
        ListBuilder { chunk }
    }

    /// Stores `value` as the element at position `index`.
    pub(super) fn list_append(
        &mut self,
        element: &Type,
        builder: &ListBuilder,
        index: &str,
        value: &str,
    ) {
        let pointer = self.list_slot(element, &builder.chunk, index);
        self.instruction(format!("store {} {value}, ptr {pointer}", self.ty(element)));
    }

    /// Stores `value` as the element at position `length - 1 - index` of a list of `length`
    /// elements.
    pub(super) fn list_prepend(
        &mut self,
        element: &Type,
        builder: &ListBuilder,
        index: &str,
        length: &str,
        value: &str,
    ) {
        let last = self.value(format!("sub i64 {length}, 1"));
        let position = self.value(format!("sub i64 {last}, {index}"));
        self.list_append(element, builder, &position, value);
    }

    pub(super) fn list_finish(
        &mut self,
        _element: &Type,
        builder: &ListBuilder,
        length: &str,
    ) -> String {
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {}, 0",
            builder.chunk
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {length}, 1"))
    }

    /// Runs `body` once per element in order with the element's address and its position.
    pub(super) fn list_loop(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str),
    ) {
        self.list_walk(element, head, length, |emitter, step| {
            let index = step.index(emitter);
            body(emitter, &step.pointer, &index);
        });
    }

    /// `list_loop` for a body that does not need the position of the element.
    pub(super) fn list_each(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &str),
    ) {
        self.list_walk(element, head, length, |emitter, step| {
            body(emitter, &step.pointer);
        });
    }

    /// `list_each` whose body also gets the labels that leave the loop and that start the next
    /// iteration, and must jump to the second at the end of each iteration.
    pub(super) fn list_loop_control(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str, &str),
    ) {
        self.list_walk(element, head, length, |emitter, step| {
            body(emitter, &step.pointer, &step.exit, &step.advance);
        });
    }

    /// Reads one `ref [|T|]` scan argument for `List.__rev_scan` / `List.__zip_scan`, matching
    /// `for_each`'s temporary drop-scope rules when given an owned rvalue borrow.
    fn read_list_scan_arg<'a>(
        &mut self,
        arg: &'a TypedExpr,
    ) -> (String, Option<&'a TypedExpr>, Vec<Frame>, bool) {
        let owned_source = match &arg.kind {
            TypedExprKind::BorrowOperand(inner) | TypedExprKind::Borrow(inner, false)
                if matches!(inner.ty, Type::List(_)) =>
            {
                Some(inner.as_ref())
            }
            _ => None,
        };
        if let Some(inner) = owned_source {
            let (collection, frames) = self.read_operand(inner);
            let scoped = !self.is_place(inner)
                && inner.ty.needs_drop(&self.module.types())
                && (self.has_early_return || !self.try_targets.is_empty());
            if scoped {
                self.forget_temporary(&collection);
                let slot = self.spill(&inner.ty, &collection);
                if !frames.is_empty() {
                    self.frame_slots.insert(slot.clone(), frames.clone());
                }
                if self.is_unowned_ssa(&inner.ty, &collection) && self.try_targets.is_empty() {
                    self.unowned_slots.insert(slot.clone());
                }
                self.scopes.push(vec![Owned::temporary(&slot, &inner.ty)]);
            }
            (collection, Some(inner), frames, scoped)
        } else {
            let ptr = self.expression(arg);
            let loaded = self.value(format!("load %tz.list, ptr {ptr}"));
            (loaded, None, Vec::new(), false)
        }
    }

    fn release_list_scan_arg(
        &mut self,
        collection: &str,
        owned_source: Option<&TypedExpr>,
        frames: &[Frame],
        scoped: bool,
    ) {
        if scoped {
            let scope = self.scopes.pop().expect("list scan source scope");
            self.drop_scope(&scope);
        } else if let Some(inner) = owned_source {
            self.release_operand(inner, collection, frames);
        }
    }

    fn emit_list_loop_iteration(&mut self, body: &TypedExpr, exit: &str, advance: &str) {
        self.loop_targets.push(LoopTargets {
            exit: exit.to_owned(),
            advance: advance.to_owned(),
            scope_base: self.scopes.len(),
            temporary_base: self.temporaries.len(),
        });
        self.cover(crate::coverage::RegionKind::Loop, body.span);
        self.with_temp_scope(|this| {
            this.expression(body);
        });
        self.loop_targets.pop();
    }

    fn peel_list_scan_source(mut expr: &TypedExpr) -> &TypedExpr {
        loop {
            match &expr.kind {
                TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::BorrowOperand(inner) => expr = inner,
                _ => return expr,
            }
        }
    }

    fn resolve_scan_builtin(&self, callee: &TypedExpr) -> Option<Builtin> {
        match &callee.kind {
            TypedExprKind::Function(FunctionRef::Builtin(instance)) => Some(instance.builtin),
            TypedExprKind::Function(FunctionRef::User(id)) => self
                .module
                .functions
                .get(*id)
                .and_then(call_specialization::builtin_wrapper)
                .map(|instance| instance.builtin),
            _ => None,
        }
    }

    /// PS12 (FP-H04): intercepts `for x in List.__rev_scan xs do body` and walks `xs` from the
    /// last chunk to the first chunk (and within each chunk from its last slot down to its first
    /// live slot) with zero intermediate list allocation.
    pub(super) fn try_emit_rev_list_for_each(
        &mut self,
        local: &Local,
        source: &TypedExpr,
        body: &TypedExpr,
    ) -> bool {
        let unwrapped = Self::peel_list_scan_source(source);
        let TypedExprKind::Call(callee, args) = &unwrapped.kind else {
            return false;
        };
        if self.resolve_scan_builtin(callee) != Some(Builtin::ListRevScan) || args.len() != 1 {
            return false;
        }
        let Type::List(element) = &source.ty else {
            return false;
        };
        let (collection, owned_source, frames, scoped_source) = self.read_list_scan_arg(&args[0]);
        let head = self.value(format!("extractvalue %tz.list {collection}, 0"));
        let length = self.value(format!("extractvalue %tz.list {collection}, 1"));
        self.borrowed_locals.insert(local.id);
        self.loop_items.insert(local.id);
        self.list_loop_control_rev(
            element,
            &head,
            &length,
            |emitter, pointer, exit, advance| {
                emitter.bind_storage(local.id, pointer.to_owned());
                emitter.emit_list_loop_iteration(body, exit, advance);
            },
        );
        self.loop_items.remove(&local.id);
        self.borrowed_locals.remove(&local.id);
        self.release_list_scan_arg(&collection, owned_source, &frames, scoped_source);
        true
    }

    /// PS13 (FP-H05 / FP-H06): intercepts `for (a, b) in List.__zip_scan left right do body` and
    /// walks both lists in lockstep by `min(rem_left, rem_right)` chunk runs with zero heap
    /// allocation.
    pub(super) fn try_emit_zip_list_for_each(
        &mut self,
        local: &Local,
        source: &TypedExpr,
        body: &TypedExpr,
    ) -> bool {
        let unwrapped = Self::peel_list_scan_source(source);
        let TypedExprKind::Call(callee, args) = &unwrapped.kind else {
            return false;
        };
        if self.resolve_scan_builtin(callee) != Some(Builtin::ListZipScan) || args.len() != 2 {
            return false;
        }
        let Type::List(pair_ty) = &source.ty else {
            return false;
        };
        let Type::Tuple(parts) = pair_ty.as_ref() else {
            return false;
        };
        let [left_el, right_el] = parts.as_slice() else {
            return false;
        };
        let (left_val, left_owned, left_frames, left_scoped) = self.read_list_scan_arg(&args[0]);
        let (right_val, right_owned, right_frames, right_scoped) =
            self.read_list_scan_arg(&args[1]);
        let left_head = self.value(format!("extractvalue %tz.list {left_val}, 0"));
        let left_len = self.value(format!("extractvalue %tz.list {left_val}, 1"));
        let right_head = self.value(format!("extractvalue %tz.list {right_val}, 0"));
        let right_len = self.value(format!("extractvalue %tz.list {right_val}, 1"));
        let left_shorter = self.value(format!("icmp ult i64 {left_len}, {right_len}"));
        let common = self.value(format!(
            "select i1 {left_shorter}, i64 {left_len}, i64 {right_len}"
        ));
        let pair_slot = self.slot(&local.ty);
        let pair_llvm = self.ty(&local.ty);
        let left_llvm = self.ty(left_el);
        let right_llvm = self.ty(right_el);
        self.borrowed_locals.insert(local.id);
        self.loop_items.insert(local.id);
        self.list_lockstep_loop_control(
            left_el,
            right_el,
            (&left_head, &left_len),
            (&right_head, &right_len),
            &common,
            |emitter, left_ptr, right_ptr, exit, advance| {
                let a = emitter.value(format!("load {left_llvm}, ptr {left_ptr}"));
                let b = emitter.value(format!("load {right_llvm}, ptr {right_ptr}"));
                let a_dst = emitter.value(format!(
                    "getelementptr inbounds {pair_llvm}, ptr {pair_slot}, i32 0, i32 0"
                ));
                let b_dst = emitter.value(format!(
                    "getelementptr inbounds {pair_llvm}, ptr {pair_slot}, i32 0, i32 1"
                ));
                emitter.instruction(format!("store {left_llvm} {a}, ptr {a_dst}"));
                emitter.instruction(format!("store {right_llvm} {b}, ptr {b_dst}"));
                emitter.bind_storage(local.id, pair_slot.clone());
                emitter.emit_list_loop_iteration(body, exit, advance);
            },
        );
        self.loop_items.remove(&local.id);
        self.borrowed_locals.remove(&local.id);
        self.release_list_scan_arg(&right_val, right_owned, &right_frames, right_scoped);
        self.release_list_scan_arg(&left_val, left_owned, &left_frames, left_scoped);
        true
    }

    /// PS12 (FP-H04): reverse chunk-slice walk of `(head, length)`. Uses a zero-overhead single-
    /// chunk fast path when `head.rest == 0`, a stack buffer of 64 chunk pointers for multi-chunk
    /// lists up to 64 chunks, and a temporary heap pointer array only beyond 64 chunks.
    pub(super) fn list_loop_control_rev(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str, &str),
    ) {
        const STACK_CHUNKS: usize = 64;
        let stack_buf = self.fresh();
        self.allocas.push(format!(
            "{stack_buf} = alloca [{STACK_CHUNKS} x ptr], align 8"
        ));
        let need_early_cleanup = self.has_early_return || !self.try_targets.is_empty();
        let heap_slot = self.fresh();
        let heap_vec_ty = Type::Vec(Box::new(Type::I64));
        if need_early_cleanup {
            self.allocas.push(format!("{heap_slot} = alloca %tz.vec"));
            self.instruction(format!("store %tz.vec zeroinitializer, ptr {heap_slot}"));
            self.scopes
                .push(vec![Owned::temporary(&heap_slot, &heap_vec_ty)]);
        } else {
            self.allocas.push(format!("{heap_slot} = alloca ptr"));
            self.instruction(format!("store ptr null, ptr {heap_slot}"));
        }

        let first = self.label();
        let single_prep = self.label();
        let multi_collect_init = self.label();
        let collect_loop = self.label();
        let collect_grow = self.label();
        let grow_alloc = self.label();
        let grow_realloc = self.label();
        let grow_done = self.label();
        let collect_store = self.label();
        let collect_latch = self.label();
        let multi_start = self.label();
        let multi_step = self.label();
        let run_body = self.label();
        let slots = self.label();
        let current = self.label();
        let advance = self.label();
        let after = self.label();
        let multi_next = self.label();
        let exit = self.label();

        let cur_chunk = self.fresh();
        let next_c = self.fresh();
        let nchunks = self.fresh();
        let next_n = self.fresh();
        let buf_ptr = self.fresh();
        let buf_after = self.fresh();
        let buf_cap = self.fresh();
        let cap_after = self.fresh();
        let is_heap = self.fresh();
        let heap_after = self.fresh();
        let ci = self.fresh();
        let prev_ci = self.fresh();
        let buf_cur = self.fresh();
        let chunks_buf = self.fresh();
        let rem = self.fresh();
        let next_rem = self.fresh();

        let nonempty = self.value(format!("icmp ne i64 {length}, 0"));
        self.branch(&nonempty, &first, &exit);

        self.begin(&first);
        let head_rest = self.list_load_field(element, head, 1);
        let head_cap = self.list_load_field(element, head, 2);
        let head_live = self.value(format!("sub i64 {length}, {head_rest}"));
        let first_slot = self.value(format!("sub i64 {head_cap}, {head_live}"));
        let single = self.value(format!("icmp eq i64 {head_rest}, 0"));
        self.branch(&single, &single_prep, &multi_collect_init);

        self.begin(&single_prep);
        let single_base = self.list_slot(element, head, &first_slot);
        self.jump(&run_body);

        self.begin(&multi_collect_init);
        self.jump(&collect_loop);

        self.begin(&collect_loop);
        self.instruction(format!(
            "{cur_chunk} = phi ptr [ {head}, %{multi_collect_init} ], [ {next_c}, %{collect_latch} ]"
        ));
        self.instruction(format!(
            "{nchunks} = phi i64 [ 0, %{multi_collect_init} ], [ {next_n}, %{collect_latch} ]"
        ));
        self.instruction(format!(
            "{buf_ptr} = phi ptr [ {stack_buf}, %{multi_collect_init} ], [ {buf_after}, %{collect_latch} ]"
        ));
        self.instruction(format!(
            "{buf_cap} = phi i64 [ {STACK_CHUNKS}, %{multi_collect_init} ], [ {cap_after}, %{collect_latch} ]"
        ));
        self.instruction(format!(
            "{is_heap} = phi i1 [ false, %{multi_collect_init} ], [ {heap_after}, %{collect_latch} ]"
        ));
        let need_grow = self.value(format!("icmp eq i64 {nchunks}, {buf_cap}"));
        self.branch(&need_grow, &collect_grow, &collect_store);

        self.begin(&collect_grow);
        let new_cap = self.value(format!("shl i64 {buf_cap}, 1"));
        let ptr_stride = "ptrtoint (ptr getelementptr (ptr, ptr null, i32 1) to i64)";
        let new_bytes = self.value(format!("mul i64 {new_cap}, {ptr_stride}"));
        self.branch(&is_heap, &grow_realloc, &grow_alloc);

        self.begin(&grow_alloc);
        let fresh_buf = self.value(format!("call ptr @tz.alloc(i64 {new_bytes})"));
        let copy_bytes_64 = self.value(format!("mul i64 {nchunks}, {ptr_stride}"));
        let (width, copy_bytes) = if self.globals.wasm && !self.globals.memory64 {
            (
                "i32",
                self.value(format!("trunc i64 {copy_bytes_64} to i32")),
            )
        } else {
            ("i64", copy_bytes_64)
        };
        self.intrinsics.insert(format!(
            "declare void @llvm.memcpy.p0.p0.{width}(ptr noalias writeonly, ptr noalias readonly, {width}, i1 immarg)"
        ));
        self.instruction(format!(
            "call void @llvm.memcpy.p0.p0.{width}(ptr {fresh_buf}, ptr {buf_ptr}, {width} {copy_bytes}, i1 false)"
        ));
        self.jump(&grow_done);

        self.begin(&grow_realloc);
        let old_bytes = self.value(format!("mul i64 {buf_cap}, {ptr_stride}"));
        let grown_buf = self.value(format!(
            "call ptr @tz.realloc(ptr {buf_ptr}, i64 {old_bytes}, i64 {new_bytes})"
        ));
        self.jump(&grow_done);

        self.begin(&grow_done);
        let grown_ptr = self.value(format!(
            "phi ptr [ {fresh_buf}, %{grow_alloc} ], [ {grown_buf}, %{grow_realloc} ]"
        ));
        if need_early_cleanup {
            let v0 = self.value(format!(
                "insertvalue %tz.vec zeroinitializer, ptr {grown_ptr}, 0"
            ));
            self.instruction(format!("store %tz.vec {v0}, ptr {heap_slot}"));
        } else {
            self.instruction(format!("store ptr {grown_ptr}, ptr {heap_slot}"));
        }
        self.jump(&collect_store);

        self.begin(&collect_store);
        self.instruction(format!(
            "{buf_after} = phi ptr [ {buf_ptr}, %{collect_loop} ], [ {grown_ptr}, %{grow_done} ]"
        ));
        self.instruction(format!(
            "{cap_after} = phi i64 [ {buf_cap}, %{collect_loop} ], [ {new_cap}, %{grow_done} ]"
        ));
        self.instruction(format!(
            "{heap_after} = phi i1 [ {is_heap}, %{collect_loop} ], [ true, %{grow_done} ]"
        ));
        let slot_ptr = self.value(format!(
            "getelementptr inbounds ptr, ptr {buf_after}, i64 {nchunks}"
        ));
        self.instruction(format!("store ptr {cur_chunk}, ptr {slot_ptr}"));
        self.instruction(format!("{next_n} = add nuw i64 {nchunks}, 1"));
        self.instruction(format!("{next_c} = load ptr, ptr {cur_chunk}"));
        let has_more = self.value(format!("icmp ne ptr {next_c}, null"));
        self.branch(&has_more, &collect_latch, &multi_start);

        self.begin(&collect_latch);
        self.jump(&collect_loop);

        self.begin(&multi_start);
        let last_idx = self.value(format!("sub nuw i64 {next_n}, 1"));
        self.jump(&multi_step);

        self.begin(&multi_step);
        self.instruction(format!(
            "{ci} = phi i64 [ {last_idx}, %{multi_start} ], [ {prev_ci}, %{multi_next} ]"
        ));
        self.instruction(format!(
            "{buf_cur} = phi ptr [ {buf_after}, %{multi_start} ], [ {chunks_buf}, %{multi_next} ]"
        ));
        let c_ptr_slot = self.value(format!(
            "getelementptr inbounds ptr, ptr {buf_cur}, i64 {ci}"
        ));
        let chunk_now = self.value(format!("load ptr, ptr {c_ptr_slot}"));
        let chunk_cap = self.list_load_field(element, &chunk_now, 2);
        let is_head = self.value(format!("icmp eq i64 {ci}, 0"));
        let chunk_start = self.value(format!("select i1 {is_head}, i64 {first_slot}, i64 0"));
        let chunk_run = self.value(format!("sub i64 {chunk_cap}, {chunk_start}"));
        let chunk_base = self.list_slot(element, &chunk_now, &chunk_start);
        self.jump(&run_body);

        self.begin(&run_body);
        let base = self.value(format!(
            "phi ptr [ {single_base}, %{single_prep} ], [ {chunk_base}, %{multi_step} ]"
        ));
        let run = self.value(format!(
            "phi i64 [ {length}, %{single_prep} ], [ {chunk_run}, %{multi_step} ]"
        ));
        let rem_chunks = self.value(format!(
            "phi i64 [ 0, %{single_prep} ], [ {ci}, %{multi_step} ]"
        ));
        self.instruction(format!(
            "{chunks_buf} = phi ptr [ null, %{single_prep} ], [ {buf_cur}, %{multi_step} ]"
        ));
        self.jump(&slots);

        self.begin(&slots);
        self.instruction(format!(
            "{rem} = phi i64 [ {run}, %{run_body} ], [ {next_rem}, %{advance} ]"
        ));
        let more = self.value(format!("icmp ne i64 {rem}, 0"));
        self.branch(&more, &current, &after);

        self.begin(&current);
        let offset = self.value(format!("sub nuw i64 {rem}, 1"));
        let pointer = self.value(format!(
            "getelementptr inbounds {}, ptr {base}, i64 {offset}",
            self.ty(element)
        ));
        body(self, &pointer, &exit, &advance);
        self.jump(&advance);

        self.begin(&advance);
        self.instruction(format!("{next_rem} = sub nuw i64 {rem}, 1"));
        self.jump(&slots);

        self.begin(&after);
        let more_chunks = self.value(format!("icmp ne i64 {rem_chunks}, 0"));
        self.branch(&more_chunks, &multi_next, &exit);

        self.begin(&multi_next);
        self.instruction(format!("{prev_ci} = sub nuw i64 {rem_chunks}, 1"));
        self.jump(&multi_step);

        self.begin(&exit);
        if need_early_cleanup {
            let scope = self.scopes.pop().expect("rev chunk buffer scope");
            self.drop_scope(&scope);
        } else {
            let free_heap = self.label();
            let done_exit = self.label();
            let heap_ptr = self.value(format!("load ptr, ptr {heap_slot}"));
            let has_heap = self.value(format!("icmp ne ptr {heap_ptr}, null"));
            self.branch(&has_heap, &free_heap, &done_exit);
            self.begin(&free_heap);
            self.instruction(format!("call void @tz.free(ptr {heap_ptr})"));
            self.jump(&done_exit);
            self.begin(&done_exit);
        }
    }

    /// PS12 (FP-H02): moves all elements of an owned `Vec<T>` (`vec_value`) into a single-chunk
    /// list with one `llvm.memcpy` (no element clones, no element destructors) and frees only the
    /// source `Vec` buffer shell. When `len == 0`, frees any reserved buffer and returns the empty
    /// list (`zeroinitializer`) with 0 chunk allocations.
    pub(super) fn list_of_vec_move(&mut self, element: &Type, vec_value: &str) -> String {
        let data = self.value(format!("extractvalue %tz.vec {vec_value}, 0"));
        let length = self.value(format!("extractvalue %tz.vec {vec_value}, 1"));
        let capacity = self.value(format!("extractvalue %tz.vec {vec_value}, 2"));
        let is_empty = self.value(format!("icmp eq i64 {length}, 0"));
        let empty = self.label();
        let free_empty = self.label();
        let empty_done = self.label();
        let nonempty = self.label();
        let done = self.label();
        self.branch(&is_empty, &empty, &nonempty);

        self.begin(&empty);
        let has_buf = self.value(format!("icmp ne i64 {capacity}, 0"));
        self.branch(&has_buf, &free_empty, &empty_done);
        self.begin(&free_empty);
        self.instruction(format!("call void @tz.free(ptr {data})"));
        self.jump(&empty_done);
        self.begin(&empty_done);
        self.jump(&done);

        self.begin(&nonempty);
        let chunk = self.list_alloc_chunk(element, &length, "null", "0");
        let target = self.list_slot(element, &chunk, "0");
        self.list_copy_slots(element, &target, &data, &length);
        self.instruction(format!("call void @tz.free(ptr {data})"));
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {chunk}, 0"
        ));
        let nonempty_list = self.value(format!("insertvalue %tz.list {list}, i64 {length}, 1"));
        let nonempty_end = self.block.clone();
        self.jump(&done);

        self.begin(&done);
        self.value(format!(
            "phi %tz.list [ zeroinitializer, %{empty_done} ], [ {nonempty_list}, %{nonempty_end} ]"
        ))
    }

    /// The loop of the three above. It is two loops. The outer one goes from chunk to chunk, and
    /// the inner one is a counted loop over the `run` live slots of the chunk from a base address:
    /// the shape of a loop over an array, which LLVM unrolls and vectorizes. A cursor that leaves
    /// a chunk by a branch inside a single loop keeps the slot, the end of the chunk and the
    /// chunk in the chain from an element to the next.
    fn list_walk(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &ListStep),
    ) {
        self.list_runs(
            element,
            head,
            length,
            |emitter, base, run, position, exit| {
                let before = emitter.block.clone();
                let slots = emitter.label();
                let current = emitter.label();
                let advance = emitter.label();
                let step = emitter.increment_block(&advance);
                let after = emitter.label();
                let offset = emitter.fresh();
                let next_offset = emitter.fresh();
                emitter.jump(&slots);
                emitter.begin(&slots);
                emitter.instruction(format!(
                    "{offset} = phi i64 [ 0, %{before} ], [ {next_offset}, %{step} ]"
                ));
                let more = emitter.value(format!("icmp ult i64 {offset}, {run}"));
                emitter.branch(&more, &current, &after);
                emitter.begin(&current);
                let pointer = emitter.value(format!(
                    "getelementptr inbounds {}, ptr {base}, i64 {offset}",
                    emitter.ty(element)
                ));
                body(
                    emitter,
                    &ListStep {
                        pointer,
                        position: position.to_owned(),
                        offset: offset.clone(),
                        exit: exit.to_owned(),
                        advance: advance.clone(),
                    },
                );
                emitter.jump(&advance);
                emitter.begin(&advance);
                // `offset < run` as unsigned numbers: the step cannot wrap (R4).
                emitter.audit_increment(&step, 64, &offset, "1", Flags::UNSIGNED);
                let words = emitter.flag_text(Flags::UNSIGNED);
                emitter.instruction(format!("{next_offset} = add {words}i64 {offset}, 1"));
                emitter.jump(&slots);
                emitter.begin(&after);
            },
        );
    }

    /// Runs `body` once per chunk of the list `(head, length)`, in order, with the address of the
    /// first live slot of the chunk, the number of live slots and the number of elements before
    /// them, and the label that leaves the loop. The body ends in the block that goes on to the
    /// next chunk.
    fn list_runs(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str, &str, &str),
    ) {
        let first = self.label();
        let chunks = self.label();
        let hop = self.label();
        let exit = self.label();
        let chunk = self.fresh();
        let next_chunk = self.fresh();
        let position = self.fresh();
        let next_position = self.fresh();
        let start = self.fresh();
        let nonempty = self.value(format!("icmp ne i64 {length}, 0"));
        self.branch(&nonempty, &first, &exit);
        self.begin(&first);
        let first_slot = self.list_first_slot(element, head, length);
        self.jump(&chunks);
        self.begin(&chunks);
        self.instruction(format!(
            "{chunk} = phi ptr [ {head}, %{first} ], [ {next_chunk}, %{hop} ]"
        ));
        self.instruction(format!(
            "{position} = phi i64 [ 0, %{first} ], [ {next_position}, %{hop} ]"
        ));
        self.instruction(format!(
            "{start} = phi i64 [ {first_slot}, %{first} ], [ 0, %{hop} ]"
        ));
        let capacity = self.list_load_field(element, &chunk, 2);
        let run = self.value(format!("sub i64 {capacity}, {start}"));
        let base = self.list_slot(element, &chunk, &start);
        body(self, &base, &run, &position, &exit);
        self.instruction(format!("{next_position} = add i64 {position}, {run}"));
        let remaining = self.value(format!("icmp ult i64 {next_position}, {length}"));
        self.branch(&remaining, &hop, &exit);
        self.begin(&hop);
        self.instruction(format!("{next_chunk} = load ptr, ptr {chunk}"));
        self.jump(&chunks);
        self.begin(&exit);
    }

    /// Runs `body` once per pair of elements of two lists, each a head and a length, in order, as
    /// many pairs as `length`, the smaller of the lengths. The body gets the addresses of a pair
    /// and ends in the block that goes on with the next pair.
    ///
    /// A run is the pairs that lie in one chunk of each list: as many as the smaller of the slots
    /// that the two current chunks have left, and of the pairs that `length` has left. The outer
    /// loop goes from run to run, and the inner loop is a counted loop over a run, as in
    /// `list_walk`. Only a cursor whose chunk the run used up moves on to the next chunk.
    pub(super) fn list_lockstep_loop(
        &mut self,
        element: &Type,
        left: (&str, &str),
        right: (&str, &str),
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str),
    ) {
        self.list_lockstep_loop_control(
            element,
            element,
            left,
            right,
            length,
            |emitter, left_ptr, right_ptr, _, _| body(emitter, left_ptr, right_ptr),
        );
    }

    /// Heterogeneous 2-list lockstep chunk-slice walk with `exit` / `advance` loop control labels
    /// for `List.__zip_scan` (PS13) and `list_lockstep_loop`.
    pub(super) fn list_lockstep_loop_control(
        &mut self,
        left_element: &Type,
        right_element: &Type,
        left: (&str, &str),
        right: (&str, &str),
        length: &str,
        body: impl FnOnce(&mut Self, &str, &str, &str, &str),
    ) {
        let first = self.label();
        let runs = self.label();
        let slots = self.label();
        let current = self.label();
        let advance = self.label();
        let step = self.increment_block(&advance);
        let after = self.label();
        let moving = self.label();
        let left_hop = self.label();
        let left_join = self.label();
        let right_hop = self.label();
        let join = self.label();
        let exit = self.label();
        let left_chunk = self.fresh();
        let left_next_chunk = self.fresh();
        let left_slot = self.fresh();
        let left_next_slot = self.fresh();
        let right_chunk = self.fresh();
        let right_next_chunk = self.fresh();
        let right_slot = self.fresh();
        let right_next_slot = self.fresh();
        let compared = self.fresh();
        let next_compared = self.fresh();
        let offset = self.fresh();
        let next_offset = self.fresh();
        let nonempty = self.value(format!("icmp ne i64 {length}, 0"));
        self.branch(&nonempty, &first, &exit);
        self.begin(&first);
        let left_start = self.list_first_slot(left_element, left.0, left.1);
        let right_start = self.list_first_slot(right_element, right.0, right.1);
        self.jump(&runs);
        self.begin(&runs);
        self.instruction(format!(
            "{left_chunk} = phi ptr [ {}, %{first} ], [ {left_next_chunk}, %{join} ]",
            left.0
        ));
        self.instruction(format!(
            "{left_slot} = phi i64 [ {left_start}, %{first} ], [ {left_next_slot}, %{join} ]"
        ));
        self.instruction(format!(
            "{right_chunk} = phi ptr [ {}, %{first} ], [ {right_next_chunk}, %{join} ]",
            right.0
        ));
        self.instruction(format!(
            "{right_slot} = phi i64 [ {right_start}, %{first} ], [ {right_next_slot}, %{join} ]"
        ));
        self.instruction(format!(
            "{compared} = phi i64 [ 0, %{first} ], [ {next_compared}, %{join} ]"
        ));
        let left_capacity = self.list_load_field(left_element, &left_chunk, 2);
        let right_capacity = self.list_load_field(right_element, &right_chunk, 2);
        let left_room = self.value(format!("sub i64 {left_capacity}, {left_slot}"));
        let right_room = self.value(format!("sub i64 {right_capacity}, {right_slot}"));
        let pending = self.value(format!("sub i64 {length}, {compared}"));
        let left_less = self.value(format!("icmp ult i64 {left_room}, {right_room}"));
        let room = self.value(format!(
            "select i1 {left_less}, i64 {left_room}, i64 {right_room}"
        ));
        let room_less = self.value(format!("icmp ult i64 {room}, {pending}"));
        let run = self.value(format!("select i1 {room_less}, i64 {room}, i64 {pending}"));
        let left_base = self.list_slot(left_element, &left_chunk, &left_slot);
        let right_base = self.list_slot(right_element, &right_chunk, &right_slot);
        self.jump(&slots);
        self.begin(&slots);
        self.instruction(format!(
            "{offset} = phi i64 [ 0, %{runs} ], [ {next_offset}, %{step} ]"
        ));
        let more = self.value(format!("icmp ult i64 {offset}, {run}"));
        self.branch(&more, &current, &after);
        self.begin(&current);
        let left_ty = self.ty(left_element);
        let right_ty = self.ty(right_element);
        let left_pointer = self.value(format!(
            "getelementptr inbounds {left_ty}, ptr {left_base}, i64 {offset}"
        ));
        let right_pointer = self.value(format!(
            "getelementptr inbounds {right_ty}, ptr {right_base}, i64 {offset}"
        ));
        body(self, &left_pointer, &right_pointer, &exit, &advance);
        self.jump(&advance);
        self.begin(&advance);
        // `offset < run` as unsigned numbers: the step cannot wrap (R5).
        self.audit_increment(&step, 64, &offset, "1", Flags::UNSIGNED);
        let words = self.flag_text(Flags::UNSIGNED);
        self.instruction(format!("{next_offset} = add {words}i64 {offset}, 1"));
        self.jump(&slots);
        self.begin(&after);
        self.instruction(format!("{next_compared} = add i64 {compared}, {run}"));
        let remaining = self.value(format!("icmp ult i64 {next_compared}, {length}"));
        self.branch(&remaining, &moving, &exit);
        self.begin(&moving);
        let left_moved = self.value(format!("add i64 {left_slot}, {run}"));
        let left_full = self.value(format!("icmp eq i64 {left_moved}, {left_capacity}"));
        self.branch(&left_full, &left_hop, &left_join);
        self.begin(&left_hop);
        let left_following = self.value(format!("load ptr, ptr {left_chunk}"));
        self.jump(&left_join);
        self.begin(&left_join);
        self.instruction(format!(
            "{left_next_chunk} = phi ptr [ {left_following}, %{left_hop} ], [ {left_chunk}, %{moving} ]"
        ));
        self.instruction(format!(
            "{left_next_slot} = phi i64 [ 0, %{left_hop} ], [ {left_moved}, %{moving} ]"
        ));
        let right_moved = self.value(format!("add i64 {right_slot}, {run}"));
        let right_full = self.value(format!("icmp eq i64 {right_moved}, {right_capacity}"));
        self.branch(&right_full, &right_hop, &join);
        self.begin(&right_hop);
        let right_following = self.value(format!("load ptr, ptr {right_chunk}"));
        self.jump(&join);
        self.begin(&join);
        self.instruction(format!(
            "{right_next_chunk} = phi ptr [ {right_following}, %{right_hop} ], [ {right_chunk}, %{left_join} ]"
        ));
        self.instruction(format!(
            "{right_next_slot} = phi i64 [ 0, %{right_hop} ], [ {right_moved}, %{left_join} ]"
        ));
        self.jump(&runs);
        self.begin(&exit);
    }

    /// The address of the element at `index`, which is below the length: the loop runs once per
    /// chunk that precedes it. Constant index `0` reads directly from the head chunk (PS24 / FP-E22).
    pub(super) fn list_locate(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        index: &str,
    ) -> String {
        if index == "0" {
            let rest = self.list_load_field(element, head, 1);
            let live = self.value(format!("sub i64 {length}, {rest}"));
            let capacity = self.list_load_field(element, head, 2);
            let first = self.value(format!("sub i64 {capacity}, {live}"));
            return self.list_slot(element, head, &first);
        }
        let entry = self.block.clone();
        let condition = self.label();
        let outside = self.label();
        let found = self.label();
        let chunk = self.fresh();
        let next_chunk = self.fresh();
        let remaining = self.fresh();
        let rest = self.fresh();
        let target = self.fresh();
        let next_target = self.fresh();
        self.jump(&condition);
        self.begin(&condition);
        self.instruction(format!(
            "{chunk} = phi ptr [ {head}, %{entry} ], [ {next_chunk}, %{outside} ]"
        ));
        self.instruction(format!(
            "{remaining} = phi i64 [ {length}, %{entry} ], [ {rest}, %{outside} ]"
        ));
        self.instruction(format!(
            "{target} = phi i64 [ {index}, %{entry} ], [ {next_target}, %{outside} ]"
        ));
        let pointer = self.list_field(element, &chunk, 1);
        self.instruction(format!("{rest} = load i64, ptr {pointer}"));
        let live = self.value(format!("sub i64 {remaining}, {rest}"));
        let inside = self.value(format!("icmp ult i64 {target}, {live}"));
        self.branch(&inside, &found, &outside);
        self.begin(&outside);
        self.instruction(format!("{next_target} = sub i64 {target}, {live}"));
        self.instruction(format!("{next_chunk} = load ptr, ptr {chunk}"));
        self.jump(&condition);
        self.begin(&found);
        let capacity = self.list_load_field(element, &chunk, 2);
        let first = self.value(format!("sub i64 {capacity}, {live}"));
        let slot = self.value(format!("add i64 {first}, {target}"));
        self.list_slot(element, &chunk, &slot)
    }

    /// The list without its first `count` elements, a view of the same chunks; `length` is at
    /// least `count`. A chunk whose elements are all skipped is passed over.
    pub(super) fn list_skip(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        count: usize,
    ) -> String {
        let entry = self.block.clone();
        let condition = self.label();
        let outside = self.label();
        let done = self.label();
        let chunk = self.fresh();
        let next_chunk = self.fresh();
        let remaining = self.value(format!("sub i64 {length}, {count}"));
        let empty = self.value(format!("icmp eq i64 {remaining}, 0"));
        self.branch(&empty, &done, &condition);
        self.begin(&condition);
        self.instruction(format!(
            "{chunk} = phi ptr [ {head}, %{entry} ], [ {next_chunk}, %{outside} ]"
        ));
        let pointer = self.list_field(element, &chunk, 1);
        let rest = self.value(format!("load i64, ptr {pointer}"));
        let starts_here = self.value(format!("icmp ugt i64 {remaining}, {rest}"));
        self.branch(&starts_here, &done, &outside);
        self.begin(&outside);
        self.instruction(format!("{next_chunk} = load ptr, ptr {chunk}"));
        self.jump(&condition);
        self.begin(&done);
        let view = self.value(format!(
            "phi ptr [ null, %{entry} ], [ {chunk}, %{condition} ]"
        ));
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {view}, 0"
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {remaining}, 1"))
    }

    /// `List.cons`: the list `value :: list`, which takes the storage of `list`; `length` is below
    /// the largest length. The element goes into the slot before the first one if the first chunk
    /// has one, else into the last slot of a new first chunk.
    pub(super) fn list_push_front(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        value: &str,
    ) -> String {
        let (first, largest) = self.list_capacities(element);
        let entry = self.block.clone();
        let check = self.label();
        let fit = self.label();
        let grow = self.label();
        let done = self.label();
        let empty = self.value(format!("icmp eq i64 {length}, 0"));
        self.branch(&empty, &grow, &check);
        self.begin(&check);
        let rest = self.list_load_field(element, head, 1);
        let capacity = self.list_load_field(element, head, 2);
        let live = self.value(format!("sub i64 {length}, {rest}"));
        let free = self.value(format!("sub i64 {capacity}, {live}"));
        let room = self.value(format!("icmp ne i64 {free}, 0"));
        self.branch(&room, &fit, &grow);
        self.begin(&fit);
        let slot = self.value(format!("sub i64 {free}, 1"));
        let pointer = self.list_slot(element, head, &slot);
        self.instruction(format!("store {} {value}, ptr {pointer}", self.ty(element)));
        self.jump(&done);
        self.begin(&grow);
        let previous = self.value(format!("phi i64 [ 0, %{entry} ], [ {capacity}, %{check} ]"));
        let half = self.value(format!("lshr i64 {previous}, 1"));
        let grown = self.value(format!("add i64 {previous}, {half}"));
        let grown = self.value(format!("add i64 {grown}, 1"));
        let over = self.value(format!("icmp ugt i64 {grown}, {largest}"));
        let capped = self.value(format!("select i1 {over}, i64 {largest}, i64 {grown}"));
        let size = self.value(format!("select i1 {empty}, i64 {first}, i64 {capped}"));
        let chunk = self.list_alloc_chunk(element, &size, head, length);
        let last = self.value(format!("sub i64 {size}, 1"));
        let pointer = self.list_slot(element, &chunk, &last);
        self.instruction(format!("store {} {value}, ptr {pointer}", self.ty(element)));
        self.jump(&done);
        self.begin(&done);
        let new_head = self.value(format!("phi ptr [ {head}, %{fit} ], [ {chunk}, %{grow} ]"));
        let length = self.value(format!("add i64 {length}, 1"));
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {new_head}, 0"
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {length}, 1"))
    }

    /// The list `list` of type `ty` with the `count` elements at `data` in front of it, in their
    /// order (PS02): what `List.cons` makes of them from the last one to the first, which takes
    /// the storage of `list`. The elements move as bytes. The last of them fill the free slots of
    /// the first chunk, and one new chunk of exactly their number holds the others, so I2 to I4
    /// hold as after the `List.cons` calls. Traps like `List.cons` if the length would pass the
    /// largest one.
    pub(super) fn list_prepend_block(
        &mut self,
        ty: &Type,
        list: &str,
        data: &str,
        count: &str,
    ) -> String {
        let Type::List(element) = ty else {
            unreachable!("`List.cons` makes a list")
        };
        let head = self.value(format!("extractvalue %tz.list {list}, 0"));
        let length = self.value(format!("extractvalue %tz.list {list}, 1"));
        let available = self.value(format!("sub i64 9223372036854775807, {length}"));
        let valid = self.value(format!("icmp ule i64 {count}, {available}"));
        self.guard(&valid, TrapKind::AllocationSize);
        let entry = self.block.clone();
        let first = self.label();
        let fill = self.label();
        let filled = self.label();
        let grow = self.label();
        let done = self.label();
        let empty = self.value(format!("icmp eq i64 {length}, 0"));
        self.branch(&empty, &filled, &first);
        self.begin(&first);
        let free = self.list_first_slot(element, &head, &length);
        let fits = self.value(format!("icmp ult i64 {count}, {free}"));
        let taken = self.value(format!("select i1 {fits}, i64 {count}, i64 {free}"));
        let any = self.value(format!("icmp ne i64 {taken}, 0"));
        self.branch(&any, &fill, &filled);
        self.begin(&fill);
        let slot = self.value(format!("sub i64 {free}, {taken}"));
        let target = self.list_slot(element, &head, &slot);
        let from = self.value(format!("sub i64 {count}, {taken}"));
        let source = self.element_pointer(element, data, &from);
        self.list_copy_slots(element, &target, &source, &taken);
        self.jump(&filled);
        self.begin(&filled);
        let taken = self.value(format!(
            "phi i64 [ 0, %{entry} ], [ 0, %{first} ], [ {taken}, %{fill} ]"
        ));
        let left = self.value(format!("sub i64 {count}, {taken}"));
        let more = self.value(format!("icmp ne i64 {left}, 0"));
        self.branch(&more, &grow, &done);
        self.begin(&grow);
        self.list_guard_length(element, &left);
        let rest = self.value(format!("add i64 {length}, {taken}"));
        let chunk = self.list_alloc_chunk(element, &left, &head, &rest);
        let target = self.list_slot(element, &chunk, "0");
        self.list_copy_slots(element, &target, data, &left);
        let grown = self.block.clone();
        self.jump(&done);
        self.begin(&done);
        let head = self.value(format!(
            "phi ptr [ {head}, %{filled} ], [ {chunk}, %{grown} ]"
        ));
        let length = self.value(format!("add i64 {length}, {count}"));
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {head}, 0"
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {length}, 1"))
    }

    /// `List.tail`: the list without its first element, which is dropped; `length` is above zero.
    /// The first chunk is freed with its last element.
    pub(super) fn list_pop_front(&mut self, element: &Type, head: &str, length: &str) -> String {
        self.list_pop_front_opt(element, head, length, true)
    }

    /// PS21 / FP-E10: pops the first element of `(head, length)`, skipping the element reload and
    /// `drop_value` when `drop_front` is `false` (the caller already moved the element out).
    pub(super) fn list_pop_front_opt(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        drop_front: bool,
    ) -> String {
        let rest = self.list_load_field(element, head, 1);
        let live = self.value(format!("sub i64 {length}, {rest}"));
        if drop_front && element.needs_drop(&self.module.types()) {
            let capacity = self.list_load_field(element, head, 2);
            let slot = self.value(format!("sub i64 {capacity}, {live}"));
            let pointer = self.list_slot(element, head, &slot);
            let previous = self.value(format!("load {}, ptr {pointer}", self.ty(element)));
            self.drop_value(element, &previous);
        }
        let entry = self.block.clone();
        let release = self.label();
        let done = self.label();
        let last = self.value(format!("icmp eq i64 {live}, 1"));
        self.branch(&last, &release, &done);
        self.begin(&release);
        let next = self.value(format!("load ptr, ptr {head}"));
        self.instruction(format!("call void @tz.free(ptr {head})"));
        self.jump(&done);
        self.begin(&done);
        let new_head = self.value(format!(
            "phi ptr [ {head}, %{entry} ], [ {next}, %{release} ]"
        ));
        let length = self.value(format!("sub i64 {length}, 1"));
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {new_head}, 0"
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {length}, 1"))
    }

    /// PS22 / FP-E15 + PS21 / FP-E10: single-chunk fast path for popping `count >= 1` elements
    /// from the front of `(head, length)`, where `length >= count`. Bits set in `moved_mask` mark
    /// front slots `0..count` already moved into match bindings so they are not reloaded or dropped.
    pub(super) fn list_pop_front_n(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        count: usize,
        moved_mask: u64,
    ) -> String {
        debug_assert!(count >= 1);
        if count == 1 {
            return self.list_pop_front_opt(element, head, length, (moved_mask & 1) == 0);
        }
        let rest = self.list_load_field(element, head, 1);
        let live = self.value(format!("sub i64 {length}, {rest}"));
        let same_chunk = self.value(format!("icmp ugt i64 {live}, {count}"));
        let fast = self.label();
        let slow = self.label();
        let done = self.label();
        self.branch(&same_chunk, &fast, &slow);

        self.begin(&fast);
        let need_any_drop = element.needs_drop(&self.module.types())
            && (0..count).any(|offset| offset >= 64 || (moved_mask & (1u64 << offset)) == 0);
        if need_any_drop {
            let capacity = self.list_load_field(element, head, 2);
            let first = self.value(format!("sub i64 {capacity}, {live}"));
            let elem_ty = self.ty(element);
            for offset in 0..count {
                if offset < 64 && (moved_mask & (1u64 << offset)) != 0 {
                    continue;
                }
                let slot = if offset == 0 {
                    first.clone()
                } else {
                    self.value(format!("add i64 {first}, {offset}"))
                };
                let pointer = self.list_slot(element, head, &slot);
                let previous = self.value(format!("load {elem_ty}, ptr {pointer}"));
                self.drop_value(element, &previous);
            }
        }
        let new_length = self.value(format!("sub i64 {length}, {count}"));
        let fast_list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {head}, 0"
        ));
        let fast_list = self.value(format!(
            "insertvalue %tz.list {fast_list}, i64 {new_length}, 1"
        ));
        let fast_end = self.block.clone();
        self.jump(&done);

        self.begin(&slow);
        let mut cur_head = head.to_owned();
        let mut cur_length = length.to_owned();
        let mut slow_list = String::new();
        for step in 0..count {
            let drop_front = step >= 64 || (moved_mask & (1u64 << step)) == 0;
            slow_list = self.list_pop_front_opt(element, &cur_head, &cur_length, drop_front);
            if step + 1 < count {
                cur_head = self.value(format!("extractvalue %tz.list {slow_list}, 0"));
                cur_length = self.value(format!("extractvalue %tz.list {slow_list}, 1"));
            }
        }
        let slow_end = self.block.clone();
        self.jump(&done);

        self.begin(&done);
        self.value(format!(
            "phi %tz.list [ {fast_list}, %{fast_end} ], [ {slow_list}, %{slow_end} ]"
        ))
    }

    /// PS21 / FP-H03: drops the remaining elements of an owned list on an early exit from the
    /// inner loop of a two-level list traversal (elements after `chunk_first + idx`, plus the
    /// current chunk and all following chunks `(next_chunk, chunk_rest)`).
    pub(super) fn list_drop_remaining(&mut self, state: &ListTwoLevelState) {
        let element = &state.element;
        if !element.needs_drop(&self.module.types()) {
            self.list_free_chunks(&state.outer_chunk);
            return;
        }
        let start = self.value(format!("add i64 {}, {}", state.chunk_first, state.idx));
        let after = self.value(format!("add i64 {start}, 1"));
        let rem_here = self.value(format!("sub i64 {}, {after}", state.chunk_cap));
        let has_here = self.value(format!("icmp ugt i64 {rem_here}, 0"));
        let drop_here = self.label();
        let after_here = self.label();
        self.branch(&has_here, &drop_here, &after_here);
        self.begin(&drop_here);
        self.array_loop(&rem_here, |emitter, offset| {
            let slot = emitter.value(format!("add i64 {after}, {offset}"));
            let pointer = emitter.list_slot(element, &state.outer_chunk, &slot);
            let value = emitter.value(format!("load {}, ptr {pointer}", emitter.ty(element)));
            emitter.drop_value(element, &value);
        });
        self.jump(&after_here);
        self.begin(&after_here);
        self.instruction(format!("call void @tz.free(ptr {})", state.outer_chunk));
        let tail = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {}, 0",
            state.next_chunk
        ));
        let tail = self.value(format!(
            "insertvalue %tz.list {tail}, i64 {}, 1",
            state.chunk_rest
        ));
        self.list_drop(element, &tail);
    }

    /// PS21 / FP-H03: detects when `self.function` is a single-element self-tail list traversal
    /// (`match xs with | [||] -> ... | v :: rest -> ...` or `if List.is_empty (ref xs) then ...
    /// else ... List.tail xs`) that can be lowered into an outer chunk loop + inner contiguous
    /// slice loop.
    pub(super) fn detect_list_two_level<'a>(&self) -> Option<ListTwoLevelPlan<'a>>
    where
        Self: 'a,
    {
        if self.globals.debug.is_some()
            || self.globals.coverage.is_some()
            || self.globals.range_flags == RangeFlags::Audit
            || self.join_sink
            || self.convention.is_some()
            || self.uses_sret()
            || self.borrowed_worker
            || !self.parameters_passed_on().is_empty()
            || !self.may_self_tail_call()
        {
            return None;
        }
        let plan = self.self_tail.as_ref()?;
        if !plan.has_jumps() || plan.has_non_jump_self() {
            return None;
        }
        if matches!(plan.wrap(), Some(crate::self_tail::Wrap::Construct)) {
            return None;
        }
        let types = self.module.types();
        for (index, param) in self.function.parameters.iter().enumerate() {
            if param.mutable || facts::promoted_param(&param.ty, self.module).is_some() {
                return None;
            }
            if plan.passes(index, crate::self_tail::ParamPass::ArrayView) {
                return None;
            }
        }

        // Unwrap an outer empty-binding block if present.
        let mut body: &TypedExpr = &self.function.body;
        while let TypedExprKind::Block { bindings, result } = &body.kind {
            if bindings.is_empty() {
                body = result;
            } else {
                break;
            }
        }
        if Self::expr_contains_return(body) {
            return None;
        }

        // Pattern A: `match xs with | [||] -> empty_body | v :: rest -> cons_body`
        if let TypedExprKind::Match(m) = &body.kind {
            if m.arms.len() != 2
                || m.arms
                    .iter()
                    .any(|arm| arm.guard.is_some() || arm.alternatives.len() != 1)
            {
                return None;
            }
            let (xs_id, owned, derefs) = match &m.value.kind {
                TypedExprKind::Local(id) if matches!(m.value.ty, Type::List(_)) => (*id, true, 0),
                TypedExprKind::Local(id) if matches!(&m.value.ty, Type::Reference(inner, false) if matches!(**inner, Type::List(_))) => {
                    (*id, false, 1)
                }
                TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner)
                    if matches!(m.value.ty, Type::List(_))
                        && matches!(inner.ty, Type::Reference(_, false)) =>
                {
                    let TypedExprKind::Local(id) = inner.kind else {
                        return None;
                    };
                    (id, false, 0)
                }
                _ => return None,
            };
            let list_param = self
                .function
                .parameters
                .iter()
                .position(|p| p.id == xs_id)?;
            if !self.other_params_two_level_ok(list_param, plan, &types) {
                return None;
            }
            let element = match &m.value.ty {
                Type::List(element) => (**element).clone(),
                Type::Reference(inner, false) => {
                    let Type::List(element) = inner.as_ref() else {
                        return None;
                    };
                    (**element).clone()
                }
                _ => return None,
            };
            let (empty_arm, cons_arm) = if Self::is_empty_list_arm(&m.arms[0], m.local.id, derefs)
                && Self::is_nonempty_list_arm(&m.arms[1], m.local.id, derefs, true)
            {
                (&m.arms[0], &m.arms[1])
            } else if Self::is_nonempty_list_arm(&m.arms[0], m.local.id, derefs, false)
                && Self::is_empty_list_arm(&m.arms[1], m.local.id, derefs)
            {
                (&m.arms[1], &m.arms[0])
            } else {
                return None;
            };
            let cons_alt = &cons_arm.alternatives[0];
            let mut head_binding: Option<(&Local, bool)> = None;
            let mut rest_local: Option<usize> = None;
            for (binding, projection) in &cons_alt.bindings {
                if binding.mutable {
                    return None;
                }
                if Self::list_tail_chain(projection, m.local.id, derefs, false) == Some(1) {
                    if rest_local.is_some() {
                        return None;
                    }
                    rest_local = Some(binding.id);
                } else if Self::list_direct_elem_index(projection, m.local.id, derefs) == Some(0) {
                    if head_binding.is_some() {
                        return None;
                    }
                    let is_view = cons_arm.views(binding, &types);
                    head_binding = Some((binding, is_view));
                } else {
                    return None;
                }
            }
            let rest_id = rest_local?;
            // Neither `xs` nor `m.local` nor `rest` may be used in `empty_body`.
            let forbidden_empty = BTreeSet::from([xs_id, m.local.id, rest_id]);
            if Self::expr_mentions_any(&empty_arm.body, &forbidden_empty) {
                return None;
            }
            // In `cons_body`, every jumping self-tail call must pass `rest` (or `ref rest`) at
            // `list_param`, and `xs`/`m.local`/`rest` may appear nowhere else.
            let mut saw_jump = false;
            if !self.verify_cons_body_pattern(
                &cons_arm.body,
                plan,
                list_param,
                owned,
                &forbidden_empty,
                rest_id,
                &mut saw_jump,
            ) || !saw_jump
            {
                return None;
            }
            return Some(ListTwoLevelPlan {
                list_param,
                owned,
                element,
                empty_body: &empty_arm.body,
                cons_body: &cons_arm.body,
                head_binding,
                by_tail_mode: false,
            });
        }

        // Pattern B: `if List.is_empty (ref xs) then empty_body else cons_body` (owned `[|T|]`)
        if let TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &body.kind
        {
            let (xs_id, empty_on_true) = self.match_list_empty_condition(condition)?;
            let list_param = self
                .function
                .parameters
                .iter()
                .position(|p| p.id == xs_id)?;
            let Type::List(element) = &self.function.parameters[list_param].ty else {
                return None;
            };
            let element = (**element).clone();
            if element.needs_drop(&types) {
                return None;
            }
            if !self.other_params_two_level_ok(list_param, plan, &types) {
                return None;
            }
            let (empty_body, cons_body) = if empty_on_true {
                (then_branch.as_ref(), else_branch.as_ref())
            } else {
                (else_branch.as_ref(), then_branch.as_ref())
            };
            let forbidden = BTreeSet::from([xs_id]);
            if Self::expr_mentions_any(empty_body, &forbidden) {
                return None;
            }
            let mut saw_jump = false;
            if !self.verify_cons_body_by_tail(cons_body, plan, list_param, xs_id, &mut saw_jump)
                || !saw_jump
            {
                return None;
            }
            return Some(ListTwoLevelPlan {
                list_param,
                owned: true,
                element,
                empty_body,
                cons_body,
                head_binding: None,
                by_tail_mode: true,
            });
        }

        None
    }

    fn other_params_two_level_ok(
        &self,
        list_param: usize,
        plan: &crate::self_tail::Plan,
        types: &TypeContext<'_>,
    ) -> bool {
        self.function
            .parameters
            .iter()
            .enumerate()
            .all(|(index, param)| {
                index == list_param
                    || !param.ty.carries_loans(types)
                    || plan.param_role(index) == crate::self_tail::ParamRole::Invariant
            })
    }

    fn expr_mentions_any(expr: &TypedExpr, ids: &BTreeSet<usize>) -> bool {
        let mut stack = vec![expr];
        while let Some(cur) = stack.pop() {
            if let TypedExprKind::Local(id) = cur.kind
                && ids.contains(&id)
            {
                return true;
            }
            stack.extend(cur.children());
        }
        false
    }

    fn is_empty_list_arm(
        arm: &crate::check::TypedMatchArm,
        subject_id: usize,
        derefs: usize,
    ) -> bool {
        let alt = &arm.alternatives[0];
        if !alt.bindings.is_empty() || alt.steps.len() != 1 {
            return false;
        }
        let PatternStep::Test(cond) = &alt.steps[0] else {
            return false;
        };
        matches!(
            &cond.kind,
            TypedExprKind::Binary(BinaryOp::Equal, left, right)
                if matches!(&left.kind, TypedExprKind::Length(target)
                    if Self::list_tail_chain(target, subject_id, derefs, true) == Some(0))
                    && matches!(right.kind, TypedExprKind::Int(0))
        )
    }

    fn is_nonempty_list_arm(
        arm: &crate::check::TypedMatchArm,
        subject_id: usize,
        derefs: usize,
        after_empty: bool,
    ) -> bool {
        let alt = &arm.alternatives[0];
        if after_empty && alt.steps.is_empty() {
            return true;
        }
        if alt.steps.len() != 1 {
            return false;
        }
        let PatternStep::Test(cond) = &alt.steps[0] else {
            return false;
        };
        matches!(
            &cond.kind,
            TypedExprKind::Binary(BinaryOp::GreaterEqual, left, right)
                if matches!(&left.kind, TypedExprKind::Length(target)
                    if Self::list_tail_chain(target, subject_id, derefs, true) == Some(0))
                    && matches!(right.kind, TypedExprKind::Int(1))
        )
    }

    fn is_rest_arg(arg: &TypedExpr, owned: bool, rest_id: usize) -> bool {
        if owned {
            matches!(arg.kind, TypedExprKind::Local(id) if id == rest_id)
        } else {
            match &arg.kind {
                TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner) => {
                    matches!(inner.kind, TypedExprKind::Local(id) if id == rest_id)
                }
                _ => false,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_cons_body_pattern(
        &self,
        expr: &TypedExpr,
        plan: &crate::self_tail::Plan,
        list_param: usize,
        owned: bool,
        forbidden: &BTreeSet<usize>,
        rest_id: usize,
        saw_jump: &mut bool,
    ) -> bool {
        let mut stack = vec![expr];
        while let Some(cur) = stack.pop() {
            if plan.is_jump(cur)
                && let Some((args, _)) = crate::self_tail::self_call_args(cur, self.function_id)
            {
                if args.len() != self.function.parameters.len()
                    || !Self::is_rest_arg(args[list_param], owned, rest_id)
                {
                    return false;
                }
                *saw_jump = true;
                for (index, arg) in args.into_iter().enumerate() {
                    if index != list_param {
                        stack.push(arg);
                    }
                }
                continue;
            }
            if let TypedExprKind::Local(id) = cur.kind
                && forbidden.contains(&id)
            {
                return false;
            }
            stack.extend(cur.children());
        }
        true
    }

    fn is_param_place(mut expr: &TypedExpr, param_id: usize) -> bool {
        loop {
            match &expr.kind {
                TypedExprKind::Local(id) => return *id == param_id,
                TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Borrow(inner, false) => expr = inner,
                _ => return false,
            }
        }
    }

    fn is_structural_list_head_fn(&self, func: &CheckedFunction) -> bool {
        if func.parameters.len() != 1 {
            return false;
        }
        let param_id = func.parameters[0].id;
        let is_param_index_zero = |e: &TypedExpr| {
            matches!(
                &e.kind,
                TypedExprKind::Index(target, index)
                    if matches!(index.kind, TypedExprKind::Int(0))
                        && Self::is_param_place(target, param_id)
            )
        };
        let mut cur = &func.body;
        loop {
            match &cur.kind {
                TypedExprKind::Block { bindings, result } => {
                    let all_assert = bindings.iter().all(|(_, init)| {
                        matches!(
                            &init.kind,
                            TypedExprKind::Call(callee, args)
                                if args.len() == 1
                                    && crate::kg::sites::called_builtin(self.module, callee)
                                        == Some(Builtin::Assert)
                        )
                    });
                    if !all_assert {
                        return false;
                    }
                    cur = result;
                }
                _ => return is_param_index_zero(cur),
            }
        }
    }

    fn is_structural_list_empty_fn(func: &CheckedFunction) -> bool {
        if func.parameters.len() != 1 {
            return false;
        }
        let param_id = func.parameters[0].id;
        let mut cur = &func.body;
        while let TypedExprKind::Block { bindings, result } = &cur.kind
            && bindings.is_empty()
        {
            cur = result;
        }
        let TypedExprKind::Binary(BinaryOp::Equal, left, right) = &cur.kind else {
            return false;
        };
        let is_param_len = |e: &TypedExpr| {
            matches!(
                &e.kind,
                TypedExprKind::Length(target) if Self::is_param_place(target, param_id)
            )
        };
        (is_param_len(left) && matches!(right.kind, TypedExprKind::Int(0)))
            || (matches!(left.kind, TypedExprKind::Int(0)) && is_param_len(right))
    }

    pub(super) fn is_list_head_call_on(&self, expr: &TypedExpr, xs_id: usize) -> bool {
        match &expr.kind {
            TypedExprKind::Call(callee, args) if args.len() == 1 => {
                let is_head = matches!(
                    callee.kind,
                    TypedExprKind::Function(FunctionRef::User(id))
                        if self.is_structural_list_head_fn(&self.module.functions[id])
                );
                is_head && Self::is_ref_of_local(&args[0], xs_id)
            }
            TypedExprKind::Index(target, index) => {
                matches!(index.kind, TypedExprKind::Int(0))
                    && (matches!(target.kind, TypedExprKind::Local(id) if id == xs_id)
                        || Self::is_deref_of_local(target, xs_id))
            }
            _ => false,
        }
    }

    fn is_ref_of_local(expr: &TypedExpr, id: usize) -> bool {
        match &expr.kind {
            TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner) => {
                matches!(inner.kind, TypedExprKind::Local(local) if local == id)
            }
            TypedExprKind::Local(local) => *local == id,
            _ => false,
        }
    }

    fn is_deref_of_local(expr: &TypedExpr, id: usize) -> bool {
        matches!(
            &expr.kind,
            TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner)
                if matches!(inner.kind, TypedExprKind::Local(local) if local == id)
        )
    }

    fn match_list_empty_condition(&self, cond: &TypedExpr) -> Option<(usize, bool)> {
        match &cond.kind {
            TypedExprKind::Call(callee, args) if args.len() == 1 => {
                let is_empty = matches!(
                    callee.kind,
                    TypedExprKind::Function(FunctionRef::User(id))
                        if Self::is_structural_list_empty_fn(&self.module.functions[id])
                );
                if !is_empty {
                    return None;
                }
                let id = match &args[0].kind {
                    TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner) => {
                        let TypedExprKind::Local(id) = inner.kind else {
                            return None;
                        };
                        id
                    }
                    _ => return None,
                };
                Some((id, true))
            }
            TypedExprKind::Binary(op, left, right) => {
                let TypedExprKind::Length(target) = &left.kind else {
                    return None;
                };
                let TypedExprKind::Int(0) = right.kind else {
                    return None;
                };
                let id = match &target.kind {
                    TypedExprKind::Local(id) => *id,
                    TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner) => {
                        let TypedExprKind::Local(id) = inner.kind else {
                            return None;
                        };
                        id
                    }
                    _ => return None,
                };
                match op {
                    BinaryOp::Equal => Some((id, true)),
                    BinaryOp::NotEqual | BinaryOp::Greater => Some((id, false)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn is_list_tail_call_on(&self, arg: &TypedExpr, xs_id: usize) -> bool {
        let TypedExprKind::Call(callee, args) = &arg.kind else {
            return false;
        };
        args.len() == 1
            && self.resolve_scan_builtin(callee) == Some(Builtin::ListTail)
            && matches!(args[0].kind, TypedExprKind::Local(id) if id == xs_id)
    }

    fn verify_cons_body_by_tail(
        &self,
        expr: &TypedExpr,
        plan: &crate::self_tail::Plan,
        list_param: usize,
        xs_id: usize,
        saw_jump: &mut bool,
    ) -> bool {
        let mut stack = vec![expr];
        while let Some(cur) = stack.pop() {
            if plan.is_jump(cur)
                && let Some((args, _)) = crate::self_tail::self_call_args(cur, self.function_id)
            {
                if args.len() != self.function.parameters.len()
                    || !self.is_list_tail_call_on(args[list_param], xs_id)
                {
                    return false;
                }
                *saw_jump = true;
                for (index, arg) in args.into_iter().enumerate() {
                    if index != list_param {
                        stack.push(arg);
                    }
                }
                continue;
            }
            if self.is_list_head_call_on(cur, xs_id) {
                continue;
            }
            if let TypedExprKind::Local(id) = cur.kind
                && id == xs_id
            {
                return false;
            }
            stack.extend(cur.children());
        }
        true
    }

    /// PS21 / FP-H03: emits the outer-chunk + inner-contiguous-slice loop body for a
    /// `ListTwoLevelPlan`.
    pub(super) fn emit_list_two_level_body(&mut self, plan: ListTwoLevelPlan<'_>) {
        let self_tail_plan = self
            .self_tail
            .as_ref()
            .expect("two-level list loop requires self_tail plan")
            .clone();
        let list_param = plan.list_param;
        let list_local_id = self.function.parameters[list_param].id;
        let carried_indices: Vec<usize> = (0..self.function.parameters.len())
            .filter(|&i| {
                i != list_param
                    && self_tail_plan.param_role(i) == crate::self_tail::ParamRole::Carried
            })
            .collect();

        // Bind invariant parameters once in `entry:` (and place owned invariant parameters in the
        // outermost scope so they are dropped on exits but preserved across loop iterations).
        for (index, parameter) in self.function.parameters.iter().enumerate() {
            if index == list_param || carried_indices.contains(&index) {
                continue;
            }
            let arg = format!("%arg{index}");
            self.bind_local(parameter, &arg);
        }

        let (init_head, init_len) = if plan.owned {
            let head = self.value(format!("extractvalue %tz.list %arg{list_param}, 0"));
            let len = self.value(format!("extractvalue %tz.list %arg{list_param}, 1"));
            (head, len)
        } else {
            let desc = self.value(format!("load %tz.list, ptr %arg{list_param}"));
            let head = self.value(format!("extractvalue %tz.list {desc}, 0"));
            let len = self.value(format!("extractvalue %tz.list {desc}, 1"));
            (head, len)
        };

        let outer_loop = "loop".to_owned();
        let empty_arm = self.label();
        let chunk_prep = self.label();
        let inner_loop = self.label();
        let inner_latch = self.label();
        let chunk_done = self.label();

        let outer_chunk = self.fresh();
        let outer_len = self.fresh();
        let next_chunk = self.fresh();
        let chunk_rest = self.fresh();
        let idx = self.fresh();
        let idx_next = self.fresh();

        let outer_phis: Vec<String> = carried_indices.iter().map(|_| self.fresh()).collect();
        let inner_phis: Vec<String> = carried_indices.iter().map(|_| self.fresh()).collect();
        let latch_next: Vec<String> = carried_indices.iter().map(|_| self.fresh()).collect();

        let entry_block = self.block.clone();
        self.jump(&outer_loop);

        self.begin(&outer_loop);
        self.instruction(format!(
            "{outer_chunk} = phi ptr [ {init_head}, %{entry_block} ], [ {next_chunk}, %{chunk_done} ]"
        ));
        self.instruction(format!(
            "{outer_len} = phi i64 [ {init_len}, %{entry_block} ], [ {chunk_rest}, %{chunk_done} ]"
        ));
        for (slot, &param_idx) in carried_indices.iter().enumerate() {
            let ty = self.ty(&self.function.parameters[param_idx].ty);
            self.instruction(format!(
                "{} = phi {ty} [ %arg{param_idx}, %{entry_block} ], [ {}, %{chunk_done} ]",
                outer_phis[slot], latch_next[slot]
            ));
        }
        let nonempty = self.value(format!("icmp ne i64 {outer_len}, 0"));
        self.branch(&nonempty, &chunk_prep, &empty_arm);

        // Empty arm: bind carried parameters to outer phis and emit `empty_body`.
        self.begin(&empty_arm);
        let saved_locals = self.locals.clone();
        let saved_ssa = self.ssa_locals.clone();
        let saved_borrowed = self.borrowed_locals.clone();
        self.scopes.push(Vec::new());
        for (slot, &param_idx) in carried_indices.iter().enumerate() {
            let param = &self.function.parameters[param_idx];
            self.bind_local(param, &outer_phis[slot]);
        }
        self.tail(plan.empty_body);
        self.scopes.pop();
        self.locals = saved_locals.clone();
        self.ssa_locals = saved_ssa.clone();
        self.borrowed_locals = saved_borrowed.clone();

        // Outer chunk preparation.
        self.begin(&chunk_prep);
        self.instruction(format!("{next_chunk} = load ptr, ptr {outer_chunk}"));
        let rest_ptr = self.list_field(&plan.element, &outer_chunk, 1);
        self.instruction(format!("{chunk_rest} = load i64, ptr {rest_ptr}"));
        let chunk_cap = self.list_load_field(&plan.element, &outer_chunk, 2);
        let chunk_live = self.value(format!("sub i64 {outer_len}, {chunk_rest}"));
        let chunk_first = self.value(format!("sub i64 {chunk_cap}, {chunk_live}"));
        let chunk_base = self.list_slot(&plan.element, &outer_chunk, &chunk_first);
        self.jump(&inner_loop);

        // Inner contiguous slice loop.
        self.begin(&inner_loop);
        self.instruction(format!(
            "{idx} = phi i64 [ 0, %{chunk_prep} ], [ {idx_next}, %{inner_latch} ]"
        ));
        for (slot, &param_idx) in carried_indices.iter().enumerate() {
            let ty = self.ty(&self.function.parameters[param_idx].ty);
            self.instruction(format!(
                "{} = phi {ty} [ {}, %{chunk_prep} ], [ {}, %{inner_latch} ]",
                inner_phis[slot], outer_phis[slot], latch_next[slot]
            ));
        }
        let elem_ptr = self.value(format!(
            "getelementptr inbounds {}, ptr {chunk_base}, i64 {idx}",
            self.ty(&plan.element)
        ));

        let inner_scope_base = self.scopes.len();
        self.scopes.push(Vec::new());
        for (slot, &param_idx) in carried_indices.iter().enumerate() {
            let param = &self.function.parameters[param_idx];
            self.bind_local(param, &inner_phis[slot]);
        }
        if let Some((head_local, is_view)) = plan.head_binding {
            let types = self.module.types();
            let needs_drop = plan.element.needs_drop(&types);
            if (plan.owned && needs_drop && !is_view)
                || (!needs_drop && self.holds_value(head_local))
            {
                let loaded = self.value(format!("load {}, ptr {elem_ptr}", self.ty(&plan.element)));
                self.bind_local(head_local, &loaded);
            } else {
                self.borrowed_locals.insert(head_local.id);
                self.bind_storage(head_local.id, elem_ptr.clone());
            }
        }

        self.two_level_list = Some(ListTwoLevelState {
            list_param,
            list_local_id,
            owned: plan.owned,
            element: plan.element.clone(),
            outer_chunk: outer_chunk.clone(),
            next_chunk: next_chunk.clone(),
            chunk_rest: chunk_rest.clone(),
            chunk_cap: chunk_cap.clone(),
            chunk_first: chunk_first.clone(),
            idx: idx.clone(),
            elem_ptr: elem_ptr.clone(),
            inner_latch: inner_latch.clone(),
            inner_scope_base,
            by_tail_mode: plan.by_tail_mode,
            carried_indices: carried_indices.clone(),
            inner_back_edges: Vec::new(),
        });
        self.tail(plan.cons_body);
        let state = self.two_level_list.take().expect("two-level state");
        self.scopes.pop();
        self.locals = saved_locals;
        self.ssa_locals = saved_ssa;
        self.borrowed_locals = saved_borrowed;

        // Inner latch: collect updated carried values and increment `idx`.
        self.begin(&inner_latch);
        for (slot, &param_idx) in carried_indices.iter().enumerate() {
            let ty = self.ty(&self.function.parameters[param_idx].ty);
            let incoming = state
                .inner_back_edges
                .iter()
                .map(|(block, values)| format!("[ {}, %{block} ]", values[slot]))
                .collect::<Vec<_>>()
                .join(", ");
            self.instruction(format!("{} = phi {ty} {incoming}", latch_next[slot]));
        }
        self.instruction(format!("{idx_next} = add nuw i64 {idx}, 1"));
        let more = self.value(format!("icmp ult i64 {idx_next}, {chunk_live}"));
        self.branch(&more, &inner_loop, &chunk_done);

        // Chunk epilogue: free finished owned chunk ONCE per chunk and advance to next chunk.
        self.begin(&chunk_done);
        if plan.owned {
            self.instruction(format!("call void @tz.free(ptr {outer_chunk})"));
        }
        self.jump(&outer_loop);
    }

    /// PS22 / FP-E15: single-chunk fast path for extracting the addresses of the first `count >= 2`
    /// elements (and optionally the tail view descriptor at depth `count`) of `(head, length)`,
    /// where `length >= count`. When `live >= count`, computes all `count` element addresses
    /// directly in `head` (and computes the tail chunk branchlessly via `select`), avoiding
    /// per-element `list_locate` and `list_skip` loops.
    pub(super) fn list_cons_head_pointers(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        count: usize,
        need_tail_view: bool,
    ) -> (Vec<String>, Option<String>) {
        debug_assert!(count >= 2);
        let rest = self.list_load_field(element, head, 1);
        let live = self.value(format!("sub i64 {length}, {rest}"));
        let same_chunk = self.value(format!("icmp uge i64 {live}, {count}"));
        let fast = self.label();
        let slow = self.label();
        let done = self.label();
        self.branch(&same_chunk, &fast, &slow);

        self.begin(&fast);
        let capacity = self.list_load_field(element, head, 2);
        let first = self.value(format!("sub i64 {capacity}, {live}"));
        let mut fast_ptrs = Vec::with_capacity(count);
        for offset in 0..count {
            let slot = if offset == 0 {
                first.clone()
            } else {
                self.value(format!("add i64 {first}, {offset}"))
            };
            fast_ptrs.push(self.list_slot(element, head, &slot));
        }
        let fast_tail = need_tail_view.then(|| {
            let remaining = self.value(format!("sub i64 {length}, {count}"));
            let exhausted = self.value(format!("icmp eq i64 {live}, {count}"));
            let next = self.value(format!("load ptr, ptr {head}"));
            let tail_head = self.value(format!("select i1 {exhausted}, ptr {next}, ptr {head}"));
            let list = self.value(format!(
                "insertvalue %tz.list zeroinitializer, ptr {tail_head}, 0"
            ));
            self.value(format!("insertvalue %tz.list {list}, i64 {remaining}, 1"))
        });
        let fast_end = self.block.clone();
        self.jump(&done);

        self.begin(&slow);
        let mut slow_ptrs = Vec::with_capacity(count);
        for offset in 0..count {
            let idx = offset.to_string();
            slow_ptrs.push(self.list_locate(element, head, length, &idx));
        }
        let slow_tail = need_tail_view.then(|| self.list_skip(element, head, length, count));
        let slow_end = self.block.clone();
        self.jump(&done);

        self.begin(&done);
        let mut ptrs = Vec::with_capacity(count);
        for (fast_ptr, slow_ptr) in fast_ptrs.into_iter().zip(slow_ptrs) {
            ptrs.push(self.value(format!(
                "phi ptr [ {fast_ptr}, %{fast_end} ], [ {slow_ptr}, %{slow_end} ]"
            )));
        }
        let tail = fast_tail.zip(slow_tail).map(|(fast_t, slow_t)| {
            self.value(format!(
                "phi %tz.list [ {fast_t}, %{fast_end} ], [ {slow_t}, %{slow_end} ]"
            ))
        });
        (ptrs, tail)
    }

    /// Drops every element of the list `value` in order and frees its chunks: an outer loop over
    /// the chunks and an inner one over their live slots. A chunk's link is read before it is
    /// freed.
    pub(super) fn list_drop(&mut self, element: &Type, value: &str) {
        let head = self.value(format!("extractvalue %tz.list {value}, 0"));
        if !element.needs_drop(&self.module.types()) {
            return self.list_free_chunks(&head);
        }
        let length = self.value(format!("extractvalue %tz.list {value}, 1"));
        let entry = self.block.clone();
        let condition = self.label();
        let release = self.label();
        let latch = self.label();
        let exit = self.label();
        let chunk = self.fresh();
        let next_chunk = self.fresh();
        let remaining = self.fresh();
        let rest = self.fresh();
        self.jump(&condition);
        self.begin(&condition);
        self.instruction(format!(
            "{chunk} = phi ptr [ {head}, %{entry} ], [ {next_chunk}, %{latch} ]"
        ));
        self.instruction(format!(
            "{remaining} = phi i64 [ {length}, %{entry} ], [ {rest}, %{latch} ]"
        ));
        let present = self.value(format!("icmp ne ptr {chunk}, null"));
        self.branch(&present, &release, &exit);
        self.begin(&release);
        self.instruction(format!("{next_chunk} = load ptr, ptr {chunk}"));
        let pointer = self.list_field(element, &chunk, 1);
        self.instruction(format!("{rest} = load i64, ptr {pointer}"));
        let capacity = self.list_load_field(element, &chunk, 2);
        let live = self.value(format!("sub i64 {remaining}, {rest}"));
        let first = self.value(format!("sub i64 {capacity}, {live}"));
        self.array_loop(&live, |emitter, index| {
            let slot = emitter.value(format!("add i64 {first}, {index}"));
            let pointer = emitter.list_slot(element, &chunk, &slot);
            let value = emitter.value(format!("load {}, ptr {pointer}", emitter.ty(element)));
            emitter.drop_value(element, &value);
        });
        self.instruction(format!("call void @tz.free(ptr {chunk})"));
        self.jump(&latch);
        self.begin(&latch);
        self.jump(&condition);
        self.begin(&exit);
    }

    /// Frees the chunks of a list whose elements own nothing. The first chunk is freed before the
    /// loop over the others: LLVM then reads its link from the stores that made it, and the loop
    /// and the allocation of a list that one function builds and drops go away. A loop that tests
    /// the chunk before it frees it cannot be peeled that way.
    fn list_free_chunks(&mut self, head: &str) {
        let first = self.label();
        let more = self.label();
        let exit = self.label();
        let chunk = self.fresh();
        let following = self.fresh();
        let present = self.value(format!("icmp ne ptr {head}, null"));
        self.branch(&present, &first, &exit);
        self.begin(&first);
        let next = self.value(format!("load ptr, ptr {head}"));
        self.instruction(format!("call void @tz.free(ptr {head})"));
        let continues = self.value(format!("icmp ne ptr {next}, null"));
        self.branch(&continues, &more, &exit);
        self.begin(&more);
        self.instruction(format!(
            "{chunk} = phi ptr [ {next}, %{first} ], [ {following}, %{more} ]"
        ));
        self.instruction(format!("{following} = load ptr, ptr {chunk}"));
        self.instruction(format!("call void @tz.free(ptr {chunk})"));
        let again = self.value(format!("icmp ne ptr {following}, null"));
        self.branch(&again, &more, &exit);
        self.begin(&exit);
    }

    /// Copies every element of `(source, length)` into `builder` starting at slot `base_offset`,
    /// cloning when `element.needs_drop` and moving chunks via `llvm.memcpy` otherwise.
    fn list_copy_into_builder_at(
        &mut self,
        element: &Type,
        builder: &ListBuilder,
        source: &str,
        length: &str,
        base_offset: &str,
    ) {
        let is_zero = base_offset == "0";
        if element.needs_drop(&self.module.types()) {
            self.list_loop(element, source, length, |emitter, pointer, index| {
                let value = emitter.value(format!("load {}, ptr {pointer}", emitter.ty(element)));
                let copy = emitter.clone_value(element, &value);
                let dest = if is_zero {
                    index.to_owned()
                } else {
                    emitter.value(format!("add i64 {base_offset}, {index}"))
                };
                emitter.list_append(element, builder, &dest, &copy);
            });
        } else {
            self.list_runs(
                element,
                source,
                length,
                |emitter, base, run, position, _| {
                    let dest = if is_zero {
                        position.to_owned()
                    } else {
                        emitter.value(format!("add i64 {base_offset}, {position}"))
                    };
                    let target = emitter.list_slot(element, &builder.chunk, &dest);
                    emitter.list_copy_slots(element, &target, base, run);
                },
            );
        }
    }

    fn list_clone_parts(&mut self, element: &Type, source: &str, length: &str) -> String {
        let builder = self.list_builder(element, length);
        self.list_copy_into_builder_at(element, &builder, source, length, "0");
        self.list_finish(element, &builder, length)
    }

    /// A new list whose elements are the clones of those of the list `value`, in one chunk. The
    /// slots of elements that own nothing are copied as bytes, a chunk at a time.
    pub(super) fn list_clone(&mut self, element: &Type, value: &str) -> String {
        let source = self.value(format!("extractvalue %tz.list {value}, 0"));
        let length = self.value(format!("extractvalue %tz.list {value}, 1"));
        self.list_clone_parts(element, &source, &length)
    }

    /// PS13 (FP-H10): borrowed `List.skip` — traps on `count > length`, clamps negative `count` to
    /// 0, skips whole chunk headers without copying, and copies the remaining tail once into a
    /// fresh single chunk (1 alloc; 0 allocs if empty). Never aliases borrowed chunks.
    pub(super) fn list_skip_copy(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        count: &str,
    ) -> String {
        let valid = self.value(format!("icmp sle i64 {count}, {length}"));
        self.guard(&valid, TrapKind::BoundsCheck);
        let neg = self.value(format!("icmp slt i64 {count}, 0"));
        let skip = self.value(format!("select i1 {neg}, i64 0, i64 {count}"));
        let remaining = self.value(format!("sub i64 {length}, {skip}"));
        let entry = self.block.clone();
        let find_chunk = self.label();
        let next_step = self.label();
        let clone_tail = self.label();
        let done = self.label();
        let chunk = self.fresh();
        let next_chunk = self.fresh();

        let empty = self.value(format!("icmp eq i64 {remaining}, 0"));
        self.branch(&empty, &done, &find_chunk);

        self.begin(&find_chunk);
        self.instruction(format!(
            "{chunk} = phi ptr [ {head}, %{entry} ], [ {next_chunk}, %{next_step} ]"
        ));
        let rest = self.list_load_field(element, &chunk, 1);
        let starts_here = self.value(format!("icmp ugt i64 {remaining}, {rest}"));
        self.branch(&starts_here, &clone_tail, &next_step);

        self.begin(&next_step);
        self.instruction(format!("{next_chunk} = load ptr, ptr {chunk}"));
        self.jump(&find_chunk);

        self.begin(&clone_tail);
        let copied = self.list_clone_parts(element, &chunk, &remaining);
        let clone_end = self.block.clone();
        self.jump(&done);

        self.begin(&done);
        self.value(format!(
            "phi %tz.list [ zeroinitializer, %{entry} ], [ {copied}, %{clone_end} ]"
        ))
    }

    /// PS13 (FP-H10): last-use owned `List.skip` — frees completely skipped prefix chunks, drops
    /// skipped elements in the boundary chunk if `element.needs_drop`, and returns `(chunk, rem)`
    /// with 0 allocations and 0 element clones.
    pub(super) fn list_skip_owned(
        &mut self,
        element: &Type,
        head: &str,
        length: &str,
        count: &str,
    ) -> String {
        let valid = self.value(format!("icmp sle i64 {count}, {length}"));
        self.guard(&valid, TrapKind::BoundsCheck);
        let neg = self.value(format!("icmp slt i64 {count}, 0"));
        let skip = self.value(format!("select i1 {neg}, i64 0, i64 {count}"));
        let remaining = self.value(format!("sub i64 {length}, {skip}"));

        let zero_skip = self.label();
        let walk_init = self.label();
        let skip_loop = self.label();
        let free_chunk = self.label();
        let free_latch = self.label();
        let partial_chunk = self.label();
        let all_skipped = self.label();
        let done = self.label();

        let is_zero = self.value(format!("icmp eq i64 {skip}, 0"));
        self.branch(&is_zero, &zero_skip, &walk_init);

        self.begin(&zero_skip);
        let untouched = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {head}, 0"
        ));
        let untouched = self.value(format!("insertvalue %tz.list {untouched}, i64 {length}, 1"));
        self.jump(&done);

        self.begin(&walk_init);
        self.jump(&skip_loop);

        let cur = self.fresh();
        let next_c = self.fresh();
        let cur_len = self.fresh();
        let cur_rest = self.fresh();
        self.begin(&skip_loop);
        self.instruction(format!(
            "{cur} = phi ptr [ {head}, %{walk_init} ], [ {next_c}, %{free_latch} ]"
        ));
        self.instruction(format!(
            "{cur_len} = phi i64 [ {length}, %{walk_init} ], [ {cur_rest}, %{free_latch} ]"
        ));
        let rest_ptr = self.list_field(element, &cur, 1);
        self.instruction(format!("{cur_rest} = load i64, ptr {rest_ptr}"));
        let cur_cap = self.list_load_field(element, &cur, 2);
        let cur_live = self.value(format!("sub i64 {cur_len}, {cur_rest}"));
        let whole_chunk = self.value(format!("icmp ule i64 {remaining}, {cur_rest}"));
        self.branch(&whole_chunk, &free_chunk, &partial_chunk);

        self.begin(&free_chunk);
        if element.needs_drop(&self.module.types()) {
            let first = self.value(format!("sub i64 {cur_cap}, {cur_live}"));
            self.array_loop(&cur_live, |emitter, idx| {
                let slot = emitter.value(format!("add i64 {first}, {idx}"));
                let ptr = emitter.list_slot(element, &cur, &slot);
                let val = emitter.value(format!("load {}, ptr {ptr}", emitter.ty(element)));
                emitter.drop_value(element, &val);
            });
        }
        self.instruction(format!("{next_c} = load ptr, ptr {cur}"));
        self.instruction(format!("call void @tz.free(ptr {cur})"));
        let more = self.value(format!("icmp ne ptr {next_c}, null"));
        self.branch(&more, &free_latch, &all_skipped);

        self.begin(&free_latch);
        self.jump(&skip_loop);

        self.begin(&partial_chunk);
        if element.needs_drop(&self.module.types()) {
            let new_live = self.value(format!("sub i64 {remaining}, {cur_rest}"));
            let drop_count = self.value(format!("sub i64 {cur_live}, {new_live}"));
            let old_first = self.value(format!("sub i64 {cur_cap}, {cur_live}"));
            self.array_loop(&drop_count, |emitter, idx| {
                let slot = emitter.value(format!("add i64 {old_first}, {idx}"));
                let ptr = emitter.list_slot(element, &cur, &slot);
                let val = emitter.value(format!("load {}, ptr {ptr}", emitter.ty(element)));
                emitter.drop_value(element, &val);
            });
        }
        let partial_list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {cur}, 0"
        ));
        let partial_list = self.value(format!(
            "insertvalue %tz.list {partial_list}, i64 {remaining}, 1"
        ));
        let partial_end = self.block.clone();
        self.jump(&done);

        self.begin(&all_skipped);
        self.jump(&done);

        self.begin(&done);
        self.value(format!(
            "phi %tz.list [ {untouched}, %{zero_skip} ], [ {partial_list}, %{partial_end} ], [ zeroinitializer, %{all_skipped} ]"
        ))
    }

    fn resolve_list_skip_builtin<'a>(
        module: &'a CheckedModule,
        mut callee: &'a TypedExpr,
    ) -> Option<(&'a BuiltinInstance, Option<usize>)> {
        fn forwards_param(mut expr: &TypedExpr, param: &Local) -> bool {
            if expr.ty != param.ty {
                return false;
            }
            loop {
                match &expr.kind {
                    TypedExprKind::Local(id) => return *id == param.id,
                    TypedExprKind::Borrow(inner, _)
                    | TypedExprKind::BorrowOperand(inner)
                    | TypedExprKind::Dereference(inner)
                    | TypedExprKind::ReferenceOperand(inner) => expr = inner,
                    _ => return false,
                }
            }
        }
        let mut visited = BTreeSet::new();
        let mut outer_wrapper: Option<usize> = None;
        loop {
            match &callee.kind {
                TypedExprKind::Function(FunctionRef::Builtin(instance))
                    if instance.builtin == Builtin::ListSkipCopy =>
                {
                    return Some((instance, outer_wrapper));
                }
                TypedExprKind::Function(FunctionRef::User(id)) => {
                    if !visited.insert(*id) {
                        return None;
                    }
                    let function = module.functions.get(*id)?;
                    if function.parameters.len() != 2
                        || !function.contracts.is_empty()
                        || function.origin.module != ModuleOrigin::Std
                    {
                        return None;
                    }
                    let TypedExprKind::Call(inner_callee, args) = &function.body.kind else {
                        return None;
                    };
                    if args.len() != 2
                        || !forwards_param(&args[0], &function.parameters[0])
                        || !forwards_param(&args[1], &function.parameters[1])
                    {
                        return None;
                    }
                    if outer_wrapper.is_none() {
                        outer_wrapper = Some(*id);
                    }
                    callee = inner_callee;
                }
                _ => return None,
            }
        }
    }

    fn list_skip_borrow_inner(expr: &TypedExpr) -> Option<&TypedExpr> {
        match &expr.kind {
            TypedExprKind::BorrowOperand(inner) | TypedExprKind::Borrow(inner, false)
                if matches!(inner.ty, Type::List(_)) =>
            {
                Some(inner.as_ref())
            }
            _ => None,
        }
    }

    fn expr_has_early_return(expr: &TypedExpr) -> bool {
        if matches!(expr.kind, TypedExprKind::Return(_)) {
            return true;
        }
        if matches!(expr.kind, TypedExprKind::Lambda(_)) {
            return false;
        }
        expr.children().into_iter().any(Self::expr_has_early_return)
    }

    fn can_steal_list_for_skip(&self, list: &TypedExpr, count: &TypedExpr) -> bool {
        let Some(inner) = Self::list_skip_borrow_inner(list) else {
            return false;
        };
        if let TypedExprKind::Local(id) = inner.kind {
            if self.borrowed_locals.contains(&id)
                || self.readonly_byval_locals.contains(&id)
                || self.borrowed_field_paths.contains_key(&id)
                || self.ssa_locals.contains_key(&id)
                || call_specialization::mentions_local(count, id)
                || !self.last_uses.borrows_last_at(inner.span, id)
            {
                return false;
            }
            let Some(slot) = self.locals.get(&id) else {
                return false;
            };
            !self.unowned_slots.contains(slot) && !self.frame_slots.contains_key(slot)
        } else {
            !self.is_place(inner)
        }
    }

    /// PS13 (FP-H10): intercepts `List.skip count list` / `list |> List.skip count` when `list` is
    /// a last-use owned local or owned rvalue temporary, lowering to `list_skip_owned` (0 allocs,
    /// 0 clones) while keeping borrowed calls on `list_skip_copy` (1 single-chunk copy, 0 aliasing).
    pub(super) fn try_emit_list_skip_call(
        &mut self,
        callee: &TypedExpr,
        arguments: &[TypedExpr],
    ) -> Option<String> {
        let (instance, wrapper_id, count_expr, list_expr, is_pipe) = match arguments {
            [count, list] => {
                let (instance, wrapper_id) = Self::resolve_list_skip_builtin(self.module, callee)?;
                (instance, wrapper_id, count, list, false)
            }
            [list] => {
                let TypedExprKind::Call(inner_callee, partial) = &callee.kind else {
                    return None;
                };
                let [count] = partial.as_slice() else {
                    return None;
                };
                let (instance, wrapper_id) =
                    Self::resolve_list_skip_builtin(self.module, inner_callee)?;
                (instance, wrapper_id, count, list, true)
            }
            _ => return None,
        };
        if !self.can_steal_list_for_skip(list_expr, count_expr) {
            return None;
        }
        if is_pipe && Self::expr_has_early_return(count_expr) {
            return None;
        }
        let inner = Self::list_skip_borrow_inner(list_expr)?;
        let element = instance.types[0].clone();

        let (count_val, list_val, stolen) = if is_pipe {
            let (list_val, stolen) = self.take_stealable_list(inner);
            let count_val = self.expression(count_expr);
            (count_val, list_val, stolen)
        } else {
            let count_val = self.expression(count_expr);
            let (list_val, stolen) = self.take_stealable_list(inner);
            (count_val, list_val, stolen)
        };
        let head = self.value(format!("extractvalue %tz.list {list_val}, 0"));
        let length = self.value(format!("extractvalue %tz.list {list_val}, 1"));
        let result = if stolen {
            self.list_skip_owned(&element, &head, &length, &count_val)
        } else {
            self.list_skip_copy(&element, &head, &length, &count_val)
        };
        if let Some(id) = wrapper_id {
            self.cover_call(id);
        }
        Some(result)
    }

    fn take_stealable_list(&mut self, inner: &TypedExpr) -> (String, bool) {
        if let TypedExprKind::Local(id) = inner.kind {
            let slot = self.locals[&id].clone();
            let loaded = self.value(format!("load %tz.list, ptr {slot}"));
            self.instruction(format!("store %tz.list zeroinitializer, ptr {slot}"));
            self.make_dynamic(id);
            if self.try_targets.is_empty() {
                self.moved_slots.insert(slot);
            }
            return (loaded, true);
        }
        let evaluated = self.expression(inner);
        let unowned = self.is_unowned_ssa(&inner.ty, &evaluated);
        self.forget_temporary(&evaluated);
        (evaluated, !unowned)
    }

    /// PS13 (FP-H07): `List.__append` — pre-sums both lengths and copies chunks directly into one
    /// single-chunk list (0 allocs if both empty).
    pub(super) fn list_append_lists(
        &mut self,
        element: &Type,
        left_head: &str,
        left_len: &str,
        right_head: &str,
        right_len: &str,
    ) -> String {
        let available = self.value(format!("sub i64 9223372036854775807, {left_len}"));
        let valid = self.value(format!("icmp ule i64 {right_len}, {available}"));
        self.guard(&valid, TrapKind::AllocationSize);
        let total = self.value(format!("add i64 {left_len}, {right_len}"));
        let builder = self.list_builder(element, &total);
        self.list_copy_into_builder_at(element, &builder, left_head, left_len, "0");
        self.list_copy_into_builder_at(element, &builder, right_head, right_len, left_len);
        self.list_finish(element, &builder, &total)
    }

    /// PS13 (FP-H07): `List.__concat` — pre-sums all inner list lengths and copies chunks directly
    /// into one single-chunk list (0 allocs if total length is 0).
    pub(super) fn list_concat_lists(
        &mut self,
        element: &Type,
        outer_head: &str,
        outer_len: &str,
    ) -> String {
        let inner_list_ty = Type::List(Box::new(element.clone()));
        let total_slot = self.spill(&Type::I64, "0");
        self.list_each(&inner_list_ty, outer_head, outer_len, |emitter, ptr| {
            let inner = emitter.value(format!("load %tz.list, ptr {ptr}"));
            let len = emitter.value(format!("extractvalue %tz.list {inner}, 1"));
            let before = emitter.value(format!("load i64, ptr {total_slot}"));
            let available = emitter.value(format!("sub i64 9223372036854775807, {before}"));
            let valid = emitter.value(format!("icmp ule i64 {len}, {available}"));
            emitter.guard(&valid, TrapKind::AllocationSize);
            let after = emitter.value(format!("add i64 {before}, {len}"));
            emitter.instruction(format!("store i64 {after}, ptr {total_slot}"));
        });
        let total = self.value(format!("load i64, ptr {total_slot}"));
        let builder = self.list_builder(element, &total);
        let offset_slot = self.spill(&Type::I64, "0");
        self.list_each(&inner_list_ty, outer_head, outer_len, |emitter, ptr| {
            let inner = emitter.value(format!("load %tz.list, ptr {ptr}"));
            let head = emitter.value(format!("extractvalue %tz.list {inner}, 0"));
            let len = emitter.value(format!("extractvalue %tz.list {inner}, 1"));
            let start = emitter.value(format!("load i64, ptr {offset_slot}"));
            emitter.list_copy_into_builder_at(element, &builder, &head, &len, &start);
            let next = emitter.value(format!("add i64 {start}, {len}"));
            emitter.instruction(format!("store i64 {next}, ptr {offset_slot}"));
        });
        self.list_finish(element, &builder, &total)
    }

    /// Copies the elements of the list `(head, length)` as bytes, a chunk at a time, into the
    /// array storage `data`: `List.to_array` of elements that own nothing.
    pub(super) fn list_copy_out(&mut self, element: &Type, head: &str, length: &str, data: &str) {
        self.list_runs(element, head, length, |emitter, base, run, position, _| {
            let target = emitter.element_pointer(element, data, position);
            emitter.list_copy_slots(element, &target, base, run);
        });
    }

    /// Copies `count` elements at `source` as bytes into the first slots of the only chunk of
    /// `builder`: `Array.to_list` of elements that own nothing. The count may be zero, and the
    /// builder has no chunk then.
    pub(super) fn list_copy_in(
        &mut self,
        element: &Type,
        builder: &ListBuilder,
        source: &str,
        count: &str,
    ) {
        let copy = self.label();
        let done = self.label();
        let nonempty = self.value(format!("icmp ne i64 {count}, 0"));
        self.branch(&nonempty, &copy, &done);
        self.begin(&copy);
        let target = self.list_slot(element, &builder.chunk, "0");
        self.list_copy_slots(element, &target, source, count);
        self.jump(&done);
        self.begin(&done);
    }

    /// Copies `count` slots of `element` from `source` to `target` as bytes. The two do not
    /// overlap, and the allocation of the bigger of them succeeded, so the byte count fits the
    /// pointer width of a 32-bit target.
    fn list_copy_slots(&mut self, element: &Type, target: &str, source: &str, count: &str) {
        let ty = self.ty(element);
        let bytes = self.value(format!(
            "mul i64 {count}, ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64)"
        ));
        let (width, bytes) = if self.globals.wasm && !self.globals.memory64 {
            ("i32", self.value(format!("trunc i64 {bytes} to i32")))
        } else {
            ("i64", bytes)
        };
        self.intrinsics.insert(format!(
            "declare void @llvm.memcpy.p0.p0.{width}(ptr noalias writeonly, ptr noalias readonly, {width}, i1 immarg)"
        ));
        self.instruction(format!(
            "call void @llvm.memcpy.p0.p0.{width}(ptr {target}, ptr {source}, {width} {bytes}, i1 false)"
        ));
    }

    /// Reserves in the entry block the storage of a list literal of `count` elements, which
    /// outlives the expression, and returns the address that the list value holds. The literal is
    /// one full chunk, whose header is written here, after its lifetime has started.
    pub(super) fn list_stack_storage(&mut self, element: &Type, count: usize) -> String {
        let storage = self.fresh();
        self.allocas.push(format!(
            "{storage} = alloca {{ ptr, i64, i64, [{count} x {}] }}, align 16",
            self.ty(element)
        ));
        let bytes = self.list_stack_bytes(element, count);
        self.lifetime(true, &storage, bytes);
        self.list_write_header(element, &storage, "null", "0", &count.to_string());
        storage
    }

    /// The size of the stack storage of a list literal: the header, then the slots from the
    /// offset that their alignment gives (see `slots_bytes`).
    pub(super) fn list_stack_bytes(&self, element: &Type, count: usize) -> Option<usize> {
        self.slots_bytes((LIST_HEADER_BYTES, 8), element, count)
    }

    /// The address of element `index` of the stack storage of a list literal.
    pub(super) fn list_stack_slot(
        &mut self,
        element: &Type,
        storage: &str,
        index: usize,
    ) -> String {
        self.list_slot(element, storage, &index.to_string())
    }

    /// Stores `value` as element `index` of the stack storage of a list literal.
    pub(super) fn list_stack_store(
        &mut self,
        element: &Type,
        storage: &str,
        index: usize,
        value: &str,
    ) {
        let pointer = self.list_stack_slot(element, storage, index);
        self.instruction(format!("store {} {value}, ptr {pointer}", self.ty(element)));
    }

    /// The list value of the stack storage of a list literal of `count` elements.
    pub(super) fn list_stack_descriptor(&mut self, storage: &str, count: usize) -> String {
        let list = self.value(format!(
            "insertvalue %tz.list zeroinitializer, ptr {storage}, 0"
        ));
        self.value(format!("insertvalue %tz.list {list}, i64 {count}, 1"))
    }
}
