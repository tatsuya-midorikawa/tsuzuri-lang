use super::*;

impl FunctionEmitter<'_, '_> {
    fn comparison_method(&mut self, method: &TypedExpr, left: &str, right: &str) -> String {
        let Type::Function(parameters, _) = &method.ty else {
            unreachable!()
        };
        let Type::Reference(element, _) = &parameters[0] else {
            unreachable!()
        };
        let values = [
            self.borrowed_element(element, left),
            self.borrowed_element(element, right),
        ];
        self.comparison_values(method, &values)
    }

    pub(super) fn comparison_values(&mut self, method: &TypedExpr, values: &[String]) -> String {
        let TypedExprKind::Function(FunctionRef::User(id)) = method.kind else {
            unreachable!()
        };
        let target = &self.module.functions[id];
        let Type::Function(parameters, _) = &method.ty else {
            unreachable!()
        };
        let count = target.parameters.len();
        let passed = self.pass_values(id, 0, &values[..count]);
        let symbol = format!("@tz.fn.{}", self.globals.function_name(id));
        let mut ty = target.signature.result.clone();
        let mut result = self.emit_fastcc_call(id, 0, &symbol, &passed, None);
        for (parameter, value) in parameters.iter().zip(values).skip(count) {
            (result, ty) = self.apply_value(&result, &ty, Some((parameter, value)), false);
        }
        result
    }

    fn comparison_field(
        &mut self,
        operator: BinaryOp,
        methods: &[TypedExpr],
        pointers: [&str; 2],
        result: &str,
        done: &str,
    ) {
        let equal = self.comparison_method(&methods[0], pointers[0], pointers[1]);
        let next = self.label();
        let different = self.label();
        self.branch(&equal, &next, &different);
        self.begin(&different);
        let compared = match operator {
            BinaryOp::Equal => "false".into(),
            BinaryOp::NotEqual => "true".into(),
            _ => self.comparison_method(&methods[1], pointers[0], pointers[1]),
        };
        self.instruction(format!("store i1 {compared}, ptr {result}"));
        self.jump(done);
        self.begin(&next);
    }

    fn comparison_order(
        &mut self,
        method: &TypedExpr,
        op: &str,
        left: &str,
        right: &str,
    ) -> String {
        let Type::Function(parameters, _) = &method.ty else {
            unreachable!()
        };
        let Type::Reference(element, _) = &parameters[1] else {
            unreachable!()
        };
        let values = [
            op.to_owned(),
            self.borrowed_element(element, left),
            self.borrowed_element(element, right),
        ];
        self.comparison_values(method, &values)
    }

    fn order_field(
        &mut self,
        method: &TypedExpr,
        op: &str,
        pointers: [&str; 2],
        result: &str,
        done: &str,
    ) {
        let ord = self.comparison_order(method, op, pointers[0], pointers[1]);
        let decided = self.value(format!("icmp ne i64 {ord}, 0"));
        let next = self.label();
        let stop = self.label();
        self.branch(&decided, &stop, &next);
        self.begin(&stop);
        self.instruction(format!("store i64 {ord}, ptr {result}"));
        self.jump(done);
        self.begin(&next);
    }

    fn comparison_field_order(
        &mut self,
        method: &TypedExpr,
        op_code: &str,
        pointers: [&str; 2],
        result: &str,
        done: &str,
    ) {
        let ord = self.comparison_order(method, op_code, pointers[0], pointers[1]);
        let decided = self.value(format!("icmp ne i64 {ord}, 0"));
        let next = self.label();
        let stop = self.label();
        self.branch(&decided, &stop, &next);
        self.begin(&stop);
        let outcome = self.value(format!("icmp sgt i64 {ord}, 0"));
        self.instruction(format!("store i1 {outcome}, ptr {result}"));
        self.jump(done);
        self.begin(&next);
    }

    fn structural_order(&mut self, arguments: &[TypedExpr]) -> String {
        let op = self.expression(&arguments[0]);
        let Type::Reference(ty, _) = &arguments[1].ty else {
            unreachable!()
        };
        let left = self.expression(&arguments[1]);
        let right = self.expression(&arguments[2]);
        let methods = &arguments[3..];
        let result = self.spill(&Type::I64, "0");
        let done = self.label();
        match ty.as_ref() {
            Type::Tuple(elements) => {
                for (index, method) in methods.iter().enumerate().take(elements.len()) {
                    let left = self.value(format!(
                        "getelementptr inbounds {}, ptr {left}, i32 0, i32 {index}",
                        self.ty(ty)
                    ));
                    let right = self.value(format!(
                        "getelementptr inbounds {}, ptr {right}, i32 0, i32 {index}",
                        self.ty(ty)
                    ));
                    self.order_field(method, &op, [&left, &right], &result, &done);
                }
                self.jump(&done);
            }
            Type::Array(element) | Type::List(element) => {
                let linked = matches!(ty.as_ref(), Type::List(_));
                let aggregate = self.ty(ty);
                let left = if linked {
                    self.value(format!("load {aggregate}, ptr {left}"))
                } else {
                    left
                };
                let right = if linked {
                    self.value(format!("load {aggregate}, ptr {right}"))
                } else {
                    right
                };
                let left_data = self.value(format!("extractvalue {aggregate} {left}, 0"));
                let right_data = self.value(format!("extractvalue {aggregate} {right}, 0"));
                let left_length = self.value(format!("extractvalue {aggregate} {left}, 1"));
                let right_length = self.value(format!("extractvalue {aggregate} {right}, 1"));
                let shorter = self.value(format!("icmp ult i64 {left_length}, {right_length}"));
                let length = self.value(format!(
                    "select i1 {shorter}, i64 {left_length}, i64 {right_length}"
                ));
                if linked {
                    self.list_lockstep_loop(
                        element,
                        (&left_data, &left_length),
                        (&right_data, &right_length),
                        &length,
                        |emitter, left, right| {
                            emitter.order_field(&methods[0], &op, [left, right], &result, &done);
                        },
                    );
                } else if !self.globals.wasm && compares_as_bytes(element, false) {
                    let order = self.compare_bytes(element, &left_data, &right_data, &length);
                    let same = self.value(format!("icmp eq i32 {order}, 0"));
                    let prefix = self.label();
                    let different = self.label();
                    self.branch(&same, &prefix, &different);
                    self.begin(&different);
                    let is_less = self.value(format!("icmp slt i32 {order}, 0"));
                    let want_less = self.value(format!("icmp slt i64 {op}, 2"));
                    let matched = self.value(format!("icmp eq i1 {is_less}, {want_less}"));
                    let code = self.value(format!("select i1 {matched}, i64 1, i64 -1"));
                    self.instruction(format!("store i64 {code}, ptr {result}"));
                    self.jump(&done);
                    self.begin(&prefix);
                } else {
                    let start = self.block.clone();
                    let test = self.label();
                    let body = self.label();
                    let advance = self.label();
                    let step = self.increment_block(&advance);
                    let finish = self.label();
                    let index = self.fresh();
                    let increment = self.fresh();
                    self.jump(&test);
                    self.begin(&test);
                    self.instruction(format!(
                        "{index} = phi i64 [ 0, %{start} ], [ {increment}, %{step} ]"
                    ));
                    let more = self.value(format!("icmp ult i64 {index}, {length}"));
                    self.branch(&more, &body, &finish);
                    self.begin(&body);
                    let left = self.element_pointer(element, &left_data, &index);
                    let right = self.element_pointer(element, &right_data, &index);
                    self.order_field(&methods[0], &op, [&left, &right], &result, &done);
                    self.jump(&advance);
                    self.begin(&advance);
                    self.audit_increment(&step, 64, &index, "1", Flags::UNSIGNED);
                    let words = self.flag_text(Flags::UNSIGNED);
                    self.instruction(format!("{increment} = add {words}i64 {index}, 1"));
                    self.jump(&test);
                    self.begin(&finish);
                }
                let same_len = self.value(format!("icmp eq i64 {left_length}, {right_length}"));
                let diff_len = self.label();
                self.branch(&same_len, &done, &diff_len);
                self.begin(&diff_len);
                let is_less = self.value(format!("icmp ult i64 {left_length}, {right_length}"));
                let want_less = self.value(format!("icmp slt i64 {op}, 2"));
                let matched = self.value(format!("icmp eq i1 {is_less}, {want_less}"));
                let code = self.value(format!("select i1 {matched}, i64 1, i64 -1"));
                self.instruction(format!("store i64 {code}, ptr {result}"));
                self.jump(&done);
            }
            _ => unreachable!(),
        }
        self.begin(&done);
        self.value(format!("load i64, ptr {result}"))
    }

    pub(super) fn structural_compare(
        &mut self,
        operator: BinaryOp,
        arguments: &[TypedExpr],
        result_ty: &Type,
    ) -> String {
        if *result_ty == Type::I64 {
            return self.structural_order(arguments);
        }
        let Type::Reference(ty, _) = &arguments[0].ty else {
            unreachable!()
        };
        let left = self.expression(&arguments[0]);
        let right = self.expression(&arguments[1]);
        let methods = &arguments[2..];
        let equality = matches!(operator, BinaryOp::Equal | BinaryOp::NotEqual);
        let op_code = match operator {
            BinaryOp::Less => "0",
            BinaryOp::LessEqual => "1",
            BinaryOp::Greater => "2",
            BinaryOp::GreaterEqual => "3",
            _ => "",
        };
        let stride = if equality {
            1
        } else {
            let count = match ty.as_ref() {
                Type::Tuple(elements) => elements.len(),
                _ => 1,
            };
            if count > 0 && methods.len() == count * 3 {
                3
            } else {
                2
            }
        };
        let use_order = stride == 3
            && methods.chunks_exact(3).all(|chunk| {
                matches!(
                    chunk[2].kind,
                    TypedExprKind::Function(FunctionRef::User(id))
                        if matches!(
                            crate::check::pure_rules::reachable_effect(self.module, id),
                            Ok(None)
                        )
                )
            });
        let result = self.spill(
            &Type::Bool,
            if matches!(
                operator,
                BinaryOp::Equal | BinaryOp::LessEqual | BinaryOp::GreaterEqual
            ) {
                "true"
            } else {
                "false"
            },
        );
        let done = self.label();
        match ty.as_ref() {
            Type::Tuple(elements) => {
                for index in 0..elements.len() {
                    let left = self.value(format!(
                        "getelementptr inbounds {}, ptr {left}, i32 0, i32 {index}",
                        self.ty(ty)
                    ));
                    let right = self.value(format!(
                        "getelementptr inbounds {}, ptr {right}, i32 0, i32 {index}",
                        self.ty(ty)
                    ));
                    let chunk = &methods[index * stride..][..stride];
                    if use_order {
                        self.comparison_field_order(
                            &chunk[2],
                            op_code,
                            [&left, &right],
                            &result,
                            &done,
                        );
                    } else {
                        self.comparison_field(operator, chunk, [&left, &right], &result, &done);
                    }
                }
                self.jump(&done);
            }
            Type::Array(element) | Type::List(element) => {
                let linked = matches!(ty.as_ref(), Type::List(_));
                let aggregate = self.ty(ty);
                let left = if linked {
                    self.value(format!("load {aggregate}, ptr {left}"))
                } else {
                    left
                };
                let right = if linked {
                    self.value(format!("load {aggregate}, ptr {right}"))
                } else {
                    right
                };
                let left_data = self.value(format!("extractvalue {aggregate} {left}, 0"));
                let right_data = self.value(format!("extractvalue {aggregate} {right}, 0"));
                let left_length = self.value(format!("extractvalue {aggregate} {left}, 1"));
                let right_length = self.value(format!("extractvalue {aggregate} {right}, 1"));
                if equality {
                    let same_length =
                        self.value(format!("icmp eq i64 {left_length}, {right_length}"));
                    let same = self.label();
                    let different = self.label();
                    self.branch(&same_length, &same, &different);
                    self.begin(&different);
                    self.instruction(format!(
                        "store i1 {}, ptr {result}",
                        operator == BinaryOp::NotEqual
                    ));
                    self.jump(&done);
                    self.begin(&same);
                }
                let shorter = self.value(format!("icmp ult i64 {left_length}, {right_length}"));
                let length = self.value(format!(
                    "select i1 {shorter}, i64 {left_length}, i64 {right_length}"
                ));
                if linked {
                    self.list_lockstep_loop(
                        element,
                        (&left_data, &left_length),
                        (&right_data, &right_length),
                        &length,
                        |emitter, left, right| {
                            if use_order {
                                emitter.comparison_field_order(
                                    &methods[2],
                                    op_code,
                                    [left, right],
                                    &result,
                                    &done,
                                );
                            } else {
                                emitter.comparison_field(
                                    operator,
                                    methods,
                                    [left, right],
                                    &result,
                                    &done,
                                );
                            }
                        },
                    );
                } else if !self.globals.wasm && compares_as_bytes(element, equality) {
                    let order = self.compare_bytes(element, &left_data, &right_data, &length);
                    let same = self.value(format!("icmp eq i32 {order}, 0"));
                    if equality {
                        let compared = if operator == BinaryOp::Equal {
                            same
                        } else {
                            self.value(format!("xor i1 {same}, true"))
                        };
                        self.instruction(format!("store i1 {compared}, ptr {result}"));
                    } else {
                        // The first differing byte decides; equal prefixes leave it to the lengths below.
                        let prefix = self.label();
                        let different = self.label();
                        self.branch(&same, &prefix, &different);
                        self.begin(&different);
                        let predicate = match operator {
                            BinaryOp::Less | BinaryOp::LessEqual => "slt",
                            _ => "sgt",
                        };
                        let compared = self.value(format!("icmp {predicate} i32 {order}, 0"));
                        self.instruction(format!("store i1 {compared}, ptr {result}"));
                        self.jump(&done);
                        self.begin(&prefix);
                    }
                } else {
                    let start = self.block.clone();
                    let test = self.label();
                    let body = self.label();
                    let advance = self.label();
                    let step = self.increment_block(&advance);
                    let finish = self.label();
                    let index = self.fresh();
                    let increment = self.fresh();
                    // The four values that the node cursors of a list took here keep the numbers
                    // of the values after them in the IR of an array comparison.
                    let _ = [self.fresh(), self.fresh(), self.fresh(), self.fresh()];
                    self.jump(&test);
                    self.begin(&test);
                    self.instruction(format!(
                        "{index} = phi i64 [ 0, %{start} ], [ {increment}, %{step} ]"
                    ));
                    let more = self.value(format!("icmp ult i64 {index}, {length}"));
                    self.branch(&more, &body, &finish);
                    self.begin(&body);
                    let left = self.element_pointer(element, &left_data, &index);
                    let right = self.element_pointer(element, &right_data, &index);
                    if use_order {
                        self.comparison_field_order(
                            &methods[2],
                            op_code,
                            [&left, &right],
                            &result,
                            &done,
                        );
                    } else {
                        self.comparison_field(operator, methods, [&left, &right], &result, &done);
                    }
                    self.jump(&advance);
                    self.begin(&advance);
                    // `index < length` as unsigned numbers: the step cannot wrap (R5).
                    self.audit_increment(&step, 64, &index, "1", Flags::UNSIGNED);
                    let words = self.flag_text(Flags::UNSIGNED);
                    self.instruction(format!("{increment} = add {words}i64 {index}, 1"));
                    self.jump(&test);
                    self.begin(&finish);
                }
                if !equality {
                    let predicate = match operator {
                        BinaryOp::Less => "ult",
                        BinaryOp::LessEqual => "ule",
                        BinaryOp::Greater => "ugt",
                        BinaryOp::GreaterEqual => "uge",
                        _ => unreachable!(),
                    };
                    let compared = self.value(format!(
                        "icmp {predicate} i64 {left_length}, {right_length}"
                    ));
                    self.instruction(format!("store i1 {compared}, ptr {result}"));
                }
                self.jump(&done);
            }
            _ => unreachable!(),
        }
        self.begin(&done);
        self.value(format!("load i1, ptr {result}"))
    }

    /// The C library's `memcmp` of the first `count` elements of `element` from `left` and `right` (PR12), an `i32`
    /// whose sign orders the first differing bytes as unsigned numbers; 0, without a call, for no bytes, so the
    /// pointers may be null then. Native targets only: a WebAssembly module has no C library and imports nothing.
    fn compare_bytes(&mut self, element: &Type, left: &str, right: &str, count: &str) -> String {
        let ty = self.ty(element);
        let bytes = self.value(format!(
            "mul i64 {count}, ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64)"
        ));
        let some = self.value(format!("icmp ne i64 {bytes}, 0"));
        let empty = self.block.clone();
        let compare = self.label();
        let done = self.label();
        self.branch(&some, &compare, &done);
        self.begin(&compare);
        self.intrinsics
            .insert("declare i32 @memcmp(ptr, ptr, i64)".to_owned());
        let order = self.value(format!(
            "call i32 @memcmp(ptr {left}, ptr {right}, i64 {bytes})"
        ));
        self.jump(&done);
        self.begin(&done);
        self.value(format!("phi i32 [ 0, %{empty} ], [ {order}, %{compare} ]"))
    }
}

/// Whether two arrays of `element` compare as their bytes (PR12). Equality reads integers and characters, whose every
/// bit belongs to the value and whose `Eq` is the builtin one (E1016 forbids another instance); order reads only
/// `i8u`, whose bytes order as unsigned numbers as its values do (a signed or wider integer does not, little-endian).
/// A float (NaN, -0.0), a bool (an `i1`, whose other bits in memory are unspecified), and every aggregate (padding,
/// instances of its own) compare element by element.
fn compares_as_bytes(element: &Type, equality: bool) -> bool {
    if equality {
        matches!(
            element,
            Type::Integer(8 | 16 | 32 | 64 | 128, _) | Type::Char | Type::Utf8Char
        )
    } else {
        *element == Type::Integer(8, false)
    }
}
