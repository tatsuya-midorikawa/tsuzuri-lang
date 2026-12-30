# Self call that copies the rest of an array

## Why
The `rest` of an array pattern is a view, but passing it to an owned `[T]` parameter copies it. A function that calls itself with the rest of its own array therefore copies the array once per element: quadratic time (`W1016`). No copy is made, and nothing is reported, when the call is the last thing the function does (or one wrapping integer operation, `List.cons` or a constructor takes its result, in a function without a `return`) and the function only reads the parameter. The warning is off by default; `tsuzuri check --warn perf` turns it on, so the examples are `text`.

## Bad
```text
def rec largest :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> Int.max v (largest rest)

$ tsuzuri check . --warn perf
./Main.tz:4:41: warning[W1016]: this self call copies the rest of the array on every call, which is quadratic; take the array as 'ref [T]' instead
```

## Good
```text
def rec largest :: ref [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> Int.max v (largest rest)
```

## See also
- `implicit_copy_of_large_value`
