use tsuzuri::analyze;
use tsuzuri::driver::{Target, TestOptions, run_tests};

fn accepts(name: &str, source: &str) {
    analyze(source).unwrap_or_else(|error| {
        panic!(
            "{name}: unexpected error {}: {}\n{source}",
            error.code, error.message
        )
    });
}

fn rejects(name: &str, source: &str, code: &str) {
    let error = analyze(source).expect_err(&format!("{name}: expected {code}, got Ok\n{source}"));
    assert_eq!(
        error.code, code,
        "{name}: expected {code}, got {}: {}\n{source}",
        error.code, error.message
    );
}

#[test]
fn gb52_all_44_collection_functions_accept_function_reference_and_record_elements() {
    // Check all 44 functions from GB52 across 3 borrow-carrying Copy element kinds:
    //   1. function: `i64 -> i64`
    //   2. reference: `ref i64`
    //   3. record with a function field: `FnBox` (and `RefKey` with manual Eq/Hash for C)
    let prelude = r#"
record FnBox { step: i64 -> i64 }
record RefKey { r } { value: ref { r } i64 }
instance Eq<RefKey> {
    fn eq a b = deref a.value == deref b.value
    fn ne a b = deref a.value != deref b.value
}
instance Hash<RefKey> {
    fn hash k = Hash.hash k.value
}
"#;

    let cases: &[(&str, &str)] = &[
        // A (11): PriorityQueue (5) + SmallVec (6)
        (
            "PriorityQueue.push_mut (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let mut q1: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 2 (ref mut q1)
    let mut q2: PriorityQueue<ref i64, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut n 2 (ref mut q2)
    let mut q3: PriorityQueue<FnBox, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (FnBox { step: \x -> x + 1 }) 2 (ref mut q3)
    PriorityQueue.len (ref q1) + PriorityQueue.len (ref q2) + PriorityQueue.len (ref q3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "PriorityQueue.pop_mut (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let mut q1: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 2 (ref mut q1)
    PriorityQueue.push_mut (\x -> x + 2) 1 (ref mut q1)
    ignore (PriorityQueue.pop_mut (ref mut q1))
    let mut q2: PriorityQueue<ref i64, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut n 2 (ref mut q2)
    PriorityQueue.push_mut n 1 (ref mut q2)
    ignore (PriorityQueue.pop_mut (ref mut q2))
    let mut q3: PriorityQueue<FnBox, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (FnBox { step: \x -> x + 1 }) 2 (ref mut q3)
    PriorityQueue.push_mut (FnBox { step: \x -> x + 2 }) 1 (ref mut q3)
    ignore (PriorityQueue.pop_mut (ref mut q3))
    PriorityQueue.len (ref q1) + PriorityQueue.len (ref q2) + PriorityQueue.len (ref q3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "PriorityQueue.pop_push_mut (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let mut q1: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 1 (ref mut q1)
    ignore (PriorityQueue.pop_push_mut (\x -> x + 2) 3 (ref mut q1))
    let mut q2: PriorityQueue<ref i64, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut n 1 (ref mut q2)
    ignore (PriorityQueue.pop_push_mut n 3 (ref mut q2))
    let mut q3: PriorityQueue<FnBox, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (FnBox { step: \x -> x + 1 }) 1 (ref mut q3)
    ignore (PriorityQueue.pop_push_mut (FnBox { step: \x -> x + 2 }) 3 (ref mut q3))
    PriorityQueue.len (ref q1) + PriorityQueue.len (ref q2) + PriorityQueue.len (ref q3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "PriorityQueue.push_pop_mut (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let mut q1: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 1 (ref mut q1)
    ignore (PriorityQueue.push_pop_mut (\x -> x + 2) 3 (ref mut q1))
    let mut q2: PriorityQueue<ref i64, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut n 1 (ref mut q2)
    ignore (PriorityQueue.push_pop_mut n 3 (ref mut q2))
    let mut q3: PriorityQueue<FnBox, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (FnBox { step: \x -> x + 1 }) 1 (ref mut q3)
    ignore (PriorityQueue.push_pop_mut (FnBox { step: \x -> x + 2 }) 3 (ref mut q3))
    PriorityQueue.len (ref q1) + PriorityQueue.len (ref q2) + PriorityQueue.len (ref q3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "PriorityQueue.grow_mut (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let mut q1: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 1 (ref mut q1)
    PriorityQueue.grow_mut 16 (ref mut q1)
    let mut q2: PriorityQueue<ref i64, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut n 1 (ref mut q2)
    PriorityQueue.grow_mut 16 (ref mut q2)
    let mut q3: PriorityQueue<FnBox, i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (FnBox { step: \x -> x + 1 }) 1 (ref mut q3)
    PriorityQueue.grow_mut 16 (ref mut q3)
    PriorityQueue.cap (ref q1) + PriorityQueue.cap (ref q2) + PriorityQueue.cap (ref q3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "SmallVec.push_mut, push, extend_slice, set_mut, set, to_array (fn, ref, record)",
            r#"
def check :: ref i64 -> ref i64 -> i64 = \a b ->
    let mut s1: SmallVec<(i64 -> i64), 2> = SmallVec.with_fill (\x -> x)
    SmallVec.push_mut (\x -> x + 1) (ref mut s1)
    SmallVec.set_mut 0 (\x -> x + 2) (ref mut s1)
    let more1 = [\x -> x + 3, \x -> x + 4]
    SmallVec.extend_slice (ref more1) (ref mut s1)
    let s1 = s1 |> SmallVec.push (\x -> x + 5) |> SmallVec.set 0 (\x -> x + 6)
    let a1 = SmallVec.to_array s1

    let mut s2: SmallVec<ref i64, 2> = SmallVec.with_fill a
    SmallVec.push_mut b (ref mut s2)
    SmallVec.set_mut 0 b (ref mut s2)
    let more2 = [b, b]
    SmallVec.extend_slice (ref more2) (ref mut s2)
    let s2 = s2 |> SmallVec.push b |> SmallVec.set 0 b
    let a2 = SmallVec.to_array s2

    let mut s3: SmallVec<FnBox, 2> = SmallVec.with_fill (FnBox { step: \x -> x })
    SmallVec.push_mut (FnBox { step: \x -> x + 1 }) (ref mut s3)
    SmallVec.set_mut 0 (FnBox { step: \x -> x + 2 }) (ref mut s3)
    let more3 = [FnBox { step: \x -> x + 3 }, FnBox { step: \x -> x + 4 }]
    SmallVec.extend_slice (ref more3) (ref mut s3)
    let s3 = s3 |> SmallVec.push (FnBox { step: \x -> x + 5 }) |> SmallVec.set 0 (FnBox { step: \x -> x + 6 })
    let a3 = SmallVec.to_array s3

    let s_inline: SmallVec<(i64 -> i64), 4> = SmallVec.with_fill (\x -> x) |> SmallVec.push (\x -> x + 1)
    let a_inline = SmallVec.to_array s_inline

    a1.length + a2.length + a3.length + a_inline.length
def main :: unit -> i32 = \() -> 0
"#,
        ),
        // B (1): Map.change
        (
            "Map.change (fn, ref, record)",
            r#"
def check :: ref i64 -> i64 = \n ->
    let m1: Map<string, (i64 -> i64)> = Map.empty() |> Map.change "a" (\_ -> Maybe.Some (\x -> x + 1))
    let m2: Map<string, ref i64> = Map.empty() |> Map.change "a" (\_ -> Maybe.Some n)
    let m3: Map<string, FnBox> = Map.empty() |> Map.change "a" (\_ -> Maybe.Some (FnBox { step: \x -> x + 1 }))
    Map.len (ref m1) + Map.len (ref m2) + Map.len (ref m3)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        // C (4): HashMap.get, HashMap.remove, HashSet.remove, Vec.remove
        (
            "HashMap.get, HashMap.remove, HashSet.remove, Vec.remove",
            r#"
def check :: ref i64 -> ref i64 -> i64 = \a b ->
    let m1 = HashMap.empty() |> HashMap.insert 1i64 (\x -> x + 1)
    let _g1 = HashMap.get 1i64 (ref m1)
    let m1 = HashMap.remove 2i64 m1

    let m2 = HashMap.empty() |> HashMap.insert 1i64 a
    let _g2 = HashMap.get 1i64 (ref m2)
    let m2 = HashMap.remove 2i64 m2

    let m3 = HashMap.empty() |> HashMap.insert 1i64 (FnBox { step: \x -> x + 1 })
    let _g3 = HashMap.get 1i64 (ref m3)
    let m3 = HashMap.remove 2i64 m3

    let k1 = RefKey { value: a }
    let k2 = RefKey { value: b }
    let hs = HashSet.empty() |> HashSet.insert k1 |> HashSet.remove k2
    let (v, _) = Vec.of_array [k1] |> Vec.remove k2

    HashMap.len (ref m1) + HashMap.len (ref m2) + HashMap.len (ref m3) + HashSet.len (ref hs) + Vec.len (ref v)
def main :: unit -> i32 = \() -> 0
"#,
        ),
        // D (7): List.take, truncate, split_at, take_while, partition, partition_with, map_fold
        (
            "List D-group 7 functions (fn, ref, record)",
            r#"
def check_fn :: ref [|i64 -> i64|] -> i64 = \xs ->
    let a = List.take 1 xs
    let b = List.truncate 1 xs
    let (c, d) = List.split_at 1 xs
    let e = List.take_while (\f -> f 0 > 0) xs
    let (p1, p2) = List.partition (\f -> f 0 > 0) xs
    let (q1, q2) = List.partition_with (\f -> if f 0 > 0 then Result.Ok f else Result.Error f) xs
    let (m, s) = List.map_fold (\acc f -> (f, acc + 1)) 0 xs
    a.length + b.length + c.length + d.length + e.length + p1.length + p2.length + q1.length + q2.length + m.length + s

def check_ref :: ref [|ref i64|] -> i64 = \xs ->
    let a = List.take 1 xs
    let b = List.truncate 1 xs
    let (c, d) = List.split_at 1 xs
    let e = List.take_while (\r -> deref r > 0) xs
    let (p1, p2) = List.partition (\r -> deref r > 0) xs
    let (q1, q2) = List.partition_with (\r -> if deref r > 0 then Result.Ok r else Result.Error r) xs
    let (m, s) = List.map_fold (\acc r -> (r, acc + 1)) 0 xs
    a.length + b.length + c.length + d.length + e.length + p1.length + p2.length + q1.length + q2.length + m.length + s

def check_rec :: ref [|FnBox|] -> i64 = \xs ->
    let a = List.take 1 xs
    let b = List.truncate 1 xs
    let (c, d) = List.split_at 1 xs
    let e = List.take_while (\b -> b.step 0 > 0) xs
    let (p1, p2) = List.partition (\b -> b.step 0 > 0) xs
    let (q1, q2) = List.partition_with (\b -> if b.step 0 > 0 then Result.Ok b else Result.Error b) xs
    let (m, s) = List.map_fold (\acc b -> (b, acc + 1)) 0 xs
    a.length + b.length + c.length + d.length + e.length + p1.length + p2.length + q1.length + q2.length + m.length + s

def main :: unit -> i32 = \() -> 0
"#,
        ),
        // E (17): List.unzip, List.unzip3, Array/List.group_by, Array/List random_*
        (
            "List.unzip, List.unzip3, Array.group_by, List.group_by (fn, ref, record)",
            r#"
def check_fn :: ref [|((i64 -> i64) * i64)|] -> ref [|((i64 -> i64) * i64 * i64)|] -> ref [i64 -> i64] -> ref [|i64 -> i64|] -> i64 = \p2 p3 a l ->
    let (u1, _) = List.unzip p2
    let (u2, _, _) = List.unzip3 p3
    let g1 = Array.group_by (\f -> f 0) a
    let g2 = List.group_by (\f -> f 0) l
    u1.length + u2.length + g1.length + g2.length

def check_ref :: ref [|(ref i64 * i64)|] -> ref [|(ref i64 * i64 * i64)|] -> ref [ref i64] -> ref [|ref i64|] -> i64 = \p2 p3 a l ->
    let (u1, _) = List.unzip p2
    let (u2, _, _) = List.unzip3 p3
    let g1 = Array.group_by (\r -> deref r) a
    let g2 = List.group_by (\r -> deref r) l
    u1.length + u2.length + g1.length + g2.length

def check_rec :: ref [|(FnBox * i64)|] -> ref [|(FnBox * i64 * i64)|] -> ref [FnBox] -> ref [|FnBox|] -> i64 = \p2 p3 a l ->
    let (u1, _) = List.unzip p2
    let (u2, _, _) = List.unzip3 p3
    let g1 = Array.group_by (\b -> b.step 0) a
    let g2 = List.group_by (\b -> b.step 0) l
    u1.length + u2.length + g1.length + g2.length

def main :: unit -> i32 = \() -> 0
"#,
        ),
        (
            "Array and List random_* (13 functions across fn, ref, record)",
            r#"
def check_fn :: ref [i64 -> i64] -> ref [|i64 -> i64|] -> own [i64 -> i64] -> own [|i64 -> i64|] -> i64 = \ra rl oa ol ->
    let g = Random.pcg 1i64u 2i64u
    let a1 = Array.random_sample_by (\() -> 0.5) 1 ra
    let (a2, g) = Array.random_sample_with g 1 ra
    let l1 = List.random_sample_by (\() -> 0.5) 1 rl
    let (l2, g) = List.random_sample_with g 1 rl
    let (l3, g) = List.random_shuffle_with g rl
    let (l4, _) = List.random_choices_with g 1 rl
    let _io1 = Array.random_sample 1 oa
    let _io2 = Array.random_choice (Array.copy ra)
    let _io3 = Array.random_choices 1 (Array.copy ra)
    let _io4 = List.random_sample 1 ol
    let _io5 = List.random_choice (List.copy rl)
    let _io6 = List.random_choices 1 (List.copy rl)
    let _io7 = List.random_shuffle (List.copy rl)
    a1.length + a2.length + l1.length + l2.length + l3.length + l4.length

def check_ref :: ref [ref i64] -> ref [|ref i64|] -> own [ref i64] -> own [|ref i64|] -> i64 = \ra rl oa ol ->
    let g = Random.pcg 1i64u 2i64u
    let a1 = Array.random_sample_by (\() -> 0.5) 1 ra
    let (a2, g) = Array.random_sample_with g 1 ra
    let l1 = List.random_sample_by (\() -> 0.5) 1 rl
    let (l2, g) = List.random_sample_with g 1 rl
    let (l3, g) = List.random_shuffle_with g rl
    let (l4, _) = List.random_choices_with g 1 rl
    let _io1 = Array.random_sample 1 oa
    let _io2 = Array.random_choice (Array.copy ra)
    let _io3 = Array.random_choices 1 (Array.copy ra)
    let _io4 = List.random_sample 1 ol
    let _io5 = List.random_choice (List.copy rl)
    let _io6 = List.random_choices 1 (List.copy rl)
    let _io7 = List.random_shuffle (List.copy rl)
    a1.length + a2.length + l1.length + l2.length + l3.length + l4.length

def check_rec :: ref [FnBox] -> ref [|FnBox|] -> own [FnBox] -> own [|FnBox|] -> i64 = \ra rl oa ol ->
    let g = Random.pcg 1i64u 2i64u
    let a1 = Array.random_sample_by (\() -> 0.5) 1 ra
    let (a2, g) = Array.random_sample_with g 1 ra
    let l1 = List.random_sample_by (\() -> 0.5) 1 rl
    let (l2, g) = List.random_sample_with g 1 rl
    let (l3, g) = List.random_shuffle_with g rl
    let (l4, _) = List.random_choices_with g 1 rl
    let _io1 = Array.random_sample 1 oa
    let _io2 = Array.random_choice (Array.copy ra)
    let _io3 = Array.random_choices 1 (Array.copy ra)
    let _io4 = List.random_sample 1 ol
    let _io5 = List.random_choice (List.copy rl)
    let _io6 = List.random_choices 1 (List.copy rl)
    let _io7 = List.random_shuffle (List.copy rl)
    a1.length + a2.length + l1.length + l2.length + l3.length + l4.length

def main :: unit -> i32 = \() -> 0
"#,
        ),
        // F (4): Array.sort_by_mut, Array.sort_with_mut, Vec.sort_with, Vec.sort_range_with
        (
            "Array.sort_by_mut, Array.sort_with_mut, Vec.sort_with, Vec.sort_range_with (fn, ref, record)",
            r#"
def check_fn :: ref mut [(i64 -> i64)..] -> own Vec<(i64 -> i64)> -> i64 = \s v ->
    Array.sort_by_mut (\f -> f 0) s
    Array.sort_with_mut (\a b -> a 0 - b 0) s
    let v = Vec.sort_with (\a b -> a 0 - b 0) v
    let v = Vec.sort_range_with 0 1 (\a b -> a 0 - b 0) v
    Vec.len (ref v)

def check_ref :: ref mut [ref i64..] -> own Vec<ref i64> -> i64 = \s v ->
    Array.sort_by_mut (\r -> deref r) s
    Array.sort_with_mut (\a b -> deref a - deref b) s
    let v = Vec.sort_with (\a b -> deref a - deref b) v
    let v = Vec.sort_range_with 0 1 (\a b -> deref a - deref b) v
    Vec.len (ref v)

def check_rec :: ref mut [FnBox..] -> own Vec<FnBox> -> i64 = \s v ->
    Array.sort_by_mut (\b -> b.step 0) s
    Array.sort_with_mut (\a b -> a.step 0 - b.step 0) s
    let v = Vec.sort_with (\a b -> a.step 0 - b.step 0) v
    let v = Vec.sort_range_with 0 1 (\a b -> a.step 0 - b.step 0) v
    Vec.len (ref v)

def main :: unit -> i32 = \() -> 0
"#,
        ),
    ];

    for (name, body) in cases {
        let full = format!("{prelude}\n{body}");
        accepts(name, &full);
    }
}

#[test]
fn gb52_borrow_and_escape_safety_stays_rejected() {
    // Escaping a short-lived borrow into a Mutex inside Array.sort_with_mut comparer must remain E1013.
    rejects(
        "sort_with_mut comparer escaping captured-ref function into outer Mutex",
        r#"
def main :: unit -> i32 = \() ->
    let sink: Mutex<Vec<unit -> i64>> = Mutex.create (Vec.empty())
    let sink_ref = ref sink
    {
        let local = "hello";
        let local_ref = ref local;
        let mut arr = [\() -> local_ref.length, \() -> 1];
        Array.sort_with_mut (\x y ->
            Mutex.with_lock sink_ref (\v -> Vec.push_mut x v)
            x () - y ()
        ) (ref mut arr)
    }
    0
"#,
        "E1013",
    );

    // Storing a short-lived borrow via SmallVec.push_mut must remain E1013.
    rejects(
        "SmallVec.push_mut short-lived ref",
        r#"
def main :: unit -> i32 = \() ->
    let outer = "outer"
    let mut s: SmallVec<ref string, 4> = SmallVec.with_fill (ref outer)
    {
        let local = "short";
        SmallVec.push_mut (ref local) (ref mut s)
    }
    SmallVec.len (ref s) as i32
"#,
        "E1013",
    );

    // Storing a short-lived borrow via SmallVec.set_mut must remain E1013.
    rejects(
        "SmallVec.set_mut short-lived ref",
        r#"
def main :: unit -> i32 = \() ->
    let outer = "outer"
    let mut s: SmallVec<ref string, 4> = SmallVec.with_fill (ref outer)
    SmallVec.push_mut (ref outer) (ref mut s)
    {
        let local = "short";
        SmallVec.set_mut 0 (ref local) (ref mut s)
    }
    SmallVec.len (ref s) as i32
"#,
        "E1013",
    );

    // Storing a short-lived borrow via SmallVec.extend_slice must remain E1013.
    rejects(
        "SmallVec.extend_slice short-lived ref",
        r#"
def main :: unit -> i32 = \() ->
    let outer = "outer"
    let mut s: SmallVec<ref string, 2> = SmallVec.with_fill (ref outer)
    {
        let local = "short";
        let more = [ref local, ref local, ref local];
        SmallVec.extend_slice (ref more) (ref mut s)
    }
    SmallVec.len (ref s) as i32
"#,
        "E1013",
    );

    // Mutating SmallVec while holding a borrow of its element must remain E1014.
    rejects(
        "SmallVec.push_mut while borrowed",
        r#"
def main :: unit -> i32 = \() ->
    let mut s: SmallVec<(i64 -> i64), 4> = SmallVec.with_fill (\x -> x)
    SmallVec.push_mut (\x -> x + 1) (ref mut s)
    let r = SmallVec.at 0 (ref s)
    SmallVec.push_mut (\x -> x + 2) (ref mut s)
    (deref r) 1 as i32
"#,
        "E1014",
    );

    // PriorityQueue.push_mut storing a short-lived borrow must remain E1013.
    rejects(
        "PriorityQueue.push_mut short-lived ref",
        r#"
def main :: unit -> i32 = \() ->
    let mut q: PriorityQueue<ref string, i64> = PriorityQueue.empty()
    {
        let local = "short";
        PriorityQueue.push_mut (ref local) 1 (ref mut q)
    }
    PriorityQueue.len (ref q) as i32
"#,
        "E1013",
    );
}

const RUNTIME_BEHAVIOR: &str = r#"
test "repro seven functions" =
    let mut events: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.empty()
    PriorityQueue.push_mut (\x -> x + 1) 20 (ref mut events)
    PriorityQueue.push_mut (\x -> x + 10) 10 (ref mut events)
    let top_val = match PriorityQueue.pop_mut (ref mut events) with
        | Maybe.Some (f, p) -> f p
        | Maybe.None -> -1
    Test.equal (ref top_val) (ref 20i64)
    Test.equal (ref (PriorityQueue.len (ref events))) (ref 1i64)

    let mut steps: SmallVec<(i64 -> i64), 2> = SmallVec.with_fill (\x -> x)
    SmallVec.push_mut (\x -> x + 1) (ref mut steps)
    SmallVec.push_mut (\x -> x + 2) (ref mut steps)
    SmallVec.push_mut (\x -> x + 3) (ref mut steps)
    let arr = SmallVec.to_array steps
    let sum_small = arr[0] 10 + arr[1] 10 + arr[2] 10
    Test.equal (ref sum_small) (ref 36i64)

    let handlers: Map<string, (i64 -> i64)> = Map.empty()
    let handlers = Map.change "double" (\_ -> Maybe.Some (\x -> x * 2)) handlers
    let handlers = Map.change "double" (\prev ->
        match prev with
        | Maybe.Some f -> Maybe.Some (\x -> f x + 1)
        | Maybe.None -> Maybe.None) handlers
    let changed = match Map.get "double" (ref handlers) with
        | Maybe.Some f -> f 5
        | Maybe.None -> -1
    Test.equal (ref changed) (ref 11i64)

    let tea = "oolong"
    let names = HashMap.empty() |> HashMap.insert 1i64 (ref tea) |> HashMap.remove 2i64
    let got_len = match HashMap.get 1i64 (ref names) with
        | Maybe.Some s -> s.length
        | Maybe.None -> -1
    Test.equal (ref got_len) (ref 6i64)

    let fns = [|\x -> x + 1, \x -> x + 2, \x -> x + 3|]
    let taken = List.take 2 (ref fns)
    Test.equal (ref taken.length) (ref 2i64)
    Test.equal (ref (taken[1] 10)) (ref 12i64)

    let pairs = [|(\x -> x + 1, 10), (\x -> x + 2, 20)|]
    let (l_fns, l_nums) = List.unzip (ref pairs)
    Test.equal (ref (l_fns[0] 5 + l_nums[1])) (ref 26i64)

    let mut sort_fns = [\x -> x + 3, \x -> x + 1, \x -> x + 2]
    Array.sort_by_mut (\step -> step 0) (ref mut sort_fns)
    let sorted_order = sort_fns[0] 0 * 100 + sort_fns[1] 0 * 10 + sort_fns[2] 0
    Test.equal (ref sorted_order) (ref 123i64)

test "sort function elements including captured strings" =
    let mut a = [\() -> 2i64, \() -> 1i64]
    Array.sort_with_mut (\x y -> x () - y ()) (ref mut a)
    Test.equal (ref (a[0] ())) (ref 1i64)
    Test.equal (ref (a[1] ())) (ref 2i64)

    let mut b = [\() -> 2i64, \() -> 1i64]
    Array.sort_by_mut (\x -> x ()) (ref mut b)
    Test.equal (ref (b[0] ())) (ref 1i64)
    Test.equal (ref (b[1] ())) (ref 2i64)

    let long_s = "abcdef"
    let short_s = "xy"
    let long_r = ref long_s
    let short_r = ref short_s
    let mut c = [\() -> long_r.length, \() -> short_r.length]
    Array.sort_with_mut (\x y -> x () - y ()) (ref mut c)
    Test.equal (ref (c[0] ())) (ref 2i64)
    Test.equal (ref (c[1] ())) (ref 6i64)

    let mut d = [\() -> long_r.length, \() -> short_r.length]
    Array.sort_by_mut (\x -> x ()) (ref mut d)
    Test.equal (ref (d[0] ())) (ref 2i64)
    Test.equal (ref (d[1] ())) (ref 6i64)

    let v = Vec.of_array [\() -> long_r.length, \() -> short_r.length] |> Vec.sort_with (\x y -> x () - y ())
    let v_arr = Vec.to_array v
    Test.equal (ref (v_arr[0] ())) (ref 2i64)
    Test.equal (ref (v_arr[1] ())) (ref 6i64)

test "zero allocation when capacity suffices" =
    let mut q: PriorityQueue<(i64 -> i64), i64> = PriorityQueue.with_cap 8
    PriorityQueue.push_mut (\x -> x + 1) 1 (ref mut q)
    let mark_q = Alloc.snapshot ()
    PriorityQueue.push_mut (\x -> x + 2) 2 (ref mut q)
    ignore (PriorityQueue.pop_mut (ref mut q))
    PriorityQueue.push_mut (\x -> x + 3) 0 (ref mut q)
    let stats_q = Alloc.since mark_q
    Test.equal (ref stats_q.bytes) (ref 0i64)
    Test.equal (ref stats_q.allocs) (ref 0i64)

    let mut s: SmallVec<(i64 -> i64), 4> = SmallVec.with_fill (\x -> x)
    let mark_s = Alloc.snapshot ()
    SmallVec.push_mut (\x -> x + 1) (ref mut s)
    SmallVec.push_mut (\x -> x + 2) (ref mut s)
    SmallVec.set_mut 0 (\x -> x + 5) (ref mut s)
    let stats_s = Alloc.since mark_s
    Test.equal (ref stats_s.bytes) (ref 0i64)
    Test.equal (ref stats_s.allocs) (ref 0i64)
"#;

#[test]
fn gb52_runtime_behavior_native_and_wasm() {
    let module = analyze(RUNTIME_BEHAVIOR)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for (target, optimization) in [
        (Target::Native, 0),
        (Target::Native, 3),
        (Target::Wasm32, 0),
        (Target::Wasm32, 3),
    ] {
        let outcome = run_tests(
            &module,
            &TestOptions {
                target,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| panic!("{target:?} -O{optimization}: {}", error.message));
        assert_eq!(outcome.results.len(), 3);
        for result in &outcome.results {
            assert!(
                result.failure.is_none(),
                "{target:?} -O{optimization} {} failed: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}
