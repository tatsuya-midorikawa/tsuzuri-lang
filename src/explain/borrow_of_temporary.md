# Borrow of a temporary value

## Why
`ref` can borrow a temporary value (such as the result of a call, operator, or literal), but that temporary is dropped at the end of the enclosing statement (or right after a direct call returns). Carrying a borrow of that temporary beyond the statement — including through a `let` binding, destructuring `let`, `let ... else`, return value, or assignment — is rejected (`E1013`).

## Bad
```tsuzuri
def f :: unit -> i64 = \_ ->
    let r = ref (1 + 2)
    deref r
```

## Good
```tsuzuri
def f :: unit -> i64 = \_ ->
    let sum = 1 + 2
    let r = ref sum
    deref r
```
Bind the value with `let` first, then borrow the binding.

## See also
- `borrow_outlives_block`
- `reference_without_owner`
