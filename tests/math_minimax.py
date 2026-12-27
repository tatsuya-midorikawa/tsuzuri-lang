"""Compute minimax (Remez) polynomial coefficients for src/runtime/math_ext.c (GB49).

Run with an environment that provides mpmath (e.g. target/math-reference-env/bin/python):
    target/math-reference-env/bin/python tests/math_minimax.py
"""
import math
import mpmath as mp

mp.mp.dps = 60


def remez(func, weight, a, b, degree, steps=12):
    """Remez exchange on [a, b] minimizing max |weight(z) * (P(z) - func(z))|."""
    n = degree + 1
    # Chebyshev nodes on [a, b]
    xs = [a + (b - a) * (1 - mp.cos(mp.pi * i / n)) / 2 for i in range(n + 1)]
    coeffs = [mp.mpf(0)] * n
    err = mp.mpf(0)
    for _ in range(steps):
        mat = mp.matrix(n + 1, n + 1)
        rhs = mp.matrix(n + 1, 1)
        for i, z in enumerate(xs):
            w = weight(z)
            for j in range(n):
                mat[i, j] = w * mp.power(z, j)
            mat[i, n] = (-1) ** i
            rhs[i, 0] = w * func(z)
        sol = mp.lu_solve(mat, rhs)
        coeffs = [sol[j, 0] for j in range(n)]
        err = abs(sol[n, 0])

        def residual(z):
            p = mp.mpf(0)
            for c in reversed(coeffs):
                p = p * z + c
            return weight(z) * (p - func(z))

        # Sample grid to locate alternating extrema
        grid = [a + (b - a) * k / 400 for k in range(401)]
        vals = [residual(z) for z in grid]
        cand = [grid[0]]
        for k in range(1, len(grid) - 1):
            if (vals[k] >= vals[k - 1] and vals[k] >= vals[k + 1]) or (
                vals[k] <= vals[k - 1] and vals[k] <= vals[k + 1]
            ):
                # Refine extremum with golden-section search
                lo, hi = grid[k - 1], grid[k + 1]
                sign = 1 if vals[k] >= 0 else -1
                for _ in range(40):
                    m1 = lo + (hi - lo) / 3
                    m2 = hi - (hi - lo) / 3
                    if sign * residual(m1) < sign * residual(m2):
                        lo = m1
                    else:
                        hi = m2
                cand.append((lo + hi) / 2)
        cand.append(grid[-1])
        # Keep alternating signs with largest magnitude
        filtered = []
        for z in cand:
            v = residual(z)
            if not filtered or (v >= 0) != (filtered[-1][1] >= 0):
                filtered.append((z, v))
            elif abs(v) > abs(filtered[-1][1]):
                filtered[-1] = (z, v)
        while len(filtered) > n + 1:
            if abs(filtered[0][1]) < abs(filtered[-1][1]):
                filtered.pop(0)
            else:
                filtered.pop()
        if len(filtered) == n + 1:
            xs = [z for z, _ in filtered]
    return coeffs, err


def main():
    eps = mp.mpf("1e-20")
    specs = [
        ("sinh", lambda z: (mp.sinh(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: z / (mp.sinh(mp.sqrt(z)) / mp.sqrt(z)), eps, mp.mpf("0.35") ** 2, 4),
        ("tanh", lambda z: (mp.tanh(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: z / (mp.tanh(mp.sqrt(z)) / mp.sqrt(z)), eps, mp.mpf("0.55") ** 2, 10),
        ("tanh_exp_even", lambda z: (mp.cosh(mp.sqrt(z)) - 1) / z, lambda z: z / mp.cosh(mp.sqrt(z)), eps, mp.mpf("0.1203"), 5),
        ("tanh_exp_odd", lambda z: (mp.sinh(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: mp.power(z, mp.mpf("1.5")), eps, mp.mpf("0.1203"), 4),
        ("asinh", lambda z: (mp.asinh(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: z / (mp.asinh(mp.sqrt(z)) / mp.sqrt(z)), eps, mp.mpf("0.28"), 11),
        ("atanh", lambda z: (mp.atanh(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: z / (mp.atanh(mp.sqrt(z)) / mp.sqrt(z)), eps, mp.mpf("0.25") ** 2, 8),
        ("sinc", lambda z: (mp.sin(mp.pi * mp.sqrt(z)) / (mp.pi * mp.sqrt(z)) - 1 + mp.pi ** 2 * z / 6) / (z * z), lambda z: (z * z) / (mp.sin(mp.pi * mp.sqrt(z)) / (mp.pi * mp.sqrt(z))), eps, mp.mpf("0.25"), 6),
        ("atan2_f32", lambda z: (mp.atan(mp.sqrt(z)) / mp.sqrt(z) - 1) / z, lambda z: z / (mp.atan(mp.sqrt(z)) / mp.sqrt(z)), eps, mp.mpf("1"), 9),
    ]
    for name, fn, wt, a, b, deg in specs:
        coeffs, err = remez(fn, wt, a, b, deg)
        bits = -float(mp.log(err, 2)) if err > 0 else float("inf")
        hexes = ", ".join(float(c).hex() for c in coeffs)
        print(f"{name:14s} deg={deg:2d} rel_err=2^-{bits:.1f}  [{hexes}]")


if __name__ == "__main__":
    main()
