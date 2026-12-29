# IO qualifier on non-function type

## Why
The `io (...)` qualifier applies only to function types such as `io (A -> B)` (`E1029`). Writing `io (i64)` or qualifying a non-function type is invalid.

## Bad
```tsuzuri
def value :: io (i64) = 1
```

## Good
```tsuzuri
def callback :: io (i64 -> i64) = \x -> x
```
Qualify a function type with `io (T -> U)`, or remove `io` for a plain value type.

## See also
- `io_call_requires_io_def`
- `conflicting_function_effect_modifiers`
