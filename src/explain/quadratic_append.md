# Append that builds the whole value on every round

## Why
`Array.append` makes a new array, and `text + piece` or `$"{text}{piece}"` makes the string again at its new size. A loop that grows a local this way, or a tail recursion that passes its parameter on this way, copies the value once per round: quadratic time (`W1016`). An optimized build (`-O1` to `-O3`) appends in place when a loop or an inlined `Array.fold` only appends to the local and otherwise reads it; those are not reported. The warning is off by default; `tsuzuri check --warn perf` turns it on, so the examples are `text`.

## Bad
```text
def rec numbers :: own [i64] -> own i64 -> [i64] = \acc n ->
    if n == 0 then acc else numbers (Array.append (ref acc) (ref [n])) (n - 1)

$ tsuzuri check . --warn perf
./Main.tz:2:37: warning[W1016]: this self call passes the array on with elements appended, which copies the whole array on every call (quadratic); carry a 'Vec' instead
```

## Good
```text
def rec numbers :: own Vec<i64> -> own i64 -> [i64] = \acc n ->
    if n == 0 then Vec.to_array acc else numbers (Vec.add n acc) (n - 1)
```

## See also
- `implicit_copy_of_large_value`
