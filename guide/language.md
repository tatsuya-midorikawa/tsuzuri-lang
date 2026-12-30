# Tsuzuri guide: language

## Modules, namespaces, packages
- One file = one uppercase module (`point.tz` is E1011): `.tz` code, `.tt` classes, `.tc` 1 builder. All files under root load; root `Main.tz` is entry.
- Namespace: first-line `namespace A::B`, else package namespace + dirs. `::` joins namespaces/modules, `.` members (`Geometry::Shape.area`); `using Geometry` gives `Shape.area`. `union Shape` in `Shape.tz` gives `Shape.Rect`.
- Decls are public (`private` module-local, `export` C/WASM). Std names (`Array`, `IO`...) cannot name root files.
- `Tsuzuri.toml`: `[package]` (`name`, `version`, `namespace`); `[dependencies]` (`path`, `git`+`rev`, or `version`); `tsuzuri fetch .` writes `Tsuzuri.lock`. Call deps by namespace.
```tsuzuri project=geo file=Geometry/Shape.tz
union Shape =
    | Circle of i64
    | Rect of i64 * i64

def area :: ref Shape -> i64 = \s ->
    match s with
    | Circle r -> 3 * r * r
    | Rect (w, h) -> SCALE * w * h

private const SCALE: i64 = 1
```
```tsuzuri project=geo file=Main.tz run=15
using Geometry

def main :: unit -> i32 = \() ->
    let r = Shape.Rect (3, 4)
    IO.puts (Shape.area r + Geometry::Shape.area (Shape.Circle 1))
    0
```

## Declarations
- `record Point { x: i64, y: i64 }`: build `Point { x: 1, y: 2 }`, read `p.x`, update `{ p with y = 5 }`. Generic: `record Pair<'a, 'b> { first: 'a, second: 'b }`.
- `union Color = | Red | Rgb of i64 * i64 * i64`: 1 payload/case (tuple for several); recursive ok.
- `type Id = i64` is an alias. `const LIMIT: i64 = 100` (`UPPER_SNAKE_CASE`) is compile-time.
- `deriving (Eq, Ord, Display, Hash, Default)` on record/union; `Ord` needs `Eq`.
- `Maybe<'a>` (`Some x`/`None`), `Result<'a, 'e>` (`Ok x`/`Error e`), subject last (`Maybe.map f m`, `Maybe.bind f m`, `Maybe.or d m`, `Result.map_err f r`; `Maybe.get` traps on `None`).
- `let (a, b) = (1, 2)` takes a tuple apart; `let { first = a, second = b } = pair` takes a record apart.

## Control flow and patterns
- `if c then a elif d then b else e` is an expression. Conditions are `bool` only.
- `match v with | p when c -> e | _ -> d` is exhaustive (E1021): literals, `_`, tuples, `{ x = a }`, cases, `[|a|]`/`h :: t`, `[a, b]`, `p | q`, `p as all`.
- Guards after `->` match args; `where` binds shared values.
- `for x in xs do` walks arrays/lists/`Vec`/strings/ranges/`Seq`; `a..b`/`a..=b` incl `b`, `a..<b` excl `b`, `<..`/`<..<` excl `a`. `while c do`, `break`, `continue`.
- `def rec f` recurses (mutual: `and`). Self tail calls loop (incl. forwarded `ref`/`ref mut`/fn or `ref q[a..b]`); `mut` params do not.
```tsuzuri run=Point%20%7B%20x%3A%201%2C%20y%3A%205%20%7D%20true%20big
record Point { x: i64, y: i64 } deriving (Eq, Ord, Display)

def classify :: i64 -> string = \n ->
    | 0 -> "zero"
    | v when v > big -> "big"
    | otherwise -> "small"
    where
        big = 50

def main :: unit -> i32 = \() ->
    let p = Point { x: 1, y: 2 }
    let q = { p with y = 5 }
    IO.puts $"{q} {p < q} {classify 70}"
    0
```

## Generics and type classes
- `'a` is a type var; local `let` fns are not generic (use `def`).
- Constraints: `def add :: Add<'a> => own 'a -> own 'a -> 'a = \x y -> x + y` (`(Add<'a>, Copy<'a>) =>` for several; missing instance: E1005).
- A bare `'a` parameter borrows; write `own 'a` to consume or return it.
- Built-in classes: `Add Sub Mul Div Rem Neg Pow`, `Eq Ord`, `Display` (`str x`), `Hash`, `Default`, `Parse` (`let n: Maybe<i64> = Parse.parse "42"`), `Drop`; markers `Copy Send Sync`.
- Classes live in `.tt`, instances in `.tz` (`Shapes.Shape.area x`). `instance Add<P> { fn add a b = ... }` gives `+`; `instance Eq<'a> => Eq<Box<'a>>` is conditional; 1 instance per class+type.
- `dyn C` holds any value with a `C` instance (`Dyn.of v`).
```tsuzuri project=classes file=Shapes.tt
class Shape<'a> {
    def area :: ref 'a -> i64
}
```
```tsuzuri project=classes file=Main.tz run=10%2014
record Sq { side: i64 }
record Rect { w: i64, h: i64 }

instance Shapes.Shape<Sq> { fn area s = s.side * s.side }
instance Shapes.Shape<Rect> { fn area r = r.w * r.h }

def total :: Shapes.Shape<'a> => ref ['a] -> i64 = \xs ->
    let mut sum = 0
    for x in xs do
        sum = sum + Shapes.Shape.area x
    sum

def main :: unit -> i32 = \() ->
    let squares = [Sq { side: 1 }, Sq { side: 3 }]
    let mixed: [dyn Shapes.Shape] = [Dyn.of (Sq { side: 2 }), Dyn.of (Rect { w: 2, h: 5 })]
    IO.puts $"{total squares} {total mixed}"
    0
```

## Computation expressions and effects
- Failures are values; traps (`assert`, bounds, `/ 0`) abort. `@checked` raises `OverflowException`, caught by `try @checked x + 1 with | e -> e`.
- Effect tiers (`pure <: normal <: io`): `pure def` forbids side effects; `io def` (`IO.puts`, `File`/`Dir`/`Env`/`Process`/`Time`/`Net.*`) runs I/O directly without `IO<T>` thunks (callable from `io def`, `main`, `tzroutine`, `IO { }`, `test`/`bench`, `Drop`, else E1029); `io (A -> B)` weakens one way.
- `IO<T>` defers I/O as a value (`IO { ... }` builds one; `do! a` / `let! x = a` runs it in `main`, `io def`, or `IO { ... }`).
- In a `Maybe`/`Result` body or block, `let! x = m` unwraps (short-circuiting on `None`/`Error`) and `return v` wraps.
- `return e` leaves the fn or lambda early; in a builder block it ends the block. `and!` runs left-to-right; `match! m with` unwraps then matches. `.tc` files define custom builders.

## Concurrency and parallelism
- `tzroutine { ... }` spawns a routine and returns `()`; `main`/exports/tests/benches wait for theirs.
- Captures owned/Copy `Send` values (`ref`/`Rc` is E1013); share via `Arc.share`, mutate via `Atomic`/`Mutex`.
- Use `WaitGroup`, `Channel` and `select`, `Job` (`spawn`, `wait`), `ErrGroup` (first error); `Routine.scope s n f` returns `n` results.
- `Parallel.init`/`map`/`reduce`/`sum` split arrays into fixed chunks; pass all arguments.
- `task { }`, `Task`, `Async` and `Net.*_async` were removed (E1040).
```tsuzuri run=7%20is%20odd
def half :: i64 -> Result<i64, string> = \n ->
    if n % 2 == 0 then Ok (n / 2) else Error $"{n} is odd"

def quarter :: i64 -> Result<i64, string> = \n ->
    let! h = half n
    let! q = half h
    return q

def main :: unit -> i32 = \() ->
    let squares = Parallel.init 4 (\i -> i * i)
    match quarter (Array.sum squares) with
    | Ok q -> IO.puts q
    | Error e -> IO.puts e
    0
```

## Strings, characters, numbers
- `string` is UTF-16 (`s.length`, `s[i]: i16u`); `u8"..."` is `utf8string` (bytes); `char` (`'a'`) UTF-16 unit, `utf8char` scalar. Copy: `strdup s`.
- `$"x = {x}, {f:.2}, {n:>4}"` interpolates (`{{` is `{`). `str v` uses `Display`.
- Omit suffixes when context fixes type (`const XS: [i16u] = [3, 4]`, else `i32`/`f64`); else canonical lowercase short suffixes (`y uy s us i u il ul q uq`, `n` `bigint`, `hf f lf qf`, `hm m qm`, `r qr`, `fx`/`qfx` e.g. `10uy`, `12.50fx`, `1200fx2`). Never use full type-name/alias suffixes (`10i8u`, `10ubyte`, `5i64`, `1200d64`), to be removed.
- `as` casts numbers: narrowing wraps, float->int truncates/saturates (NaN->0). `char`: `Char.to_u16`.

## Style
- 4 spaces, <=3 indent levels (flatten with `let!`/`return`/helpers), align `match`/`|`, 1 stmt/line, 80 cols (100 for types), never split display/error strings.
- `def f :: T = \x ->` + blocks, `UPPER_SNAKE_CASE` `const`, C-style short `snake_case` names (no `Module.fn` repeat), ~48-line fns, `///` what/why comments, no trivial aliases/>3-line `@inline`.
- Functional idioms: `pure def` + immutable `let` first, ADTs + exhaustive `match`, `Maybe`/`Result` + `let!`, `|>`/`>>` (subject last), linear `fold`/`Seq`/`Vec` (no `O(n^2)` loop `Array.append`), omit call-site `ref`/`ref mut` unless required (slices/views).

## Std map
Qualified, subject last (`Map.insert k v m`). Signatures: `tsuzuri guide std Array`.
- `Array` (`[T]`), `List` (`[|T|]`): `init`, `map`, `filter`, `fold`, `sum`, `sort`, `rev`. `Vec`: `push_owned`, `add`, `pop`, `to_array`.
- `String`, `Utf8String`: `split`, `join`, `find`, `replace`, `sub`, `trim`. `Char`, `Unicode`.
- `Maybe`, `Result`, `Seq` (lazy). `Map`, `Set` (ordered), `HashMap`, `HashSet`: `insert`, `get`, `has` or `contains`, `remove`, `iter`.
- `Int` (`abs`, `min`, `checked_add`), `Math` (`sqrt`, `pi`), `BigInt`, `Random`.
- `IO`, `File` (`reads`, `writes`), `Dir`, `Path`, `Env` (`args`), `Process`, `Time`, `Json`, `Regex`, `Format`, `Debug`.
- `Routine`, `Parallel`, `Channel`, `Job`, `Atomic`, `Mutex`, `DataChannel`, `Rc`, `Arc`, `Arena`, `Owned`; `Test`, `Gen`, `Bench`.
