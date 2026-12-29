# Direct io def call no longer uses do! or let!

## Why
Standard console and OS I/O functions (`IO.puts`, `IO.gets`, `File.read_all`, `File.reads`, `Dir.ls`, `Env.var`, `Process.run`, `Time.mono`, `Random.bytes`, `Net.connect`, `TensorIO.load`, and their siblings) are now direct `io def` functions instead of returning lazy `IO<...>` actions (`E1040`).

- Writing `do! expr` on a direct `io def` call producing `unit` is no longer needed; call the function directly.
- Writing `let! pat = expr` on a migrated standard `io def` call in a non-builder context (`def main :: unit -> i32`, `tzroutine { ... }`, `unit`-returning `io def`, top-level scripts, or explicit `IO { ... }`) is no longer needed; bind the result with `let`. (Inside a `Result`- or `Maybe`-returning function, `let!` continues to unwrap `Result` / `Maybe`.)

## Bad
```tsuzuri
def main :: unit -> i32 = \() ->
    do! IO.puts "hello"
    0
```

## Good
```tsuzuri
def main :: unit -> i32 = \() ->
    IO.puts "hello"
    0
```
Run `tsuzuri fix` to migrate `do!` and non-builder `let!` calls automatically.

## See also
- `io_call_requires_io_def`
- `renamed_io_function`
