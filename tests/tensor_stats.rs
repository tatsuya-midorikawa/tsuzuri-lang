use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn scratch_dir(prefix: &str) -> std::path::PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/scratch/tensor-stats")
        .join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
}

fn run_tz_test(source: &str) {
    let root = scratch_dir("suite");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Main.tz"), source).unwrap();
    std::fs::write(
        root.join("Tsuzuri.toml"),
        "[package]\nname = \"tensor-stats\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["test", root.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        out.status.success(),
        "tsuzuri test failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_tz_traps(name: &str, body: &str) {
    let root = scratch_dir(name);
    std::fs::create_dir_all(&root).unwrap();
    let src = format!(
        "using std\ntest \"{name}\" =\n    {body}\n    Test.is_true true\n\ndef main :: unit -> i32 = \\() -> 0i32\n"
    );
    std::fs::write(root.join("Main.tz"), src).unwrap();
    std::fs::write(
        root.join("Tsuzuri.toml"),
        "[package]\nname = \"tensor-trap\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["test", root.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success() && combined.contains("trapped"),
        "expected runtime assertion trap in `{name}`, got status={:?}\noutput:\n{combined}",
        out.status
    );
}

#[test]
fn reductions_nan_variants_and_signed_zero_match() {
    let src = r#"using std

test "reductions_and_nan" =
    let m = Tensor.of_array [2, 3] [1, 2, 3, 4, 5, 6]
    let mv = Tensor.view (ref m)
    assert (Tensor.sum (ref mv) == 21)
    assert (Tensor.to_array (Tensor.sum_axis 0 (ref mv)) == [5, 7, 9])
    assert (Tensor.to_array (Tensor.sum_axis (-1) (ref mv)) == [6, 15])
    let sk = Tensor.sum_with (Tensor.AxisOptions { axis: 1, keepdims: true }) (ref mv)
    let skv = Tensor.view (ref sk)
    assert (Tensor.shape (ref skv) == [2, 1])
    assert (Tensor.to_array sk == [6, 15])

    // Multi-axis and non-contiguous transposed view
    let c3 = Tensor.of_array [2, 2, 2] [1, 2, 3, 4, 5, 6, 7, 8]
    let c3v = Tensor.view (ref c3)
    assert (Tensor.to_array (Tensor.sum_axes (Tensor.AxesOptions { axes: [0, 2], keepdims: false }) (ref c3v)) == [14, 22])
    assert (Tensor.to_array (Tensor.prod_axes (Tensor.AxesOptions { axes: [1, 2], keepdims: false }) (ref c3v)) == [24, 1680])
    let tr = Tensor.transpose (ref mv)
    assert (Tensor.to_array (Tensor.sum_axis 0 (ref tr)) == [6, 15])
    assert (Tensor.to_array (Tensor.sum_axis 1 (ref tr)) == [5, 7, 9])

    // Kahan compensated sum
    let kt = Tensor.of_array [4] [1.0, 1e100, 1.0, -1e100]
    let ktv = Tensor.view (ref kt)
    assert (Tensor.sum_kahan (ref ktv) == 2.0)

    // Mean, weighted average, variance, std, ddof >= n -> NaN
    let ft = Tensor.of_array [2, 2] [1.0, 3.0, 2.0, 6.0]
    let ftv = Tensor.view (ref ft)
    assert (Tensor.mean (ref ftv) == 3.0)
    assert (Tensor.to_array (Tensor.mean_axis 1 (ref ftv)) == [2.0, 4.0])
    let w = Tensor.of_array [2] [1.0, 3.0]
    let wv = Tensor.view (ref w)
    assert (Tensor.to_array (Tensor.average_axis 1 (ref wv) (ref ftv)) == [2.5, 5.0])
    assert (Tensor.to_array (Tensor.var_axis 1 (ref ftv)) == [1.0, 4.0])
    assert (Tensor.to_array (Tensor.std_axis 1 (ref ftv)) == [1.0, 2.0])
    let v_ddof1 = Tensor.var_with (Tensor.VarianceOptions { axis: Maybe.Some 1, keepdims: false, ddof: 1 }) (ref ftv)
    assert (Tensor.to_array v_ddof1 == [2.0, 8.0])
    let v_ddof_hi = Tensor.var_with (Tensor.VarianceOptions { axis: Maybe.None, keepdims: false, ddof: 4 }) (ref ftv)
    assert (Math.is_nan (Tensor.as_array (ref v_ddof_hi))[0])

    // Signed zero & NaN propagation in min / max / argmin / argmax
    let sz = Tensor.of_array [2] [0.0, -0.0]
    let szv = Tensor.view (ref sz)
    assert (Math.signbit (Tensor.min (ref szv)))
    assert (!(Math.signbit (Tensor.max (ref szv))))

    let wnan = Tensor.of_array [4] [3.0, 0.0 / 0.0, 1.0, 0.0 / 0.0]
    let wnanv = Tensor.view (ref wnan)
    assert (Math.is_nan (Tensor.min (ref wnanv)))
    assert (Math.is_nan (Tensor.max (ref wnanv)))
    assert (Tensor.argmin (ref wnanv) == 1)
    assert (Tensor.argmax (ref wnanv) == 1)
    assert (Tensor.nansum (ref wnanv) == 4.0)
    assert (Tensor.nanprod (ref wnanv) == 3.0)
    assert (Tensor.nanmean (ref wnanv) == 2.0)
    assert (Tensor.nanvar (ref wnanv) == 1.0)
    assert (Tensor.nanstd (ref wnanv) == 1.0)
    assert (Tensor.nanmin (ref wnanv) == 1.0)
    assert (Tensor.nanmax (ref wnanv) == 3.0)
    assert (Tensor.nanargmin (ref wnanv) == 2)
    assert (Tensor.nanargmax (ref wnanv) == 0)

    let allnan = Tensor.of_array [2] [0.0 / 0.0, 0.0 / 0.0]
    let allnanv = Tensor.view (ref allnan)
    assert (Tensor.nansum (ref allnanv) == 0.0)
    assert (Tensor.nanprod (ref allnanv) == 1.0)
    assert (Math.is_nan (Tensor.nanmean (ref allnanv)))
    assert (Math.is_nan (Tensor.nanmin (ref allnanv)))
    assert (Math.is_nan (Tensor.nanmax (ref allnanv)))

    // Boolean & count_nonzero
    let bt = Tensor.of_array [2, 2] [true, true, true, false]
    let btv = Tensor.view (ref bt)
    assert (!(Tensor.all (ref btv)))
    assert (Tensor.any (ref btv))
    assert (Tensor.to_array (Tensor.all_axis 1 (ref btv)) == [true, false])
    assert (Tensor.to_array (Tensor.any_axis 0 (ref btv)) == [true, true])
    let cnz = Tensor.of_array [4] [0.0, -0.0, 2.5, 0.0 / 0.0]
    let cnzv = Tensor.view (ref cnz)
    assert (Tensor.count_nonzero (ref cnzv) == 2)
    Test.is_true true

def main :: unit -> i32 = \() -> 0i32
"#;
    run_tz_test(src);
}

#[test]
fn cumulative_diff_gradient_trapezoid_convolve_and_interp_match() {
    let src = r#"using std

test "cumulative_diff_convolve_interp" =
    let t = Tensor.of_array [2, 3] [1, 2, 4, 3, 5, 9]
    let tv = Tensor.view (ref t)
    assert (Tensor.to_array (Tensor.cumsum 1 (ref tv)) == [1, 3, 7, 3, 8, 17])
    assert (Tensor.to_array (Tensor.cumsum_flat (ref tv)) == [1, 3, 7, 10, 15, 24])
    assert (Tensor.to_array (Tensor.cumprod 1 (ref tv)) == [1, 2, 8, 3, 15, 135])
    assert (Tensor.to_array (Tensor.diff 1 (ref tv)) == [1, 2, 2, 4])
    assert (Tensor.to_array (Tensor.diff_n 2 1 (ref tv)) == [1, 2])
    assert (Tensor.to_array (Tensor.ediff1d (ref tv)) == [1, 2, -1, 2, 4])

    let nt = Tensor.of_array [3] [2.0, 0.0 / 0.0, 3.0]
    let ntv = Tensor.view (ref nt)
    assert (Tensor.to_array (Tensor.nancumsum 0 (ref ntv)) == [2.0, 2.0, 5.0])
    assert (Tensor.to_array (Tensor.nancumprod 0 (ref ntv)) == [2.0, 2.0, 6.0])

    let quad = Tensor.of_array [4] [0.0, 1.0, 4.0, 9.0]
    let qv = Tensor.view (ref quad)
    assert (Tensor.to_array (Tensor.gradient 1.0 0 (ref qv)) == [1.0, 2.0, 4.0, 5.0])
    let trap1 = Tensor.trapezoid 1.0 0 (ref qv)
    let trap1v = Tensor.view (ref trap1)
    assert (Tensor.sum (ref trap1v) == 9.5)
    let x_pts = Tensor.of_array [3] [0.0, 1.0, 3.0]
    let y_pts = Tensor.of_array [3] [1.0, 2.0, 6.0]
    let xpv = Tensor.view (ref x_pts)
    let ypv = Tensor.view (ref y_pts)
    let trap2 = Tensor.trapezoid_x 0 (ref xpv) (ref ypv)
    let trap2v = Tensor.view (ref trap2)
    assert (Tensor.sum (ref trap2v) == 9.5)

    let sig = Tensor.of_array [3] [1.0, 2.0, 3.0]
    let ker = Tensor.of_array [3] [0.0, 1.0, 0.5]
    let sv = Tensor.view (ref sig)
    let kv = Tensor.view (ref ker)
    assert (Tensor.to_array (Tensor.convolve Tensor.ConvolveMode.Full (ref sv) (ref kv)) == [0.0, 1.0, 2.5, 4.0, 1.5])
    assert (Tensor.to_array (Tensor.convolve Tensor.ConvolveMode.Same (ref sv) (ref kv)) == [1.0, 2.5, 4.0])
    assert (Tensor.to_array (Tensor.convolve Tensor.ConvolveMode.Valid (ref sv) (ref kv)) == [2.5])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Full (ref sv) (ref kv)) == [0.5, 2.0, 3.5, 3.0, 0.0])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref sv) (ref kv)) == [2.0, 3.5, 3.0])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Valid (ref sv) (ref kv)) == [3.5])

    // GB68: correlate Same with shorter even-length left matches np.correlate reversal symmetry
    let c_short = Tensor.of_array [2] [2, 3]
    let c_long = Tensor.of_array [3] [1, 100, 10000]
    let csv = Tensor.view (ref c_short)
    let clv = Tensor.view (ref c_long)
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Full (ref csv) (ref clv)) == [20000, 30200, 302, 3])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Full (ref clv) (ref csv)) == [3, 302, 30200, 20000])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref csv) (ref clv)) == [30200, 302, 3])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref clv) (ref csv)) == [3, 302, 30200])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Valid (ref csv) (ref clv)) == [30200, 302])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Valid (ref clv) (ref csv)) == [302, 30200])
    for m in 1i64 ..= 6 do
        for n in 1i64 ..= 6 do
            if m != n || m % 2 == 1 then
                let a = Tensor.init [m] (\i -> i + 2)
                let v = Tensor.init [n] (\i -> 10 * i + 1)
                let av = Tensor.view (ref a)
                let vv = Tensor.view (ref v)
                let fwd = Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref av) (ref vv))
                let bwd = Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref vv) (ref av))
                assert (fwd == Array.rev (ref bwd))

    let qx = Tensor.of_array [5] [-1.0, 0.5, 2.0, 5.0, 0.0 / 0.0]
    let qxv = Tensor.view (ref qx)
    let interp_res = Tensor.to_array (Tensor.interp (ref xpv) (ref ypv) (ref qxv))
    assert (interp_res[0] == 1.0 && interp_res[1] == 1.5 && interp_res[2] == 4.0 && interp_res[3] == 6.0 && Math.is_nan interp_res[4])
    let extrap_res = Tensor.to_array (Tensor.interp_extrap (-10.0) 99.0 (ref xpv) (ref ypv) (ref qxv))
    assert (extrap_res[0] == (-10.0) && extrap_res[3] == 99.0)
    Test.is_true true

def main :: unit -> i32 = \() -> 0i32
"#;
    run_tz_test(src);
}

#[test]
fn quantiles_histograms_cov_sorting_and_set_ops_match() {
    let src = r#"using std

test "quantiles_histograms_cov_sorting_set_ops" =
    let s = Tensor.of_array [4] [40.0, 10.0, 30.0, 20.0]
    let sv = Tensor.view (ref s)
    assert (Tensor.median (ref sv) == 25.0)
    assert (Tensor.percentile 25.0 (ref sv) == 17.5)
    assert (Tensor.to_array (Tensor.quantile_with (Tensor.QuantileOptions { method: Tensor.QuantileMethod.Lower, axis: Maybe.None, keepdims: false }) 0.25 (ref sv)) == [10.0])
    assert (Tensor.to_array (Tensor.quantile_with (Tensor.QuantileOptions { method: Tensor.QuantileMethod.Higher, axis: Maybe.None, keepdims: false }) 0.25 (ref sv)) == [20.0])
    assert (Tensor.to_array (Tensor.quantile_with (Tensor.QuantileOptions { method: Tensor.QuantileMethod.Midpoint, axis: Maybe.None, keepdims: false }) 0.25 (ref sv)) == [15.0])
    // Nearest ties-to-even: n=4 -> v = 0.5 * 3 = 1.5 -> lo=1 (odd) -> ceil=2 -> sorted[2] = 30.0
    assert (Tensor.to_array (Tensor.quantile_with (Tensor.QuantileOptions { method: Tensor.QuantileMethod.Nearest, axis: Maybe.None, keepdims: false }) 0.5 (ref sv)) == [30.0])

    // Histograms, bincount, digitize (increasing & decreasing)
    let h_in = Tensor.of_array [5] [0.0, 0.5, 1.0, 1.5, 2.0]
    let (h_cnt, h_edg) = Tensor.histogram 2 (ref (Tensor.view (ref h_in)))
    assert (Tensor.to_array h_cnt == [2, 3])
    assert (Tensor.to_array h_edg == [0.0, 1.0, 2.0])

    let const_in = Tensor.of_array [3] [5.0, 5.0, 5.0]
    let (c_cnt, c_edg) = Tensor.histogram 2 (ref (Tensor.view (ref const_in)))
    assert (Tensor.to_array c_cnt == [0, 3])
    assert (Tensor.to_array c_edg == [4.5, 5.0, 5.5])

    let bc_in = Tensor.of_array [5] [0, 2, 2, 4, 0]
    assert (Tensor.to_array (Tensor.bincount 6 (ref (Tensor.view (ref bc_in)))) == [2, 0, 2, 0, 1, 0])

    let bins_inc = Tensor.of_array [3] [0.0, 1.0, 2.0]
    let bins_dec = Tensor.of_array [3] [2.0, 1.0, 0.0]
    let dx = Tensor.of_array [4] [-0.5, 0.0, 1.0, 2.5]
    assert (Tensor.to_array (Tensor.digitize false (ref (Tensor.view (ref bins_inc))) (ref (Tensor.view (ref dx)))) == [0, 1, 2, 3])
    assert (Tensor.to_array (Tensor.digitize true (ref (Tensor.view (ref bins_inc))) (ref (Tensor.view (ref dx)))) == [0, 0, 1, 3])
    assert (Tensor.to_array (Tensor.digitize false (ref (Tensor.view (ref bins_dec))) (ref (Tensor.view (ref dx)))) == [3, 2, 1, 0])
    assert (Tensor.to_array (Tensor.digitize true (ref (Tensor.view (ref bins_dec))) (ref (Tensor.view (ref dx)))) == [3, 3, 2, 0])
    let limits = Tensor.of_array [4] [90, 80, 70, 60]
    let scores = Tensor.of_array [7] [95, 90, 89, 80, 70, 60, 59]
    assert (Tensor.to_array (Tensor.digitize false (ref (Tensor.view (ref limits))) (ref (Tensor.view (ref scores)))) == [0, 0, 1, 1, 2, 3, 4])
    assert (Tensor.to_array (Tensor.digitize true (ref (Tensor.view (ref limits))) (ref (Tensor.view (ref scores)))) == [0, 1, 1, 2, 3, 4, 4])

    // Covariance & correlation (including zero-variance row -> NaN)
    let cm = Tensor.of_array [2, 3] [0.0, 1.0, 2.0, 4.0, 2.0, 0.0]
    let cmv = Tensor.view (ref cm)
    assert (Tensor.to_array (Tensor.cov (ref cmv)) == [1.0, -2.0, -2.0, 4.0])
    assert (Tensor.to_array (Tensor.corrcoef (ref cmv)) == [1.0, -1.0, -1.0, 1.0])
    let zvar = Tensor.of_array [2, 3] [1.0, 1.0, 1.0, 1.0, 2.0, 3.0]
    let zcorr = Tensor.to_array (Tensor.corrcoef (ref (Tensor.view (ref zvar))))
    assert (Math.is_nan zcorr[0] && Math.is_nan zcorr[1] && zcorr[3] == 1.0)

    // Stable sort, argsort with NaN at end, lexsort, partition/argpartition, searchsorted, unique & set ops
    let fsort = Tensor.of_array [5] [2.0, 0.0 / 0.0, 1.0, 2.0, -1.0]
    let fsv = Tensor.view (ref fsort)
    let s_out = Tensor.to_array (Tensor.sort 0 (ref fsv))
    assert (s_out[0] == (-1.0) && s_out[1] == 1.0 && s_out[2] == 2.0 && s_out[3] == 2.0 && Math.is_nan s_out[4])
    assert (Tensor.to_array (Tensor.argsort 0 (ref fsv)) == [4, 2, 0, 3, 1])

    let keys = Tensor.of_array [2, 4] [2, 1, 1, 2, 10, 20, 10, 10]
    assert (Tensor.to_array (Tensor.lexsort (ref (Tensor.view (ref keys)))) == [2, 0, 3, 1])

    let p_in = Tensor.of_array [7] [9, 3, 7, 3, 1, 8, 5]
    let pv = Tensor.view (ref p_in)
    let part = Tensor.to_array (Tensor.partition 3 0 (ref pv))
    assert (part[3] == 5)
    for i in 0i64 ..< 3 do assert (part[i] <= 5)
    for i in 4i64 ..< 7 do assert (part[i] >= 5)
    let apart = Tensor.to_array (Tensor.argpartition (-2) 0 (ref pv))
    assert ((Tensor.as_array (ref p_in))[apart[5]] == 8)

    let ss_base = Tensor.of_array [4] [10, 20, 20, 30]
    let ss_q = Tensor.of_array [3] [5, 20, 35]
    assert (Tensor.to_array (Tensor.searchsorted Tensor.SearchSide.Left (ref (Tensor.view (ref ss_base))) (ref (Tensor.view (ref ss_q)))) == [0, 1, 4])
    assert (Tensor.to_array (Tensor.searchsorted Tensor.SearchSide.Right (ref (Tensor.view (ref ss_base))) (ref (Tensor.view (ref ss_q)))) == [0, 3, 4])

    let u_in = Tensor.of_array [6] [2.0, 0.0 / 0.0, 1.0, 2.0, 0.0 / 0.0, 1.0]
    let uf = Tensor.unique_full (ref (Tensor.view (ref u_in)))
    let uv = Tensor.as_array (ref uf.values)
    assert (uv.length == 3 && uv[0] == 1.0 && uv[1] == 2.0 && Math.is_nan uv[2])
    assert (Tensor.to_array uf.indices == [2, 0, 1])
    assert (Tensor.to_array uf.counts == [2, 2, 2])
    assert (Tensor.to_array uf.inverse == [1, 2, 0, 1, 2, 0])

    let sa = Tensor.of_array [4] [4, 1, 2, 2]
    let sb = Tensor.of_array [3] [2, 3, 4]
    let sav = Tensor.view (ref sa)
    let sbv = Tensor.view (ref sb)
    assert (Tensor.to_array (Tensor.isin (ref sbv) (ref sav)) == [true, false, true, true])
    assert (Tensor.to_array (Tensor.intersect1d (ref sav) (ref sbv)) == [2, 4])
    assert (Tensor.to_array (Tensor.union1d (ref sav) (ref sbv)) == [1, 2, 3, 4])
    assert (Tensor.to_array (Tensor.setdiff1d (ref sav) (ref sbv)) == [1])
    assert (Tensor.to_array (Tensor.setxor1d (ref sav) (ref sbv)) == [1, 3])
    Test.is_true true

def main :: unit -> i32 = \() -> 0i32
"#;
    run_tz_test(src);
}

#[test]
fn invalid_inputs_and_empty_extrema_trap_cleanly() {
    assert_tz_traps(
        "empty_min",
        "let t: Tensor<i64> = Tensor.of_array [0] []\n    let tv = Tensor.view (ref t)\n    let _ = Tensor.min (ref tv)",
    );
    assert_tz_traps(
        "all_nan_nanargmin",
        "let t = Tensor.of_array [2] [0.0 / 0.0, 0.0 / 0.0]\n    let tv = Tensor.view (ref t)\n    let _ = Tensor.nanargmin (ref tv)",
    );
    assert_tz_traps(
        "duplicate_axes",
        "let t = Tensor.of_array [2, 2] [1, 2, 3, 4]\n    let tv = Tensor.view (ref t)\n    let _ = Tensor.sum_axes (Tensor.AxesOptions { axes: [0, -2], keepdims: false }) (ref tv)",
    );
    assert_tz_traps(
        "quantile_out_of_range",
        "let t = Tensor.of_array [2] [1.0, 2.0]\n    let tv = Tensor.view (ref t)\n    let _ = Tensor.quantile 1.5 (ref tv)",
    );
    assert_tz_traps(
        "negative_bincount",
        "let t = Tensor.of_array [2] [1, -1]\n    let tv = Tensor.view (ref t)\n    let _ = Tensor.bincount 0 (ref tv)",
    );
    assert_tz_traps(
        "zero_weight_average",
        "let w = Tensor.of_array [2] [1.0, -1.0]\n    let x = Tensor.of_array [2] [2.0, 4.0]\n    let wv = Tensor.view (ref w)\n    let xv = Tensor.view (ref x)\n    let _ = Tensor.average (ref wv) (ref xv)",
    );
}

#[test]
fn wasm_o0_and_o3_reductions_quantiles_convolve_and_sorting_match_native() {
    let src = r#"export def verify_wasm :: own i64 -> i64
fn verify_wasm seed =
    let m = Tensor.of_array [2, 3] [3.0, 1.0, 2.0, 6.0, 4.0, 5.0]
    let mv = Tensor.view (ref m)
    let med = Tensor.median (ref mv)
    let wnan = Tensor.of_array [4] [2.0, 0.0 / 0.0, 1.0, 3.0]
    let wnv = Tensor.view (ref wnan)
    let nmean = Tensor.nanmean (ref wnv)
    let sorted = Tensor.to_array (Tensor.sort 0 (ref wnv))
    let q = Tensor.quantile 0.5 (ref mv)
    let u = Tensor.to_array (Tensor.unique (ref wnv))
    let sig = Tensor.of_array [3] [1.0, 2.0, 3.0]
    let ker = Tensor.of_array [2] [1.0, 0.5]
    let sv = Tensor.view (ref sig)
    let kv = Tensor.view (ref ker)
    let cv = Tensor.to_array (Tensor.convolve Tensor.ConvolveMode.Valid (ref sv) (ref kv))
    if med == 3.5 && nmean == 2.0 && q == 3.5 && sorted[0] == 1.0 && Math.is_nan sorted[3] && u.length == 4 && Math.is_nan u[3] && cv == [2.5, 4.0] then 42 + seed
    else 0

verify_wasm 0
"#;
    for opt in ["-O0", "-O3"] {
        let root = scratch_dir("wasm");
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("Main.tz");
        std::fs::write(&src_path, src).unwrap();
        let wasm_path = root.join("out.wasm");
        let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args([
                "build",
                opt,
                "--target",
                "wasm32-unknown-unknown",
                src_path.to_str().unwrap(),
                "-o",
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let js = format!(
            "const fs = require('node:fs');\n\
             const bytes = fs.readFileSync({});\n\
             const imports = {{ tsuzuri_trap: {{ trap: () => {{ throw new Error('wasm trap'); }} }} }};\n\
             WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{\n\
               const res = instance.exports.tz_verify_wasm(0n);\n\
               if (BigInt(res) !== 42n) {{ console.error('got', res, Object.keys(instance.exports)); process.exit(1); }}\n\
             }}).catch(e => {{ console.error(e); process.exit(1); }});",
            serde_json::to_string(wasm_path.to_str().unwrap()).unwrap()
        );
        let run = Command::new("node").args(["-e", &js]).output().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            run.status.success(),
            "wasm run {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn gb57_quantile_positions_interpolation_and_f16_linspace() {
    run_tz_test(
        r#"using std

test "gb57_f16_large_median_and_quantile_positions" =
    for n in [2000, 2050, 4000, 65530, 70000] do
        let t: Tensor<f16> = Tensor.init [n] (\i -> (i % 10) as f16)
        let v = Tensor.view (ref t)
        assert (Tensor.median (ref v) == (4.5 as f16))
        assert (Tensor.nanmedian (ref v) == (4.5 as f16))
        assert (Tensor.quantile (0.25 as f16) (ref v) == (2.0 as f16))

    // Rounding edge cases when position is computed in f64 vs f16/f32
    let t4096: Tensor<f16> = Tensor.init [4096] (\i -> i as f16)
    let v4096 = Tensor.view (ref t4096)
    let lower_opts = Tensor.QuantileOptions { method: Tensor.QuantileMethod.Lower, axis: Maybe.None, keepdims: false }
    let nearest_opts = Tensor.QuantileOptions { method: Tensor.QuantileMethod.Nearest, axis: Maybe.None, keepdims: false }
    let q_lower: f16 = (1.0 / 4096.0) as f16
    let q_nearest: f16 = (3.0 / 8192.0) as f16
    assert (Tensor.to_array (Tensor.quantile_with lower_opts q_lower (ref v4096)) == [0.0 as f16])
    assert (Tensor.to_array (Tensor.quantile_with nearest_opts q_nearest (ref v4096)) == [1.0 as f16])

    // Exact-index f32 keeps original element-type computation: 11 elements, q=0.1f32, Higher -> 1.0f32
    let t11: Tensor<f32> = Tensor.init [11] (\i -> i as f32)
    let v11 = Tensor.view (ref t11)
    let higher_opts = Tensor.QuantileOptions { method: Tensor.QuantileMethod.Higher, axis: Maybe.None, keepdims: false }
    assert (Tensor.to_array (Tensor.quantile_with higher_opts 0.1f (ref v11)) == [1.0f])

test "gb57_infinite_and_extreme_interpolation_and_nan_rules" =
    let inf = 1.0 / 0.0
    let a1 = Tensor.of_array [4] [3.0, inf, inf, inf]
    let v1 = Tensor.view (ref a1)
    assert (Math.is_infinite (Tensor.median (ref v1)) && Tensor.median (ref v1) > 0.0)
    assert (Math.is_infinite (Tensor.nanmedian (ref v1)) && Tensor.nanmedian (ref v1) > 0.0)
    assert (Math.is_infinite (Tensor.quantile 0.9 (ref v1)) && Tensor.quantile 0.9 (ref v1) > 0.0)

    let a2 = Tensor.of_array [2] [-inf, 2.0]
    let v2 = Tensor.view (ref a2)
    assert (Math.is_infinite (Tensor.median (ref v2)) && Tensor.median (ref v2) < 0.0)
    assert (Math.is_infinite (Tensor.nanmedian (ref v2)) && Tensor.nanmedian (ref v2) < 0.0)

    let a3 = Tensor.of_array [2] [-1.7e308, 1.7e308]
    let v3 = Tensor.view (ref a3)
    assert (Tensor.median (ref v3) == 0.0)
    assert (Tensor.nanmedian (ref v3) == 0.0)

    let big = Tensor.of_array [3] [1.7e308, 1.7e308, 1.7e308]
    let midpoint = Tensor.QuantileOptions { method: Tensor.QuantileMethod.Midpoint, axis: Maybe.None, keepdims: false }
    assert (Tensor.to_array (Tensor.quantile_with midpoint 0.5 (Tensor.view (ref big))) == [1.7e308])

    // [-inf, inf] median remains NaN; NaN in data propagates through median
    let opp = Tensor.of_array [2] [-inf, inf]
    assert (Math.is_nan (Tensor.median (Tensor.view (ref opp))))
    let with_nan = Tensor.of_array [3] [1.0, 0.0 / 0.0, 3.0]
    assert (Math.is_nan (Tensor.median (Tensor.view (ref with_nan))))

    // interp with infinite fp and t == 0
    let xp = Tensor.of_array [3] [0.0, 1.0, 2.0]
    let fp = Tensor.of_array [3] [1.0, inf, inf]
    let q = Tensor.of_array [4] [0.0, 0.5, 1.5, 2.0]
    let interp_out = Tensor.to_array (Tensor.interp (Tensor.view (ref xp)) (Tensor.view (ref fp)) (Tensor.view (ref q)))
    assert (interp_out[0] == 1.0)
    assert (Math.is_infinite interp_out[1] && interp_out[1] > 0.0)
    assert (Math.is_infinite interp_out[2] && interp_out[2] > 0.0)
    assert (Math.is_infinite interp_out[3] && interp_out[3] > 0.0)

test "gb57_f16_large_linspace_and_linspace_open" =
    let ls: Tensor<f16> = Tensor.linspace (0.0 as f16) (1.0 as f16) 70000
    let lsa = Tensor.as_array (ref ls)
    assert (lsa[35000] == (0.5 as f16))
    for i in 0i64 ..< 70000 do
        assert (!(Math.is_nan lsa[i]))
        if i > 0 then assert (lsa[i] >= lsa[i - 1])

    let lso: Tensor<f16> = Tensor.linspace_open (0.0 as f16) (1.0 as f16) 70000
    let lsoa = Tensor.as_array (ref lso)
    assert (lsoa[35000] == (0.5 as f16))
    for i in 0i64 ..< 70000 do
        assert (!(Math.is_nan lsoa[i]))
        if i > 0 then assert (lsoa[i] >= lsoa[i - 1])
"#,
    );
}

#[test]
fn gd08_f16_mean_var_cov_and_weighted_average_accuracy() {
    run_tz_test(
        r#"using std

test "gd08_f16_mean_var_std_nan_and_average_lengths" =
    let lut: [f16] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
    let one: f16 = 1.0
    let exp_mean: f16 = 4.5
    let exp_var: f16 = 8.25
    let exp_std: f16 = Math.sqrt exp_var
    for n in [2000, 4000, 65510, 65520, 70000] do
        let xs = new [f16](n, \i -> lut[i % 10])
        let t = Tensor.of_array [n] (Array.copy (ref xs))
        let ones: Tensor<f16> = Tensor.full one [n]
        let v = Tensor.view (ref t)
        assert (Array.average (ref xs) == exp_mean)
        assert (Tensor.mean (ref v) == exp_mean)
        assert (Tensor.var (ref v) == exp_var)
        assert (Tensor.std (ref v) == exp_std)
        assert (Tensor.nanmean (ref v) == exp_mean)
        assert (Tensor.nanvar (ref v) == exp_var)
        assert (Tensor.nanstd (ref v) == exp_std)
        assert (Tensor.average (Tensor.view (ref ones)) (ref v) == exp_mean)
        // Broadcast scalar weight
        let w1: Tensor<f16> = Tensor.of_array [1] [one]
        assert (Tensor.average (Tensor.view (ref w1)) (ref v) == exp_mean)

    // With NaNs present in 70,000+ elements
    let nan16: f16 = (0.0 / 0.0) as f16
    let with_nans = Tensor.init [70010] (\i -> if i < 10 then nan16 else lut[(i - 10) % 10])
    let wnv = Tensor.view (ref with_nans)
    assert (Tensor.nanmean (ref wnv) == exp_mean)
    assert (Tensor.nanvar (ref wnv) == exp_var)
    assert (Tensor.nanstd (ref wnv) == exp_std)

test "gd08_f16_cov_and_corrcoef_large_and_strided" =
    let lut: [f16] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
    let n = 70000
    let row0 = new [f16](n, \i -> lut[i % 10])
    let row1 = new [f16](n, \i -> lut[9 - (i % 10)])
    let data = Array.append (ref row0) (ref row1)
    let m = Tensor.of_array [2, n] data
    let mv = Tensor.view (ref m)
    let c = Tensor.to_array (Tensor.cov_with true 0 (ref mv))
    assert (c[0] == (8.25 as f16) && c[1] == (-8.25 as f16) && c[2] == (-8.25 as f16) && c[3] == (8.25 as f16))
    let c1 = Tensor.to_array (Tensor.cov (ref mv))
    assert (!(Math.is_nan c1[0]) && c1[0] == (8.25 as f16))
    let r = Tensor.to_array (Tensor.corrcoef (ref mv))
    assert (r[0] == (1.0 as f16) && !(Math.is_nan r[1]) && r[1] < (-0.99 as f16) && r[3] == (1.0 as f16))

    // Exact-sqrt variance (var = 4.0, std = 2.0) gives exact corrcoef = [1, -1, -1, 1] at 70,000 elements
    let e0 = new [f16](n, \i -> if i % 2 == 0 then (0.0 as f16) else (4.0 as f16))
    let e1 = new [f16](n, \i -> if i % 2 == 0 then (4.0 as f16) else (0.0 as f16))
    let em = Tensor.of_array [2, n] (Array.append (ref e0) (ref e1))
    let er = Tensor.to_array (Tensor.corrcoef (Tensor.view (ref em)))
    assert (er == [1.0 as f16, -1.0 as f16, -1.0 as f16, 1.0 as f16])

    // Transposed view (rowvar = false, non-unit obs stride)
    let tr = Tensor.transpose (ref mv)
    let ct = Tensor.to_array (Tensor.cov_with false 0 (ref tr))
    assert (ct[0] == (8.25 as f16) && ct[1] == (-8.25 as f16) && ct[2] == (-8.25 as f16) && ct[3] == (8.25 as f16))

    // 1-D cov at 70,000 elements
    let v1 = Tensor.of_array [n] row0
    let c1d = Tensor.to_array (Tensor.cov_with true 0 (Tensor.view (ref v1)))
    assert (c1d == [8.25 as f16])

test "gd08_f16_average_axis_tiles_broadcast_and_transposed" =
    let lut: [f16] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
    let rows = 10
    let cols = 300
    // Crosses 256-column tile boundary: element (r, c) = lut[(r + c) % 10]
    // Every column has all 10 values 0..9 -> unweighted mean is 4.5
    let m = Tensor.init [rows, cols] (\idx -> lut[((idx / cols) + (idx % cols)) % 10])
    let mv = Tensor.view (ref m)
    let ones_full: Tensor<f16> = Tensor.full (1.0 as f16) [rows, cols]
    let res_same = Tensor.to_array (Tensor.average_axis 0 (Tensor.view (ref ones_full)) (ref mv))
    assert (res_same.length == cols)
    for j in 0i64 ..< cols do assert (res_same[j] == (4.5 as f16))

    // Broadcast weights: [rows, 1] and [1, cols]
    let w_col: Tensor<f16> = Tensor.full (1.0 as f16) [rows, 1]
    let res_bcast = Tensor.to_array (Tensor.average_axis 0 (Tensor.view (ref w_col)) (ref mv))
    assert (res_bcast.length == cols)
    for j in 0i64 ..< cols do assert (res_bcast[j] == (4.5 as f16))

    // 1-D axis weights along axis 0 (inner > 1, crossing 256-column tile boundary)
    let w_1d: Tensor<f16> = Tensor.full (1.0 as f16) [rows]
    let res_1d = Tensor.to_array (Tensor.average_axis 0 (Tensor.view (ref w_1d)) (ref mv))
    assert (res_1d.length == cols)
    for j in 0i64 ..< cols do assert (res_1d[j] == (4.5 as f16))

    // Along axis 1 (inner == 1): 300 elements per row = 30 copies of 0..9 -> mean is 4.5
    let w_1d_cols: Tensor<f16> = Tensor.full (1.0 as f16) [cols]
    let res_ax1_1d = Tensor.to_array (Tensor.average_axis 1 (Tensor.view (ref w_1d_cols)) (ref mv))
    assert (res_ax1_1d.length == rows)
    for i in 0i64 ..< rows do assert (res_ax1_1d[i] == (4.5 as f16))
    let res_ax1_full = Tensor.to_array (Tensor.average_axis 1 (Tensor.view (ref ones_full)) (ref mv))
    for i in 0i64 ..< rows do assert (res_ax1_full[i] == (4.5 as f16))

    // Transposed (non-contiguous) view: [300, 10], axis 1 reduces the 10-element dimension
    let tr = Tensor.transpose (ref mv)
    let res_tr1 = Tensor.to_array (Tensor.average_axis 1 (Tensor.view (ref w_1d)) (ref tr))
    assert (res_tr1.length == cols)
    for j in 0i64 ..< cols do assert (res_tr1[j] == (4.5 as f16))
    let w_tr: Tensor<f16> = Tensor.full (1.0 as f16) [1, rows]
    let res_tr_bcast = Tensor.to_array (Tensor.average_axis 1 (Tensor.view (ref w_tr)) (ref tr))
    for j in 0i64 ..< cols do assert (res_tr_bcast[j] == (4.5 as f16))

    // Large axis 0 with 65,520 rows x 2 cols so weight sum overflows f16 if not accumulated in f64
    let big = Tensor.init [65520, 2] (\idx -> lut[(idx / 2) % 10])
    let bw: Tensor<f16> = Tensor.full (1.0 as f16) [65520]
    let res_big = Tensor.to_array (Tensor.average_axis 0 (Tensor.view (ref bw)) (Tensor.view (ref big)))
    assert (res_big == [4.5 as f16, 4.5 as f16])
"#,
    );

    assert_tz_traps(
        "f16_zero_weight_average",
        "let w: Tensor<f16> = Tensor.of_array [2] [1.0, -1.0]\n    let x: Tensor<f16> = Tensor.of_array [2] [2.0, 4.0]\n    let _ = Tensor.average (Tensor.view (ref w)) (Tensor.view (ref x))",
    );
    assert_tz_traps(
        "f16_zero_weight_average_axis",
        "let w: Tensor<f16> = Tensor.of_array [2, 2] [1.0, 1.0, -1.0, 1.0]\n    let x: Tensor<f16> = Tensor.of_array [2, 2] [2.0, 4.0, 6.0, 8.0]\n    let _ = Tensor.average_axis 0 (Tensor.view (ref w)) (Tensor.view (ref x))",
    );
    assert_tz_traps(
        "f16_bad_shape_average",
        "let w: Tensor<f16> = Tensor.of_array [3] [1.0, 1.0, 1.0]\n    let x: Tensor<f16> = Tensor.of_array [2] [2.0, 4.0]\n    let _ = Tensor.average (Tensor.view (ref w)) (Tensor.view (ref x))",
    );
}

#[test]
fn gd08_wasm_o0_and_o3_f16_statistics_match_native() {
    let src = r#"export def verify_gd08_wasm :: own i64 -> i64
fn verify_gd08_wasm seed =
    let lut: [f16] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
    let n = 65520
    let xs = new [f16](n, \i -> lut[i % 10])
    let t = Tensor.of_array [n] (Array.copy (ref xs))
    let ones: Tensor<f16> = Tensor.full (1.0 as f16) [n]
    let v = Tensor.view (ref t)
    let a = Array.average (ref xs)
    let m = Tensor.mean (ref v)
    let vr = Tensor.var (ref v)
    let nm = Tensor.nanmean (ref v)
    let nv = Tensor.nanvar (ref v)
    let av = Tensor.average (Tensor.view (ref ones)) (ref v)
    let exp_m: f16 = 4.5
    let exp_v: f16 = 8.25
    if a == exp_m && m == exp_m && vr == exp_v && nm == exp_m && nv == exp_v && av == exp_m then 42 + seed
    else 0

verify_gd08_wasm 0
"#;
    for opt in ["-O0", "-O3"] {
        let root = scratch_dir("gd08-wasm");
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("Main.tz");
        std::fs::write(&src_path, src).unwrap();
        let wasm_path = root.join("out.wasm");
        let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args([
                "build",
                opt,
                "--target",
                "wasm32-unknown-unknown",
                src_path.to_str().unwrap(),
                "-o",
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "gd08 wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let js = format!(
            "const fs = require('node:fs');\n\
             const bytes = fs.readFileSync({});\n\
             const imports = {{ tsuzuri_trap: {{ trap: () => {{ throw new Error('wasm trap'); }} }} }};\n\
             WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{\n\
               const res = instance.exports.tz_verify_gd08_wasm(0n);\n\
               if (BigInt(res) !== 42n) {{ console.error('got', res); process.exit(1); }}\n\
             }}).catch(e => {{ console.error(e); process.exit(1); }});",
            serde_json::to_string(wasm_path.to_str().unwrap()).unwrap()
        );
        let run = Command::new("node").args(["-e", &js]).output().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            run.status.success(),
            "gd08 wasm run {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn gb67_set_ops_distinguish_nan_containing_elements_across_backends() {
    let src = r#"using std

record OnlyOrd { x: i64 } deriving (Eq, Ord)

def pair_key_eq :: own (i64 * f64) -> own (i64 * f64) -> bool = \a b ->
    match (a, b) with
    | ((a0, a1), (b0, b1)) ->
        a0 == b0 && ((Math.is_nan a1 && Math.is_nan b1) || a1 == b1)

def rev_pair_key_eq :: own (f64 * i64) -> own (f64 * i64) -> bool = \a b ->
    match (a, b) with
    | ((a0, a1), (b0, b1)) ->
        a1 == b1 && ((Math.is_nan a0 && Math.is_nan b0) || a0 == b0)

def has_pair :: own (i64 * f64) -> ref [(i64 * f64)] -> bool = \target items ->
    let mut found = false
    for i in 0i64 ..< items.length do
        if pair_key_eq target items[i] then found = true
    found

def check_all :: unit -> i64 = \() ->
    let nan = 0.0 / 0.0
    let rows = Tensor.of_array [4] [(1, nan), (2, nan), (3, nan), (4, 7.5)]
    let one = Tensor.of_array [1] [(1, nan)]
    let two = Tensor.of_array [2] [(2, nan), (9, nan)]
    let u = Tensor.to_array (Tensor.unique (Tensor.view (ref rows)))
    assert (u.length == 4)
    assert (pair_key_eq u[0] (4, 7.5))
    assert (has_pair (1, nan) (ref u) && has_pair (2, nan) (ref u) && has_pair (3, nan) (ref u))
    assert (Tensor.to_array (Tensor.isin (Tensor.view (ref one)) (Tensor.view (ref two))) == [false, false])
    assert ((Tensor.to_array (Tensor.intersect1d (Tensor.view (ref one)) (Tensor.view (ref two)))).length == 0)
    let uni = Tensor.to_array (Tensor.union1d (Tensor.view (ref one)) (Tensor.view (ref two)))
    assert (uni.length == 3 && has_pair (1, nan) (ref uni) && has_pair (2, nan) (ref uni) && has_pair (9, nan) (ref uni))
    let diff = Tensor.to_array (Tensor.setdiff1d (Tensor.view (ref two)) (Tensor.view (ref one)))
    assert (diff.length == 2 && has_pair (2, nan) (ref diff) && has_pair (9, nan) (ref diff))
    let xor = Tensor.to_array (Tensor.setxor1d (Tensor.view (ref two)) (Tensor.view (ref one)))
    assert (xor.length == 3 && has_pair (1, nan) (ref xor) && has_pair (2, nan) (ref xor) && has_pair (9, nan) (ref xor))

    // Duplicate (1, nan) collapses to one row; distinct (nan, 1) and (nan, 2) stay separate
    let dup = Tensor.of_array [5] [(1, nan), (2, nan), (1, nan), (4, 7.5), (1, nan)]
    let uf = Tensor.unique_full (Tensor.view (ref dup))
    let uv = Tensor.as_array (ref uf.values)
    let ui = Tensor.as_array (ref uf.indices)
    let uinv = Tensor.as_array (ref uf.inverse)
    let uc = Tensor.as_array (ref uf.counts)
    assert (uv.length == 3 && pair_key_eq uv[0] (4, 7.5))
    let dup_arr = Tensor.as_array (ref dup)
    for i in 0i64 ..< dup_arr.length do
        assert (pair_key_eq uv[uinv[i]] dup_arr[i])
    for g in 0i64 ..< uv.length do
        assert (pair_key_eq uv[g] dup_arr[ui[g]])
    assert (uc[0] + uc[1] + uc[2] == 5)

    let rev = Tensor.of_array [4] [(nan, 1), (nan, 2), (nan, 1), (1.0, 3)]
    let ur = Tensor.unique_full (Tensor.view (ref rev))
    let urv = Tensor.as_array (ref ur.values)
    let urinv = Tensor.as_array (ref ur.inverse)
    assert (urv.length == 3 && rev_pair_key_eq urv[0] (1.0, 3))
    let rev_arr = Tensor.as_array (ref rev)
    for i in 0i64 ..< rev_arr.length do
        assert (rev_pair_key_eq urv[urinv[i]] rev_arr[i])

    // isin with NaN-free test_elements must return false for NaN-containing query elements
    let clean = Tensor.of_array [2] [(1, 2.0), (2, 3.0)]
    let query = Tensor.of_array [3] [(1, nan), (1, 2.0), (2, nan)]
    assert (Tensor.to_array (Tensor.isin (Tensor.view (ref clean)) (Tensor.view (ref query))) == [false, true, false])

    // Plain f64 and f32 NaNs still collapse into one trailing NaN and match in isin
    let f64s = Tensor.of_array [5] [2.0, nan, 1.0, nan, 2.0]
    let uf64 = Tensor.to_array (Tensor.unique (Tensor.view (ref f64s)))
    assert (uf64.length == 3 && uf64[0] == 1.0 && uf64[1] == 2.0 && Math.is_nan uf64[2])
    let n64 = Tensor.of_array [1] [nan]
    assert (Tensor.to_array (Tensor.isin (Tensor.view (ref n64)) (Tensor.view (ref f64s))) == [false, true, false, true, false])

    let nan32: f32 = 0.0f / 0.0f
    let f32s = Tensor.of_array [4] [2.0f, nan32, 1.0f, nan32]
    let uf32 = Tensor.to_array (Tensor.unique (Tensor.view (ref f32s)))
    assert (uf32.length == 3 && uf32[0] == 1.0f && uf32[1] == 2.0f && Math.is_nan (uf32[2] as f64))
    let n32 = Tensor.of_array [1] [nan32]
    assert (Tensor.to_array (Tensor.isin (Tensor.view (ref n32)) (Tensor.view (ref f32s))) == [false, true, false, true])

    // sort, argsort, searchsorted do not require Hash
    let oo = Tensor.of_array [3] [OnlyOrd { x: 3 }, OnlyOrd { x: 1 }, OnlyOrd { x: 2 }]
    let oov = Tensor.view (ref oo)
    let oo_sorted = Tensor.sort 0 (ref oov)
    assert ((Tensor.as_array (ref oo_sorted))[0].x == 1)
    assert (Tensor.to_array (Tensor.argsort 0 (ref oov)) == [1, 2, 0])
    let oo_q = Tensor.of_array [1] [OnlyOrd { x: 2 }]
    assert (Tensor.to_array (Tensor.searchsorted Tensor.SearchSide.Left (Tensor.view (ref oo_sorted)) (Tensor.view (ref oo_q))) == [1])
    42

export def verify_gb67 :: own i64 -> i64
fn verify_gb67 seed = check_all () + seed

def main :: unit -> i32 = \() ->
    if check_all () == 42 then 0i32 else 1i32
"#;

    // Native: -O0, -O3, --backend fast
    for args in [
        vec!["build", "-O0"],
        vec!["build", "-O3"],
        vec!["build", "--backend", "fast"],
    ] {
        let root = scratch_dir("gb67-native");
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("Main.tz");
        std::fs::write(&src_path, src).unwrap();
        let bin_path = root.join("out");
        let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(&args)
            .args([src_path.to_str().unwrap(), "-o", bin_path.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "gb67 build {args:?} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&bin_path).output().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            run.status.success(),
            "gb67 run {args:?} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // wasm32: -O0 and -O3
    for opt in ["-O0", "-O3"] {
        let root = scratch_dir("gb67-wasm");
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("Main.tz");
        std::fs::write(&src_path, src).unwrap();
        let wasm_path = root.join("out.wasm");
        let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args([
                "build",
                opt,
                "--target",
                "wasm32-unknown-unknown",
                src_path.to_str().unwrap(),
                "-o",
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "gb67 wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let js = format!(
            "const fs = require('node:fs');\n\
             const bytes = fs.readFileSync({});\n\
             const imports = {{ tsuzuri_trap: {{ trap: () => {{ throw new Error('wasm trap'); }} }} }};\n\
             WebAssembly.instantiate(bytes, imports).then(({{ instance }}) => {{\n\
               const res = instance.exports.tz_verify_gb67(0n);\n\
               if (BigInt(res) !== 42n) {{ console.error('got', res); process.exit(1); }}\n\
             }}).catch(e => {{ console.error(e); process.exit(1); }});",
            serde_json::to_string(wasm_path.to_str().unwrap()).unwrap()
        );
        let run = Command::new("node").args(["-e", &js]).output().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            run.status.success(),
            "gb67 wasm run {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn gb68_correlate_same_shorter_left_across_backends() {
    let src = r#"using std

def main :: unit -> i32 = \() ->
    let short = Tensor.of_array [2] [2, 3]
    let long = Tensor.of_array [3] [1, 100, 10000]
    let sv = Tensor.view (ref short)
    let lv = Tensor.view (ref long)
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Full (ref sv) (ref lv)) == [20000, 30200, 302, 3])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Full (ref lv) (ref sv)) == [3, 302, 30200, 20000])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref sv) (ref lv)) == [30200, 302, 3])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Same (ref lv) (ref sv)) == [3, 302, 30200])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Valid (ref sv) (ref lv)) == [30200, 302])
    assert (Tensor.to_array (Tensor.correlate Tensor.ConvolveMode.Valid (ref lv) (ref sv)) == [302, 30200])
    0i32
"#;
    for args in [
        vec!["build", "-O0"],
        vec!["build", "-O3"],
        vec!["build", "--backend", "fast"],
    ] {
        let root = scratch_dir("gb68-native");
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("Main.tz");
        std::fs::write(&src_path, src).unwrap();
        let bin_path = root.join("out");
        let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(&args)
            .args([src_path.to_str().unwrap(), "-o", bin_path.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "gb68 build {args:?} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&bin_path).output().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            run.status.success(),
            "gb68 run {args:?} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn gb69_cov_volume_overflow_and_arange_f64_underflow() {
    assert_tz_traps(
        "cov_volume_overflow_f64",
        "let n = 4294967296\n    let t: Tensor<f64> = Tensor.zeros [n, 0]\n    let _ = Tensor.cov (Tensor.view (ref t))",
    );
    assert_tz_traps(
        "cov_volume_overflow_f16",
        "let n = 4294967296\n    let t: Tensor<f16> = Tensor.zeros [n, 0]\n    let _ = Tensor.cov (Tensor.view (ref t))",
    );

    run_tz_test(
        r#"using std

test "gb69_cov_empty_obs_and_arange_f64_underflow" =
    let empty_obs: Tensor<f64> = Tensor.zeros [3, 0]
    let c = Tensor.cov (Tensor.view (ref empty_obs))
    let cv = Tensor.view (ref c)
    assert (Array.copy (Tensor.shape (ref cv)) == [3, 3])
    let cd = Tensor.as_array (ref c)
    assert (cd.length == 9)
    for i in 0i64 ..< 9 do
        assert (Math.is_nan cd[i])

    assert (Tensor.to_array (Tensor.arange_f64 0.0 1e-300 1e10) == [0.0])
    assert (Tensor.to_array (Tensor.arange_f64 0.0 1e-300 1e300) == [0.0])
    assert (Tensor.to_array (Tensor.arange_f64 0.0 (-1e-300) (-1e300)) == [0.0])
    assert (Tensor.to_array (Tensor.arange_f64 0.0 2.0 0.5) == [0.0, 0.5, 1.0, 1.5])
    Test.is_true true

def main :: unit -> i32 = \() -> 0i32
"#,
    );
}

#[test]
fn ge11_arange_float_rounding_and_linspace_open() {
    run_tz_test(
        r#"using std

test "ge11_arange_float_rounding_table" =
    let a1 = Tensor.to_array (Tensor.arange_f64 1.0 1.3 0.1)
    assert (a1.length == 4 && a1[3] == 1.3)

    let a2 = Tensor.to_array (Tensor.arange_f64 (-1.0) (-1.3) (-0.1))
    assert (a2.length == 4 && a2[3] == -1.3)

    let a3 = Tensor.to_array (Tensor.arange_f64 0.3 0.9 0.1)
    assert (a3.length == 7 && a3[6] == 0.9000000000000001)

    let a4 = Tensor.to_array (Tensor.arange_f64 0.6 1.8 0.1)
    assert (a4.length == 13 && a4[12] == 1.8000000000000003)

    let a5 = Tensor.to_array (Tensor.arange_f64 1.0e16 1.0000000000000004e16 0.5)
    assert (a5.length == 8 && a5[6] == 1.0000000000000004e16 && a5[7] == 1.0000000000000004e16)

    let a6 = Tensor.to_array (Tensor.arange_f32 0.0f32 0.3f32 0.1f32)
    assert (a6.length == 4 && a6[3] == 0.3f32)

    let a7 = Tensor.to_array (Tensor.arange_f64 0.0 0.3 0.1)
    assert (a7.length == 3 && a7[2] == 0.2)

    let a8 = Tensor.to_array (Tensor.arange_f64 0.0 1.0 0.1)
    assert (a8.length == 10 && a8[9] == 0.9)

    let a9 = Tensor.to_array (Tensor.arange_f32 1.0f32 1.3f32 0.1f32)
    assert (a9.length == 3 && a9[2] == 1.2f32)

    let a10 = Tensor.to_array (Tensor.arange_f64 0.0 1.0 0.25)
    assert (a10 == [0.0, 0.25, 0.5, 0.75])

    let open = Tensor.to_array (Tensor.linspace_open 1.0 1.3 3)
    assert (open == [1.0, 1.1, 1.2])
    Test.is_true true

def main :: unit -> i32 = \() -> 0i32
"#,
    );
}
