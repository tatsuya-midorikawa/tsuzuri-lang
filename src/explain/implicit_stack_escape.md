# Implicit stack-to-heap promotion of a literal

## Why
A non-empty local array literal `[...]` or list literal `[|...|]` up to 64 KiB bound with `let` or `let mut` without `new` defaults to stack storage. When the binding escapes its scope (for example by returning it, moving it into an `own` parameter, capturing it in an escaping closure, or borrowing it mutably as a whole), the runtime promotes it to the heap (`W1015`). The warning is off by default; `tsuzuri check --warn stack-escape` turns it on, so the examples are `text`. The generated code is the same either way.

## Bad
```text
def make :: unit -> [i64] = \() ->
    let xs = [1, 2, 3]
    xs

$ tsuzuri check . --warn stack-escape
./Main.tz:2:14: warning[W1015]: local array literal escapes its scope and is promoted from the stack to the heap; write 'new [...]' to allocate it on the heap directly
```

## Good
```text
def make :: unit -> [i64] = \() ->
    let xs = new [1, 2, 3]
    xs
```
Write `new [...]` or `new [|...|]` to allocate directly on the heap, or run `tsuzuri fix --applicability likely` to insert `new` automatically.

## See also
- `implicit_copy_of_large_value`
