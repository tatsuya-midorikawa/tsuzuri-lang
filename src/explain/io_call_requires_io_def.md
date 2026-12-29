# IO function call requires an io boundary

## Why
An `io def`, an `io (...)` function value, or a concrete `io fn` class instance was called directly from a non-`io` function (`def` or `pure def`) (`E1029`). Direct external I/O calls are restricted to `io def` / `io fn` bodies, `io (...)` lambdas, `main` and top-level entry expressions, `tzroutine { ... }`, explicit deferred `IO { ... }` blocks, `test` / `bench` bodies, and RAII `Drop` destructors.

## Bad
```tsuzuri
io def write_log :: string -> unit = \msg -> do! IO.puts msg

def helper :: string -> unit = \msg -> write_log msg
```

## Good
```tsuzuri
io def write_log :: string -> unit = \msg -> do! IO.puts msg

io def helper :: string -> unit = \msg -> write_log msg
```
Declare the caller as `io def`, or wrap the call in `IO { ... }` to return a deferred `IO<T>` value without executing it immediately.

## See also
- `io_on_non_function_type`
- `conflicting_function_effect_modifiers`
