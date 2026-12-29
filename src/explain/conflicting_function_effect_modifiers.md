# Conflicting function effect modifiers

## Why
A function declaration, class method, instance method, or function type combines `pure` and `io` (`E0002`). A function cannot simultaneously promise no side effects (`pure`) and declare direct external I/O (`io`).

## Bad
```tsuzuri
pure io def fetch :: string -> string = \url -> url
```

## Good
```tsuzuri
io def fetch :: string -> string = \url -> url
```
Choose either `pure`, `io`, or neither.

## See also
- `io_call_requires_io_def`
- `io_on_non_function_type`
