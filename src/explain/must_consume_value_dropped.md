# Unconsumed `@must_consume` value

## Why
A value whose type is marked `@must_consume` (or contains one in a field, union payload, or tuple) cannot be silently dropped at scope exit, on an early return or loop jump, through a wildcard `_`, by overwriting a mutable binding, or as an unused expression result.

## Bad
```tsuzuri
@must_consume
record Tx { id: i64 }

def bad :: unit -> i64 = \_ ->
    let _tx = Tx { id: 1 }
    0
```

## Good
```tsuzuri
@must_consume
record Tx { id: i64 }

def commit :: own Tx -> i64 = \tx ->
    let Tx { id } = tx
    id

def good :: unit -> i64 = \_ ->
    let tx = Tx { id: 1 }
    commit tx
```
Consume every `@must_consume` value on all reachable paths by passing it to an `own` function, returning it, or destructuring it.

## See also
- `use_after_move`
- `must_consume_closure_capture`
- `must_consume_in_generic_type`
