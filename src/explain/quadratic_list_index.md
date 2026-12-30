# List indexed by the counter of a loop

## Why
A list `[|T|]` is a chain of chunks, so `list[i]`, `List.item` and `List.try_item` walk the chunks from the head to reach element `i`. A loop or a self-tail recursion that indexes one list by the counter that it steps pays that walk on every round: quadratic time once the list has many chunks, as a list grown with `List.cons` has (`W1016`). An index that does not move with the counter (`xs[i % 2]`), and an index into a list that the round makes or changes, are not reported. The warning is off by default; `tsuzuri check --warn perf` turns it on, so the examples are `text`.

## Bad
```text
def total :: ref [|i64|] -> i64 = \xs ->
    let mut sum = 0
    for i in 0 ..< xs.length do sum = sum + List.item i xs
    sum

$ tsuzuri check . --warn perf
./Main.tz:3:45: warning[W1016]: this index walks the chunks of the list from its head on every round, which is quadratic for a list of many chunks; iterate the list or index an array
```

## Good
```text
def total :: ref [|i64|] -> i64 = \xs ->
    List.fold (\sum x -> sum + x) 0 xs
```

## See also
- `quadratic_append`
