use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn tensor_parallel_and_tiled_gemm_preserve_exact_bits_across_shapes_and_threads() {
    let tz_source = r#"
def same_f64 :: f64 -> f64 -> bool
fn same_f64 x y =
    if Math.is_nan x then
        Math.is_nan y && Math.signbit x == Math.signbit y
    else
        x == y && Math.signbit x == Math.signbit y

def same_tensor :: ref Tensor<f64> -> ref Tensor<f64> -> bool
fn same_tensor a b =
    let va = Tensor.view a
    let vb = Tensor.view b
    if Tensor.shape (ref va) != Tensor.shape (ref vb) then false
    else
        let da = Tensor.as_array a
        let db = Tensor.as_array b
        let mut ok = true
        for i in 0 ..< da.length do
            if !(same_f64 da[i] db[i]) then ok = false
        ok

def naive_matmul_2d :: ref Tensor.View<f64> -> ref Tensor.View<f64> -> Tensor<f64>
fn naive_matmul_2d a b =
    let ash = Tensor.shape a
    let bsh = Tensor.shape b
    let m = ash[0]
    let k_len = ash[1]
    let n = bsh[1]
    let mut out = new [f64](m * n, \_ -> 0.0)
    let ad = Tensor.data a
    let bd = Tensor.data b
    let ao = Tensor.offset a
    let bo = Tensor.offset b
    let ast = Tensor.strides a
    let bst = Tensor.strides b
    for i in 0 ..< m do
        for j in 0 ..< n do
            let mut acc = 0.0
            for k in 0 ..< k_len do
                acc = acc + ad[ao + i * ast[0] + k * ast[1]] * bd[bo + k * bst[0] + j * bst[1]]
            Array.write (i * n + j) acc (ref mut out)
    Tensor.of_array [m, n] out

def naive_cholesky :: i64 -> ref [f64] -> [f64]
fn naive_cholesky n src =
    let mut l = new [f64](n * n, \_ -> 0.0)
    for i in 0 ..< n do
        for j in 0 ..= i do
            let mut s = src[i * n + j]
            for k in 0 ..< j do
                s = s - l[i * n + k] * l[j * n + k]
            if i == j then Array.write (i * n + i) (Math.sqrt s) (ref mut l)
            else Array.write (i * n + j) (s / l[j * n + j]) (ref mut l)
    l

def main :: unit -> i32
fn main _ =
    // 1. Catastrophic cancellation (1e16, 1.0, -1e16), signed zero, and non-multiple-of-tile GEMM
    let k_cancel = 67
    let m_cancel = 65
    let n_cancel = 131
    let a_cat = Matrix.init m_cancel k_cancel (\i k ->
        if k == 0 then 1.0e16
        elif k == 1 then ((i + 1) as f64)
        elif k == k_cancel - 1 then -1.0e16
        else 0.0)
    let b_cat = Matrix.init k_cancel n_cancel (\k j ->
        if k == 0 || k == 1 || k == k_cancel - 1 then 1.0 + ((j % 3) as f64) * 0.5
        else -0.0)
    let c_mul = Matrix.mul (ref a_cat) (ref b_cat)
    let c_par = Matrix.mul_parallel (ref a_cat) (ref b_cat)
    let ta = Tensor.of_matrix a_cat
    let tb = Tensor.of_matrix b_cat
    let va = Tensor.view (ref ta)
    let vb = Tensor.view (ref tb)
    let ref_c = naive_matmul_2d (ref va) (ref vb)
    let t_mul = Tensor.of_matrix c_mul
    let t_par = Tensor.of_matrix c_par
    assert (same_tensor (ref t_mul) (ref ref_c))
    assert (same_tensor (ref t_par) (ref ref_c))
    match Linalg.matmul (ref va) (ref vb) with
    | Ok lm -> assert (same_tensor (ref lm) (ref ref_c))
    | Error _ -> assert false
    match Linalg.matmul_parallel (ref va) (ref vb) with
    | Ok lmp -> assert (same_tensor (ref lmp) (ref ref_c))
    | Error _ -> assert false

    // 2. Transposed A^T and B^T strided views above both Matrix (1M / (k*n)) and Linalg (4M / (k*n))
    // parallel chunk thresholds (`m = 260, k = 192, n = 192` -> Matrix chunk = 28 rows [10 chunks],
    // Linalg chunk = 113 rows [3 chunks]), exercising multi-worker parallel GEMM execution.
    let m_par = 260
    let k_par = 192
    let n_par = 192
    let a_raw = Tensor.init [k_par, m_par] (\idx -> (((idx * 13 + 5) % 29) as f64) * 0.125 - 1.75)
    let b_raw = Tensor.init [n_par, k_par] (\idx -> (((idx * 7 + 11) % 31) as f64) * 0.25 - 2.0)
    let va_r = Tensor.view (ref a_raw)
    let vb_r = Tensor.view (ref b_raw)
    let vat = Tensor.permute [1, 0] (ref va_r)
    let vbt = Tensor.permute [1, 0] (ref vb_r)
    let ref_tr = naive_matmul_2d (ref vat) (ref vbt)
    let ma_big = Matrix.init m_par k_par (\i p -> ((((p * m_par + i) * 13 + 5) % 29) as f64) * 0.125 - 1.75)
    let mb_big = Matrix.init k_par n_par (\p j -> ((((j * k_par + p) * 7 + 11) % 31) as f64) * 0.25 - 2.0)
    let mc_seq = Tensor.of_matrix (Matrix.mul (ref ma_big) (ref mb_big))
    let mc_par = Tensor.of_matrix (Matrix.mul_parallel (ref ma_big) (ref mb_big))
    assert (same_tensor (ref mc_seq) (ref ref_tr))
    assert (same_tensor (ref mc_par) (ref ref_tr))
    let mfma_seq = Tensor.of_matrix (Matrix.mul_fma (ref ma_big) (ref mb_big))
    let mfma_par = Tensor.of_matrix (Matrix.mul_fma_parallel (ref ma_big) (ref mb_big))
    assert (same_tensor (ref mfma_seq) (ref mfma_par))
    match Linalg.matmul (ref vat) (ref vbt) with
    | Ok got -> assert (same_tensor (ref got) (ref ref_tr))
    | Error _ -> assert false
    match Linalg.matmul_parallel (ref vat) (ref vbt) with
    | Ok gotp -> assert (same_tensor (ref gotp) (ref ref_tr))
    | Error _ -> assert false

    // 3. Blocked Cholesky bit-identity against unblocked reference across boundary sizes
    for n in [1, 17, 31, 32, 33, 65] do
        let raw = new [f64](n * n, \idx ->
            let i = idx / n
            let j = idx % n
            if i == j then (n as f64) + 3.5 else (((i + j) % 11) as f64) * 0.03125)
        let ref_l = naive_cholesky n (ref raw)
        let t_in = Tensor.of_array [n, n] raw
        let v_in = Tensor.view (ref t_in)
        match Linalg.cholesky (ref v_in) with
        | Ok chol ->
            let got_l = Tensor.as_array (ref chol)
            for idx in 0 ..< got_l.length do
                assert (same_f64 got_l[idx] ref_l[idx])
        | Error _ -> assert false

    // 4. Tensor parallel ufuncs & axis reductions (>= 65,536 elements so parallel path executes!)
    let big_a = Tensor.init [260, 260] (\i -> (((i * 17) % 101) as f64) * 0.01 - 0.5)
    let big_b = Tensor.init [260, 260] (\i -> (((i * 23) % 97) as f64) * 0.01 + 0.75)
    let big_row = Tensor.init [1, 260] (\j -> ((j % 19) as f64) * 0.125 + 0.5)
    let big_row1d = Tensor.init [260] (\j -> ((j % 19) as f64) * 0.125 + 0.5)
    let big_col = Tensor.init [260, 1] (\i -> ((i % 23) as f64) * 0.125 + 0.25)
    let big_one = Tensor.init [1] (\_ -> 1.75)
    let big_wide = Tensor.init [260, 268] (\i -> (((i * 29) % 89) as f64) * 0.02 + 0.5)
    let vba = Tensor.view (ref big_a)
    let vbb = Tensor.view (ref big_b)
    let vbr = Tensor.view (ref big_row)
    let vbr1 = Tensor.view (ref big_row1d)
    let vbc = Tensor.view (ref big_col)
    let vbo = Tensor.view (ref big_one)
    let vbw_raw = Tensor.view (ref big_wide)
    let vbnarrow = Tensor.narrow 1 0 260 (ref vbw_raw)
    let vbt_view = Tensor.permute [1, 0] (ref vbb)
    let vbflip = Tensor.flip (ref vbb)
    assert (same_tensor (ref (Tensor.exp (ref vba))) (ref (Tensor.exp_parallel (ref vba))))
    assert (same_tensor (ref (Tensor.sin (ref vba))) (ref (Tensor.sin_parallel (ref vba))))
    assert (same_tensor (ref (Tensor.cos (ref vba))) (ref (Tensor.cos_parallel (ref vba))))
    assert (same_tensor (ref (Tensor.log (ref vbb))) (ref (Tensor.log_parallel (ref vbb))))
    assert (same_tensor (ref (Tensor.sqrt (ref vbb))) (ref (Tensor.sqrt_parallel (ref vbb))))

    // PR76: verify add/sub/mul/div/add_into/fma serial, parallel, and operators match map2/map3 bit-for-bit
    // across same, row, col, scalar, narrow, transposed, negative-stride, and left-broadcast shapes
    // (260 does not divide 65,536 so chunk boundaries split rows mid-way).
    let check_bin = \lhs rhs ->
        let ref_add = Result.get (Tensor.map2 (\x y -> x + y) lhs rhs)
        let ref_sub = Result.get (Tensor.map2 (\x y -> x - y) lhs rhs)
        let ref_mul = Result.get (Tensor.map2 (\x y -> x * y) lhs rhs)
        let ref_div = Result.get (Tensor.map2 (\x y -> x / y) lhs rhs)
        assert (same_tensor (ref (Result.get (Tensor.add lhs rhs))) (ref ref_add))
        assert (same_tensor (ref (Result.get (Tensor.add_parallel lhs rhs))) (ref ref_add))
        assert (same_tensor (ref (lhs + rhs)) (ref ref_add))
        assert (same_tensor (ref (Result.get (Tensor.sub lhs rhs))) (ref ref_sub))
        assert (same_tensor (ref (Result.get (Tensor.sub_parallel lhs rhs))) (ref ref_sub))
        assert (same_tensor (ref (lhs - rhs)) (ref ref_sub))
        assert (same_tensor (ref (Result.get (Tensor.mul lhs rhs))) (ref ref_mul))
        assert (same_tensor (ref (Result.get (Tensor.mul_parallel lhs rhs))) (ref ref_mul))
        assert (same_tensor (ref (lhs * rhs)) (ref ref_mul))
        assert (same_tensor (ref (Result.get (Tensor.div lhs rhs))) (ref ref_div))
        assert (same_tensor (ref (Result.get (Tensor.div_parallel lhs rhs))) (ref ref_div))
        assert (same_tensor (ref (lhs / rhs)) (ref ref_div))
        let mut dst_buf = new [f64](260 * 260, \_ -> 0.0)
        let mut dst_mut = Tensor.borrow_mut [260, 260] (ref mut dst_buf)
        let _ = Result.get (Tensor.add_into_parallel lhs rhs (ref mut dst_mut))
        let expected_add = Tensor.as_array (ref ref_add)
        for i in 0 ..< dst_buf.length do
            assert (same_f64 dst_buf[i] expected_add[i])

    let check_fma = \fa fb fc ->
        let ref_fma = Result.get (Tensor.map3 (\x y z -> Math.fma x y z) fa fb fc)
        assert (same_tensor (ref (Result.get (Tensor.fma fa fb fc))) (ref ref_fma))
        assert (same_tensor (ref (Result.get (Tensor.fma_parallel fa fb fc))) (ref ref_fma))

    check_bin (ref vba) (ref vbb)
    check_bin (ref vba) (ref vbr)
    check_bin (ref vba) (ref vbr1)
    check_bin (ref vba) (ref vbc)
    check_bin (ref vba) (ref vbo)
    check_bin (ref vba) (ref vbnarrow)
    check_bin (ref vba) (ref vbt_view)
    check_bin (ref vba) (ref vbflip)
    check_bin (ref vbr) (ref vbb)
    check_bin (ref vbc) (ref vbb)
    check_bin (ref vbo) (ref vbb)

    check_fma (ref vba) (ref vbb) (ref vba)
    check_fma (ref vba) (ref vbr1) (ref vba)
    check_fma (ref vba) (ref vbc) (ref vba)
    check_fma (ref vba) (ref vbo) (ref vba)
    check_fma (ref vba) (ref vbnarrow) (ref vba)
    check_fma (ref vba) (ref vbt_view) (ref vba)
    check_fma (ref vba) (ref vbflip) (ref vba)
    check_fma (ref vbo) (ref vbb) (ref vbr)
    check_fma (ref vbr) (ref vbo) (ref vbc)
    check_fma (ref vbc) (ref vbo) (ref vbr)

    // 3D broadcast (>= 65,536 elements, rank >= 3 odometer carry across chunk boundaries)
    let big3 = Tensor.init [16, 17, 260] (\i -> (((i * 11) % 71) as f64) * 0.05 + 0.5)
    let mid3 = Tensor.init [1, 17, 1] (\i -> ((i % 7) as f64) * 0.25 + 1.0)
    let row3 = Tensor.init [1, 1, 260] (\i -> ((i % 13) as f64) * 0.125 + 0.25)
    let vb3 = Tensor.view (ref big3)
    let vm3 = Tensor.view (ref mid3)
    let vr3 = Tensor.view (ref row3)
    let ref3_add = Result.get (Tensor.map2 (\x y -> x + y) (ref vb3) (ref vm3))
    assert (same_tensor (ref (Result.get (Tensor.add (ref vb3) (ref vm3)))) (ref ref3_add))
    assert (same_tensor (ref (Result.get (Tensor.add_parallel (ref vb3) (ref vm3)))) (ref ref3_add))
    let ref3_fma = Result.get (Tensor.map3 (\x y z -> Math.fma x y z) (ref vb3) (ref vm3) (ref vr3))
    assert (same_tensor (ref (Result.get (Tensor.fma (ref vb3) (ref vm3) (ref vr3)))) (ref ref3_fma))
    assert (same_tensor (ref (Result.get (Tensor.fma_parallel (ref vb3) (ref vm3) (ref vr3)))) (ref ref3_fma))

    // Empty broadcast shapes: [0, 3] with [3], and [3, 0] with [1] (must not index operand data[offset])
    let empty03: Tensor<f64> = Tensor.of_array [0, 3] []
    let vec3 = Tensor.of_array [3] [1.0, 2.0, 3.0]
    let empty30: Tensor<f64> = Tensor.of_array [3, 0] []
    let ve03 = Tensor.view (ref empty03)
    let vv3 = Tensor.view (ref vec3)
    let ve30 = Tensor.view (ref empty30)
    let r_e03_a = Result.get (Tensor.add (ref ve03) (ref vv3))
    let r_e03_op = (ref ve03) + (ref vv3)
    let r_e03_s = Result.get (Tensor.sub (ref ve03) (ref vv3))
    let r_e03_m = Result.get (Tensor.mul (ref ve03) (ref vv3))
    let r_e03_d = Result.get (Tensor.div (ref ve03) (ref vv3))
    let r_e03_f = Result.get (Tensor.fma (ref ve03) (ref vv3) (ref ve03))
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_a)))) == [0, 3] && (Tensor.as_array (ref r_e03_a)).length == 0)
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_op)))) == [0, 3] && (Tensor.as_array (ref r_e03_op)).length == 0)
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_s)))) == [0, 3] && Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_m)))) == [0, 3])
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_d)))) == [0, 3] && Array.copy (Tensor.shape (ref (Tensor.view (ref r_e03_f)))) == [0, 3])
    let r_e30_a = Result.get (Tensor.add (ref ve30) (ref vbo))
    let r_e30_op = (ref ve30) - (ref vbo)
    let r_e30_m = (ref ve30) * (ref vbo)
    let r_e30_d = (ref ve30) / (ref vbo)
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e30_a)))) == [3, 0] && (Tensor.as_array (ref r_e30_a)).length == 0)
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e30_op)))) == [3, 0] && Array.copy (Tensor.shape (ref (Tensor.view (ref r_e30_m)))) == [3, 0])
    assert (Array.copy (Tensor.shape (ref (Tensor.view (ref r_e30_d)))) == [3, 0])

    let mut buf1 = new [f64](260 * 260, \_ -> 0.0)
    let mut buf2 = new [f64](260 * 260, \_ -> 0.0)
    let mut m1 = Tensor.borrow_mut [260, 260] (ref mut buf1)
    let mut m2 = Tensor.borrow_mut [260, 260] (ref mut buf2)
    let _ = Tensor.add_into (ref vba) (ref vbb) (ref mut m1)
    let _ = Tensor.add_into_parallel (ref vba) (ref vbb) (ref mut m2)
    for i in 0 ..< buf1.length do
        assert (same_f64 buf1[i] buf2[i])
    assert (same_tensor (ref (Tensor.sum_axis 0 (ref vba))) (ref (Tensor.sum_axis_parallel 0 (ref vba))))
    assert (same_tensor (ref (Tensor.sum_axis 1 (ref vba))) (ref (Tensor.sum_axis_parallel 1 (ref vba))))
    let vba_t = Tensor.permute [1, 0] (ref vba)
    assert (same_tensor (ref (Tensor.sum_axis 0 (ref vba_t))) (ref (Tensor.sum_axis_parallel 0 (ref vba_t))))
    0
"#;
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri-tensor-accel-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let main_path = dir.join("Main.tz");
    fs::write(&main_path, tz_source).unwrap();
    let exe = dir.join(if cfg!(windows) { "accel.exe" } else { "accel" });
    let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args([
            "build",
            main_path.to_str().unwrap(),
            "-O2",
            "-o",
            exe.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    for procs in ["1", "4"] {
        let out = Command::new(&exe)
            .env("TSUZURI_MAXPROCS", procs)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "TSUZURI_MAXPROCS={procs} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
