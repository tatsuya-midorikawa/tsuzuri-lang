/* Portable extended Elementary math functions for NC01 (f64 and f32).
 * Compiled into src/runtime/math.ll with -ffreestanding -fno-builtin -fno-fast-math
 * -ffp-contract=off -fno-math-errno so native and WebAssembly produce identical bits.
 */
#include <stdint.h>

extern double tsuzuri_math_exp_f64(double);
extern double tsuzuri_math_exp2_f64(double);
extern double tsuzuri_math_log_f64(double);
extern double tsuzuri_math_log2_f64(double);
extern double tsuzuri_math_sin_f64(double);
extern double tsuzuri_math_floor_f64(double);
extern double tsuzuri_math_scalbn_f64(double, int);
extern double tsuzuri_math_sqrt_f64(double);
extern double tsuzuri_math_fabs_f64(double);

static inline uint64_t tz_f64_to_bits(double x) {
    union { double f; uint64_t u; } v = { x };
    return v.u;
}
static inline double tz_bits_to_f64(uint64_t u) {
    union { uint64_t u; double f; } v = { u };
    return v.f;
}
static inline uint32_t tz_f32_to_bits(float x) {
    union { float f; uint32_t u; } v = { x };
    return v.u;
}
static inline float tz_bits_to_f32(uint32_t u) {
    union { uint32_t u; float f; } v = { u };
    return v.f;
}

static inline int tz_f64_isnan(double x) {
    return (tz_f64_to_bits(x) & UINT64_C(0x7fffffffffffffff)) > UINT64_C(0x7ff0000000000000);
}
static inline int tz_f64_isinf(double x) {
    return (tz_f64_to_bits(x) & UINT64_C(0x7fffffffffffffff)) == UINT64_C(0x7ff0000000000000);
}
static inline double tz_f64_copysign(double mag, double sgn) {
    uint64_t m = tz_f64_to_bits(mag) & UINT64_C(0x7fffffffffffffff);
    uint64_t s = tz_f64_to_bits(sgn) & UINT64_C(0x8000000000000000);
    return tz_bits_to_f64(m | s);
}
static inline float tz_f32_copysign(float mag, float sgn) {
    uint32_t m = tz_f32_to_bits(mag) & 0x7fffffffu;
    uint32_t s = tz_f32_to_bits(sgn) & 0x80000000u;
    return tz_bits_to_f32(m | s);
}

/* Exact IEEE 754 binary fmod (musl algorithm). */
double tsuzuri_math_fmod_f64(double x, double y) {
    uint64_t ux = tz_f64_to_bits(x);
    uint64_t uy = tz_f64_to_bits(y);
    int ex = (int)((ux >> 52) & 0x7ff);
    int ey = (int)((uy >> 52) & 0x7ff);
    uint64_t sx = ux >> 63;
    uint64_t i;

    if ((uy << 1) == 0 || tz_f64_isnan(y) || ex == 0x7ff) {
        return (x * y) / (x * y);
    }
    if ((ux << 1) <= (uy << 1)) {
        if ((ux << 1) == (uy << 1)) return 0.0 * x;
        return x;
    }

    if (!ex) {
        for (i = ux << 12; (i >> 63) == 0; ex--, i <<= 1) {}
        ux <<= -ex + 1;
    } else {
        ux &= UINT64_C(0xffffffffffffffff) >> 12;
        ux |= UINT64_C(1) << 52;
    }
    if (!ey) {
        for (i = uy << 12; (i >> 63) == 0; ey--, i <<= 1) {}
        uy <<= -ey + 1;
    } else {
        uy &= UINT64_C(0xffffffffffffffff) >> 12;
        uy |= UINT64_C(1) << 52;
    }

    for (; ex > ey; ex--) {
        i = ux - uy;
        if ((i >> 63) == 0) {
            if (i == 0) return 0.0 * x;
            ux = i;
        }
        ux <<= 1;
    }
    i = ux - uy;
    if ((i >> 63) == 0) {
        if (i == 0) return 0.0 * x;
        ux = i;
    }
    for (; (ux >> 52) == 0; ux <<= 1, ex--) {}

    if (ex > 0) {
        ux -= UINT64_C(1) << 52;
        ux |= (uint64_t)ex << 52;
    } else {
        ux >>= -ex + 1;
    }
    ux |= sx << 63;
    return tz_bits_to_f64(ux);
}

float tsuzuri_math_fmod_f32(float x, float y) {
    uint32_t ux = tz_f32_to_bits(x);
    uint32_t uy = tz_f32_to_bits(y);
    int ex = (int)((ux >> 23) & 0xff);
    int ey = (int)((uy >> 23) & 0xff);
    uint32_t sx = ux & 0x80000000u;
    uint32_t i;

    if ((uy << 1) == 0 || (uy & 0x7fffffffu) > 0x7f800000u || ex == 0xff) {
        return (x * y) / (x * y);
    }
    if ((ux << 1) <= (uy << 1)) {
        if ((ux << 1) == (uy << 1)) return 0.0f * x;
        return x;
    }

    if (!ex) {
        for (i = ux << 9; (i >> 31) == 0; ex--, i <<= 1) {}
        ux <<= -ex + 1;
    } else {
        ux &= 0x007fffffu;
        ux |= 0x00800000u;
    }
    if (!ey) {
        for (i = uy << 9; (i >> 31) == 0; ey--, i <<= 1) {}
        uy <<= -ey + 1;
    } else {
        uy &= 0x007fffffu;
        uy |= 0x00800000u;
    }

    for (; ex > ey; ex--) {
        i = ux - uy;
        if ((i >> 31) == 0) {
            if (i == 0) return 0.0f * x;
            ux = i;
        }
        ux <<= 1;
    }
    i = ux - uy;
    if ((i >> 31) == 0) {
        if (i == 0) return 0.0f * x;
        ux = i;
    }
    for (; (ux >> 23) == 0; ux <<= 1, ex--) {}

    if (ex > 0) {
        ux -= 0x00800000u;
        ux |= (uint32_t)ex << 23;
    } else {
        ux >>= -ex + 1;
    }
    ux |= sx;
    return tz_bits_to_f32(ux);
}

/* Exact IEEE 754 remainder (round-to-nearest-even quotient, musl remquo algorithm). */
double tsuzuri_math_ieee_remainder_f64(double x, double y) {
    uint64_t ux = tz_f64_to_bits(x);
    uint64_t uy = tz_f64_to_bits(y);
    int ex = (int)((ux >> 52) & 0x7ff);
    int ey = (int)((uy >> 52) & 0x7ff);
    int sx = (int)(ux >> 63);
    uint64_t i;
    uint32_t q = 0;

    if ((uy << 1) == 0 || tz_f64_isnan(y) || ex == 0x7ff) {
        return (x * y) / (x * y);
    }
    if ((ux << 1) == 0) return x;

    if (!ex) {
        for (i = ux << 12; (i >> 63) == 0; ex--, i <<= 1) {}
        ux <<= -ex + 1;
    } else {
        ux &= UINT64_C(0xffffffffffffffff) >> 12;
        ux |= UINT64_C(1) << 52;
    }
    if (!ey) {
        for (i = uy << 12; (i >> 63) == 0; ey--, i <<= 1) {}
        uy <<= -ey + 1;
    } else {
        uy &= UINT64_C(0xffffffffffffffff) >> 12;
        uy |= UINT64_C(1) << 52;
    }

    if (ex < ey) {
        if (ex + 1 == ey) {
            /* x >= y/2? handled below via double comparison */
            double ax = tsuzuri_math_fabs_f64(x);
            double ay = tsuzuri_math_fabs_f64(y);
            if (ax + ax > ay) {
                ax -= ay;
                return sx ? -ax : ax;
            }
        }
        return x;
    }

    for (; ex > ey; ex--) {
        i = ux - uy;
        if ((i >> 63) == 0) {
            ux = i;
            q++;
        }
        ux <<= 1;
        q <<= 1;
    }
    i = ux - uy;
    if ((i >> 63) == 0) {
        ux = i;
        q++;
    }
    if (ux == 0) return tz_bits_to_f64((uint64_t)sx << 63);

    /* Compare 2*ux against uy for nearest-even tie-breaking. */
    if (ux + ux > uy || (ux + ux == uy && (q & 1u) != 0)) {
        ux = uy - ux;
        sx ^= 1;
    }
    for (; (ux >> 52) == 0; ux <<= 1, ex--) {}
    if (ex > 0) {
        ux -= UINT64_C(1) << 52;
        ux |= (uint64_t)ex << 52;
    } else {
        ux >>= -ex + 1;
    }
    ux |= (uint64_t)sx << 63;
    return tz_bits_to_f64(ux);
}

float tsuzuri_math_ieee_remainder_f32(float x, float y) {
    uint32_t ux = tz_f32_to_bits(x);
    uint32_t uy = tz_f32_to_bits(y);
    int ex = (int)((ux >> 23) & 0xff);
    int ey = (int)((uy >> 23) & 0xff);
    int sx = (int)(ux >> 31);
    uint32_t i;
    uint32_t q = 0;

    if ((uy << 1) == 0 || (uy & 0x7fffffffu) > 0x7f800000u || ex == 0xff) {
        return (x * y) / (x * y);
    }
    if ((ux << 1) == 0) return x;

    if (!ex) {
        for (i = ux << 9; (i >> 31) == 0; ex--, i <<= 1) {}
        ux <<= -ex + 1;
    } else {
        ux &= 0x007fffffu;
        ux |= 0x00800000u;
    }
    if (!ey) {
        for (i = uy << 9; (i >> 31) == 0; ey--, i <<= 1) {}
        uy <<= -ey + 1;
    } else {
        uy &= 0x007fffffu;
        uy |= 0x00800000u;
    }

    if (ex < ey) {
        if (ex + 1 == ey) {
            float ax = x < 0.0f ? -x : x;
            float ay = y < 0.0f ? -y : y;
            if (ax + ax > ay) {
                ax -= ay;
                return sx ? -ax : ax;
            }
        }
        return x;
    }

    for (; ex > ey; ex--) {
        i = ux - uy;
        if ((i >> 31) == 0) {
            ux = i;
            q++;
        }
        ux <<= 1;
        q <<= 1;
    }
    i = ux - uy;
    if ((i >> 31) == 0) {
        ux = i;
        q++;
    }
    if (ux == 0) return tz_bits_to_f32((uint32_t)sx << 31);

    if (ux + ux > uy || (ux + ux == uy && (q & 1u) != 0)) {
        ux = uy - ux;
        sx ^= 1;
    }
    for (; (ux >> 23) == 0; ux <<= 1, ex--) {}
    if (ex > 0) {
        ux -= 0x00800000u;
        ux |= (uint32_t)ex << 23;
    } else {
        ux >>= -ex + 1;
    }
    ux |= (uint32_t)sx << 31;
    return tz_bits_to_f32(ux);
}

/* Floor remainder & floor division (NumPy remainder / floor_divide semantics). */
double tsuzuri_math_floor_mod_f64(double x, double y) {
    if (tz_f64_isnan(x) || tz_f64_isnan(y) || y == 0.0 || tz_f64_isinf(x)) {
        return (x * y) / (x * y);
    }
    double r = tsuzuri_math_fmod_f64(x, y);
    if (r != 0.0) {
        if ((r < 0.0) != (y < 0.0)) r += y;
    } else {
        r = tz_f64_copysign(0.0, y);
    }
    return r;
}

float tsuzuri_math_floor_mod_f32(float x, float y) {
    uint32_t ux = tz_f32_to_bits(x) & 0x7fffffffu;
    uint32_t uy = tz_f32_to_bits(y) & 0x7fffffffu;
    if (ux >= 0x7f800000u || uy > 0x7f800000u || uy == 0) {
        return (x * y) / (x * y);
    }
    float r = tsuzuri_math_fmod_f32(x, y);
    if (r != 0.0f) {
        if ((r < 0.0f) != (y < 0.0f)) r += y;
    } else {
        r = tz_f32_copysign(0.0f, y);
    }
    return r;
}

double tsuzuri_math_floor_div_f64(double x, double y) {
    if (tz_f64_isnan(x) || tz_f64_isnan(y)) return x + y;
    if (y == 0.0 || tz_f64_isinf(x)) return x / y;
    if (tz_f64_isinf(y)) {
        if (x == 0.0) return x / y;
        return ((x < 0.0) != (y < 0.0)) ? -1.0 : 0.0;
    }
    double q = x / y;
    double n = tsuzuri_math_floor_f64(q);
    /* Only a quotient that was rounded to an integer can lie on the wrong side of it. */
    if (n != q || tsuzuri_math_fabs_f64(q) >= 0x1p53) return n;
    double r = tsuzuri_math_fmod_f64(x, y);
    if (r == 0.0) return n;
    double twice = tsuzuri_math_fabs_f64(r) * 2.0, ay = tsuzuri_math_fabs_f64(y);
    int below = (r < 0.0) == (y < 0.0) ? twice > ay : twice < ay;
    return below ? n - 1.0 : n;
}

float tsuzuri_math_floor_div_f32(float x, float y) {
    uint32_t ux = tz_f32_to_bits(x) & 0x7fffffffu;
    uint32_t uy = tz_f32_to_bits(y) & 0x7fffffffu;
    if (ux > 0x7f800000u || uy > 0x7f800000u) return x + y;
    if (uy == 0 || ux == 0x7f800000u) return x / y;
    if (uy == 0x7f800000u) {
        if (x == 0.0f) return x / y;
        return ((x < 0.0f) != (y < 0.0f)) ? -1.0f : 0.0f;
    }
    double xd = (double)x, yd = (double)y;
    return (float)tsuzuri_math_floor_div_f64(xd, yd);
}

/* Sun/musl expm1 for f64 (<= 1 ulp across full domain). */
double tsuzuri_math_expm1_f64(double x) {
    static const double o_threshold = 7.09782712893383973096e+02;
    static const double ln2_hi = 6.93147180369123816490e-01;
    static const double ln2_lo = 1.90821492927058770002e-10;
    static const double invln2 = 1.44269504088896338700e+00;
    static const double Q1 = -3.33333333333331316428e-02;
    static const double Q2 =  1.58730158725481460165e-03;
    static const double Q3 = -7.93650757867487942473e-05;
    static const double Q4 =  4.00821782732936239552e-06;
    static const double Q5 = -2.01099218183624371326e-07;

    uint64_t ux = tz_f64_to_bits(x);
    uint32_t hx = (uint32_t)(ux >> 32);
    uint32_t sign = hx >> 31;
    hx &= 0x7fffffffu;

    if (hx >= 0x4043687au) { /* |x| >= 56*ln2 */
        if (hx >= 0x7ff00000u) {
            if (((ux & UINT64_C(0x000fffffffffffff)) != 0)) return x; /* NaN */
            return sign ? -1.0 : x; /* -Inf -> -1, +Inf -> +Inf */
        }
        if (sign) return -1.0;
        if (x > o_threshold) return tz_bits_to_f64(UINT64_C(0x7ff0000000000000));
    }

    int k;
    double hi = 0.0, lo = 0.0, c = 0.0;
    if (hx > 0x3fd62e42u) { /* |x| > 0.5*ln2 */
        if (hx < 0x3ff0a2b2u) { /* |x| < 1.5*ln2 */
            if (!sign) { hi = x - ln2_hi; lo = ln2_lo; k = 1; }
            else       { hi = x + ln2_hi; lo = -ln2_lo; k = -1; }
        } else {
            k = (int)(invln2 * x + (sign ? -0.5 : 0.5));
            double t = (double)k;
            hi = x - t * ln2_hi;
            lo = t * ln2_lo;
        }
        x = hi - lo;
        c = (hi - x) - lo;
    } else if (hx < 0x3c900000u) { /* |x| < 2^-54 */
        return x;
    } else {
        k = 0;
    }

    double hfx = 0.5 * x;
    double hxs = x * hfx;
    double r1 = 1.0 + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
    double t = 3.0 - r1 * hfx;
    double e = hxs * ((r1 - t) / (6.0 - x * t));
    if (k == 0) {
        return x - (x * e - hxs);
    }
    e = (x * (e - c) - c);
    e -= hxs;
    if (k == -1) return 0.5 * (x - e) - 0.5;
    if (k == 1) {
        if (x < -0.25) return -2.0 * (e - (x + 0.5));
        return 1.0 + 2.0 * (x - e);
    }
    if (k <= -2 || k > 56) {
        double y = 1.0 - (e - x);
        return tsuzuri_math_scalbn_f64(y, k) - 1.0;
    }
    if (k < 20) {
        double t2 = tz_bits_to_f64(UINT64_C(0x3ff0000000000000) - (UINT64_C(0x20000000000000) >> k));
        double y = t2 - (e - x);
        return tsuzuri_math_scalbn_f64(y, k);
    }
    double t2 = tz_bits_to_f64((uint64_t)(0x3ff - k) << 52);
    double y = x - (e + t2) + 1.0;
    return tsuzuri_math_scalbn_f64(y, k);
}

float tsuzuri_math_expm1_f32(float x) {
    return (float)tsuzuri_math_expm1_f64((double)x);
}

/* Sun/musl log1p for f64 (<= 1 ulp across full domain). */
double tsuzuri_math_log1p_f64(double x) {
    static const double ln2_hi = 6.93147180369123816490e-01;
    static const double ln2_lo = 1.90821492927058770002e-10;
    static const double Lg1 = 6.666666666666735130e-01;
    static const double Lg2 = 3.999999999940941908e-01;
    static const double Lg3 = 2.857142874366239149e-01;
    static const double Lg4 = 2.222219843214978396e-01;
    static const double Lg5 = 1.818357216161805012e-01;
    static const double Lg6 = 1.531383769920937332e-01;
    static const double Lg7 = 1.479819860511658591e-01;

    uint64_t ux = tz_f64_to_bits(x);
    uint32_t hx = (uint32_t)(ux >> 32);
    uint32_t ax = hx & 0x7fffffffu;

    if (tz_f64_isnan(x)) return x;
    if (x == 0.0) return x;
    if (x < -1.0) return (x - x) / (x - x); /* NaN */
    if (x == -1.0) return tz_bits_to_f64(UINT64_C(0xfff0000000000000)); /* -Inf */
    if (tz_f64_isinf(x)) return x; /* +Inf */

    if (ax < 0x3c900000u) return x; /* |x| < 2^-54 */

    int k = 1;
    double c = 0.0, f = x;
    if (hx < 0x3fda827au || (hx >> 31) != 0) { /* x < sqrt(2)-1 or x < 0 */
        if (x >= -0.29289321881345247560 && x <= 0.41421356237309504880) {
            k = 0;
            f = x;
            c = 0.0;
        }
    }
    if (k != 0) {
        double u;
        if (ax >= 0x43500000u) { /* x >= 2^54 */
            return tsuzuri_math_log_f64(x);
        }
        u = 1.0 + x;
        uint64_t uu = tz_f64_to_bits(u);
        int hu = (int)(uu >> 32);
        k = (hu >> 20) - 1023;
        if (k > 0) {
            c = 1.0 - (u - x);
        } else {
            c = x - (u - 1.0);
        }
        c /= u;
        hu = (hu & 0x000fffff) | 0x3ff00000;
        if (hu > 0x3ff6a09e) { /* > sqrt(2) */
            hu -= 0x00100000;
            k++;
        }
        u = tz_bits_to_f64(((uint64_t)(uint32_t)hu << 32) | (uu & UINT64_C(0xffffffff)));
        f = u - 1.0;
    }

    double hfsq = 0.5 * f * f;
    double s = f / (2.0 + f);
    double z = s * s;
    double w = z * z;
    double t1 = w * (Lg2 + w * (Lg4 + w * Lg6));
    double t2 = z * (Lg1 + w * (Lg3 + w * (Lg5 + w * Lg7)));
    double R = t2 + t1;
    if (k == 0) {
        return f - (hfsq - s * (hfsq + R));
    }
    double dk = (double)k;
    return dk * ln2_hi - ((hfsq - (s * (hfsq + R) + (dk * ln2_lo + c))) - f);
}

float tsuzuri_math_log1p_f32(float x) {
    return (float)tsuzuri_math_log1p_f64((double)x);
}

/* Hyperbolic and inverse hyperbolic functions, logaddexp, sinc and the f32 atan2 (<= 1 ulp).
 * One rounding decides the result: the last step adds a small low part to a high part that is exact or keeps its error.
 * The tables are those of exp and log. The polynomials are minimax (Remez) fits; tests/math_minimax.py computes them.
 */
#include "libm.h"
#include "exp_data.h"
#include "log_data.h"

#define TZ_INLINE static inline __attribute__((always_inline))

typedef struct { double high, low; } tz_pair;

/* The first 24 bits: the product of two heads, and of a head and a constant with 29 bits, is exact. */
TZ_INLINE double tz_head(double x) { return (double)(float)x; }

/* exp(x + tail) = scale * (1 + rest) without the last rounding (error below 2^-61); 0 <= |x| < 700. */
TZ_INLINE tz_pair tz_exp_parts(double x, double tail) {
    double kd = __exp_data.invln2N * x + __exp_data.shift;
    uint64_t ki = asuint64(kd), idx = 2 * (ki % (1 << EXP_TABLE_BITS));
    kd -= __exp_data.shift;
    double r = x + kd * __exp_data.negln2hiN + kd * __exp_data.negln2loN, r2 = r * r;
    double rest = (asdouble(__exp_data.tab[idx]) + tail) + r + r2 * (__exp_data.poly[0] + r * __exp_data.poly[1]) + r2 * r2 * (__exp_data.poly[2] + r * __exp_data.poly[3]);
    return (tz_pair){ asdouble(__exp_data.tab[idx + 1] + (ki << (52 - EXP_TABLE_BITS))), rest };
}

TZ_INLINE tz_pair tz_exp2_parts(double x, double tail) {
    double kd = x + __exp_data.exp2_shift;
    uint64_t ki = asuint64(kd), idx = 2 * (ki % (1 << EXP_TABLE_BITS));
    kd -= __exp_data.exp2_shift;
    double r = x - kd, r2 = r * r;
    const double *c = __exp_data.exp2_poly;
    double rest = (asdouble(__exp_data.tab[idx]) + tail * c[0]) + r * c[0] + r2 * (c[1] + r * c[2]) + r2 * r2 * (c[3] + r * c[4]);
    return (tz_pair){ asdouble(__exp_data.tab[idx + 1] + (ki << (52 - EXP_TABLE_BITS))), rest };
}

/* log(u + u_low) + more * log(2) + tail for a normal u >= 1.06; the unrounded sum has an absolute error of about 2^-61. */
TZ_INLINE tz_pair tz_log_parts(double u, int has_low, double u_low, int more, double tail) {
    uint64_t ix = asuint64(u), tmp = ix - 0x3fe6000000000000;
    int i = (tmp >> (52 - LOG_TABLE_BITS)) % (1 << LOG_TABLE_BITS);
    double kd = (double)((int)((int64_t)tmp >> 52) + more), z = asdouble(ix - (tmp & 0xfffULL << 52));
    double low_part = has_low ? u_low * asdouble(0x3ff0000000000000 - (tmp & 0xfffULL << 52)) - __log_data.tab2[i].clo : -__log_data.tab2[i].clo;
    double r = (z - __log_data.tab2[i].chi) + low_part;
    r *= __log_data.tab[i].invc;
    double r2 = r * r;
    const double *a = __log_data.poly;
    double w = kd * __log_data.ln2hi + __log_data.tab[i].logc, high = w + r;
    double low = w - high + r + (kd * __log_data.ln2lo + tail);
    return (tz_pair){ high, low + r2 * a[0] + r * r2 * (a[1] + r * a[2] + r2 * (a[3] + r * a[4])) };
}

/* sinh(x) / x - 1 for |x| < 0.35, z = x^2; relative error of the result 2^-61. */
TZ_INLINE double tz_sinh_tail(double z) {
    double z2 = z * z;
    return z * (0x1.5555555555559p-3 + z * 0x1.111111110f48ap-7 + z2 * (0x1.a01a01b0d8cf0p-13 + z * 0x1.71ddf5b35193ap-19 + z2 * 0x1.af63ae2e0e202p-26));
}

/* (exp(ax) - exp(-ax)) / 2 with `minus`, else (exp(ax) + exp(-ax)) / 2; ax < 711. */
TZ_INLINE double tz_half_exp_sum(double ax, int minus) {
    if (ax >= 22.0) { /* exp(-ax) is below 2^-63 of the result */
        tz_pair e = tz_exp_parts(ax, -0.0);
        double eighth = asdouble(asuint64(e.high) - (3ULL << 52)); /* exp(ax) itself can overflow */
        return (eighth + eighth * e.low) * 4.0;
    }
    /* The two exponentials share the reduction: r changes its sign, so only the odd terms do. */
    double kd = __exp_data.invln2N * ax + __exp_data.shift;
    uint64_t ki = asuint64(kd), up = 2 * (ki % (1 << EXP_TABLE_BITS)), down = 2 * (-ki % (1 << EXP_TABLE_BITS));
    kd -= __exp_data.shift;
    double r = ax + kd * __exp_data.negln2hiN + kd * __exp_data.negln2loN, r2 = r * r;
    double even = r2 * (__exp_data.poly[0] + r2 * __exp_data.poly[2]), odd = r + r * r2 * (__exp_data.poly[1] + r2 * __exp_data.poly[3]);
    double e = asdouble(__exp_data.tab[up + 1] + (ki << (52 - EXP_TABLE_BITS)) - (1ULL << 52));
    double i = asdouble(__exp_data.tab[down + 1] + (-ki << (52 - EXP_TABLE_BITS)) - (1ULL << 52));
    double e_low = e * (asdouble(__exp_data.tab[up]) + (even + odd)), i_low = i * (asdouble(__exp_data.tab[down]) + (even - odd));
    double high = minus ? e - i : e + i;
    return high + (minus ? ((e - high) - i) + (e_low - i_low) : ((e - high) + i) + (e_low + i_low));
}

double tsuzuri_math_sinh_f64(double x) {
    double ax = __builtin_fabs(x), res;
    if (ax < 0.35) res = ax + ax * tz_sinh_tail(ax * ax);
    else if (ax < 711.0) res = tz_half_exp_sum(ax, 1);
    else res = x != x ? x : INFINITY;
    return __builtin_copysign(res, x);
}

float tsuzuri_math_sinh_f32(float x) {
    return (float)tsuzuri_math_sinh_f64((double)x);
}

double tsuzuri_math_cosh_f64(double x) {
    double ax = __builtin_fabs(x);
    if (ax < 711.0) return tz_half_exp_sum(ax, 0);
    return x != x ? x : INFINITY;
}

float tsuzuri_math_cosh_f32(float x) {
    return (float)tsuzuri_math_cosh_f64((double)x);
}

double tsuzuri_math_tanh_f64(double x) {
    double ax = __builtin_fabs(x), res;
    if (ax >= 20.0) return __builtin_copysign(1.0, x);
    if (ax < 0.55) {
        double z = ax * ax, z2 = z * z, z4 = z2 * z2;
        /* The constant term is added last, so that p has one rounding. */
        double p = -0x1.555555555554fp-2 + (z * 0x1.11111111107ebp-3 + (z2 * (-0x1.ba1ba1b981b0ep-5 + z * 0x1.664f485a554b2p-6)
            + z4 * ((-0x1.226e2f30b7e7ep-7 + z * 0x1.d6d29fe744f30p-9) + z2 * (-0x1.7d90099990c93p-10 + z * 0x1.34855e3dc96a4p-11)
            + z4 * (-0x1.e98080e4feda6p-13 + z * 0x1.5da330498b46dp-14 + z2 * -0x1.4782296a3d57cp-16))));
        res = ax + ax * z * p;
    } else {
        if (x != x) return x;
        /* 1 - 2 / (exp(2 ax) + 1); exp(2 ax) = 2^k (1 + r + rest), |r| <= ln(2) / 2 */
        double kd = ax * (2 * 1.44269504088896338700) + 0x1.8p52;
        uint64_t ki = asuint64(kd);
        kd -= 0x1.8p52;
        double r = 2.0 * ax - kd * 6.93147180369123816490e-01, tail = kd * -1.90821492927058770002e-10;
        double near_r = r + tail, z = near_r * near_r, z2 = z * z;
        double even = (0x1.0000000000000p-1 + z * 0x1.555555555555cp-5) + z2 * ((0x1.6c16c16c13ee3p-10 + z * 0x1.a01a01b192a07p-16) + z2 * (0x1.27e4c4d9363e8p-22 + z * 0x1.1f958371821d6p-29));
        double odd = (0x1.555555555555cp-3 + z * 0x1.111111110eb7ep-7) + z2 * ((0x1.a01a01b3cfc48p-13 + z * 0x1.71ddef5f77d58p-19) + z2 * 0x1.af6d29518e77bp-26);
        double scale = asdouble((ki << 52) + 0x3ff0000000000000);
        double sum = scale + 1.0, part = scale * r, near = sum + part, more = scale * (tail + z * (even + near_r * odd)), d = near + more;
        double low = ((scale - sum) + 1.0) + ((sum - near) + part) + ((near - d) + more);
        double q = 2.0 / d, high = 1.0 - q;
        res = high + (((1.0 - high) - q) + q * (q * 0.5) * low);
    }
    return __builtin_copysign(res, x);
}

float tsuzuri_math_tanh_f32(float x) {
    return (float)tsuzuri_math_tanh_f64((double)x);
}

/* asinh(y) / y - 1 for z = y^2 <= 0.28, relative error of the result 2^-59; acosh(1 + t) = 2 asinh(sqrt(t / 2)). */
TZ_INLINE double tz_asinh_tail(double z) {
    double z2 = z * z, z4 = z2 * z2;
    double p = (-0x1.5555555555513p-3 + z * 0x1.333333332b209p-4) + z2 * (-0x1.6db6db684313ap-5 + z * 0x1.f1c71a981b86bp-6)
        + z4 * ((-0x1.6e8b73ab38bcfp-6 + z * 0x1.1c4bc18eb3b0bp-6) + z2 * (-0x1.c95787733540cp-7 + z * 0x1.7893debf7228ep-7) + z4 * ((-0x1.359283e441e10p-7 + z * 0x1.da3ccbf73a672p-8) + z2 * (-0x1.205d8ac04fe52p-8 + z * 0x1.8622b793e15a6p-10)));
    return z * p;
}

double tsuzuri_math_asinh_f64(double x) {
    double ax = __builtin_fabs(x), res;
    if (ax < 0.525) {
        res = ax + ax * tz_asinh_tail(ax * ax);
    } else {
        tz_pair l;
        if (ax < 0x1p28) {
            /* log(u), u = ax + s. s - ax is exact and close to 1 / u, so e = 1 - (s - ax)(s + ax) is ax^2 + 1 - s^2. */
            double s = __builtin_sqrt(ax * ax + 1.0), u = ax + s, d = s - ax, d2 = d * d;
            double rest = (s - u) + ax, e = (1.0 - d * u) - d * rest;
            l = tz_log_parts(u, 0, 0.0, 0, (rest + e * d * (1.0 - 0.74 * d2)) * d);
        } else if (ax < INFINITY) {
            l = tz_log_parts(ax, 0, 0.0, 1, -0.0);
        } else {
            return x;
        }
        res = l.high + l.low;
    }
    return __builtin_copysign(res, x);
}

float tsuzuri_math_asinh_f32(float x) {
    return (float)tsuzuri_math_asinh_f64((double)x);
}

double tsuzuri_math_acosh_f64(double x) {
    if (x < 1.5) {
        if (x < 1.0) return (x - x) / (x - x);
        /* s = sqrt(2t): a head whose square is exact, and the rest. */
        double t = x - 1.0, s = __builtin_sqrt(t + t), head = tz_head(s);
        if (t == 0.0) return 0.0;
        return head + ((t + t - head * head) / (s + head) + s * tz_asinh_tail(0.5 * t));
    }
    tz_pair l;
    if (x < 0x1p28) {
        double s = __builtin_sqrt(x * x - 1.0), u = x + s, d = x - s, d2 = d * d;
        double rest = (x - u) + s, e = d * u - 1.0;
        l = tz_log_parts(u, 0, 0.0, 0, (rest + e * d * (1.0 + d2)) * d);
    } else if (x < INFINITY) {
        l = tz_log_parts(x, 0, 0.0, 1, -0.0);
    } else {
        return x; /* infinity or NaN */
    }
    return l.high + l.low;
}

float tsuzuri_math_acosh_f32(float x) {
    return (float)tsuzuri_math_acosh_f64((double)x);
}

double tsuzuri_math_atanh_f64(double x) {
    double ax = __builtin_fabs(x), res;
    if (ax < 0.25) {
        double z = ax * ax, z2 = z * z, z4 = z2 * z2;
        double p = (0x1.555555555555ap-2 + z * 0x1.99999999983a3p-3) + z2 * (0x1.24924925bfaa3p-3 + z * 0x1.c71c70c9ec1a1p-4)
            + z4 * ((0x1.745d5353b7a87p-4 + z * 0x1.3b0b1d84c54a5p-4) + z2 * (0x1.11d137488d996p-4 + z * 0x1.cdd63bdc06701p-5) + z4 * 0x1.1f89788e17257p-4);
        res = ax + ax * z * p;
    } else if (ax < 1.0) {
        /* log((1 + ax) / (1 - ax)) / 2: the remainder of the division needs only two digits of 1 / (1 + ax). */
        double a = 1.0 + ax, b = 1.0 - ax, q = a / b, head = tz_head(q), b_head = tz_head(b);
        double rest = ((a - head * b_head) - head * (b - b_head)) - (q - head) * b + ((ax - (a - 1.0)) - q * ((1.0 - b) - ax));
        tz_pair l = tz_log_parts(q, 0, 0.0, 0, rest * (1.29 - 0.395 * a));
        res = 0.5 * (l.high + l.low);
    } else {
        if (ax == 1.0) return __builtin_copysign(INFINITY, x);
        return x != x ? x : (x - x) / (x - x);
    }
    return __builtin_copysign(res, x);
}

float tsuzuri_math_atanh_f32(float x) {
    return (float)tsuzuri_math_atanh_f64((double)x);
}

/* log(exp(x) + exp(y)); `base2` selects log2(2^x + 2^y). Absolute error of log(1 + exp(d)) below 2^-60. */
TZ_INLINE double tz_logaddexp(double x, double y, int base2) {
    double hi = x > y ? x : y, lo = x > y ? y : x, d = lo - hi;
    if (!(d > (base2 ? -60.0 : -40.0))) { /* log(1 + e) is e to 57 bits */
        if (x == y || x != x || y != y) return x == y ? x : x + y;
        return hi + (base2 ? tsuzuri_math_exp2_f64(d) * 1.44269504088896340735992468100189214 : tsuzuri_math_exp_f64(d));
    }
    if (base2 && d == 0.0) return x + 1.0;
    double v = d - lo, d_low = (lo - (d - v)) - (hi + v);
    tz_pair e = base2 ? tz_exp2_parts(d, d_low) : tz_exp_parts(d, d_low), l;
    double part = e.high * e.low;
    if (e.high < 0.0625 && __builtin_fabs(hi) < 0.25) { /* the result can be small: keep the relative error */
        const double *b = __log_data.poly1;
        double r = e.high + part, r2 = r * r, r3 = r * r2;
        l.high = e.high;
        l.low = part + (r2 * b[0] + r3 * (b[1] + r * b[2] + r2 * b[3] + r3 * (b[4] + r * b[5] + r2 * b[6] + r3 * (b[7] + r * b[8] + r2 * b[9] + r3 * b[10]))));
    } else {
        double sum = 1.0 + e.high, u = sum + part, rest = (1.0 - sum) + e.high + ((sum - u) + part);
        l = tz_log_parts(u, 1, rest, 0, -0.0);
    }
    if (base2) {
        double head = tz_head(l.high), low = l.high - head + l.low;
        l.low = low * 0x1.7154765000000p+0 + (l.high + l.low) * 0x1.5c17f0bbbe880p-31;
        l.high = head * 0x1.7154765000000p+0;
    }
    double sum = hi + l.high, w = sum - hi;
    return sum + (((hi - (sum - w)) + (l.high - w)) + l.low);
}

double tsuzuri_math_logaddexp_f64(double x, double y) { return tz_logaddexp(x, y, 0); }

float tsuzuri_math_logaddexp_f32(float x, float y) {
    return (float)tsuzuri_math_logaddexp_f64((double)x, (double)y);
}

double tsuzuri_math_logaddexp2_f64(double x, double y) { return tz_logaddexp(x, y, 1); }

float tsuzuri_math_logaddexp2_f32(float x, float y) {
    return (float)tsuzuri_math_logaddexp2_f64((double)x, (double)y);
}

/* Normalized sinc: sin(pi * x) / (pi * x), 1.0 at x == 0, 0.0 at non-zero integers and +-Inf.
 * ax = n + r with |r| <= 1/2 exactly, and sinc(x) = (-1)^n * r * sinc(r) / ax, so pi appears only in the coefficients. */
double tsuzuri_math_sinc_f64(double x) {
    double ax = __builtin_fabs(x);
    if (!(ax < 0x1p52)) return x != x ? x : 0.0;
    double shifted = ax + 0x1p52, r = ax - (shifted - 0x1p52);
    double r_head = tz_head(r), r_low = r - r_head, z = r * r, z_head = tz_head(z), z2 = z * z;
    double z_low = (r_head * r_head - z_head) + r_low * (r + r_head);
    double q = (0x1.9f9cb402bc440p-1 + z * -0x1.86a8e4720acd1p-3) + z2 * ((0x1.ac6805ccda7ddp-6 + z * -0x1.338169ac1a5f1p-9) + z2 * (0x1.3746a73e622bfp-13 + z * -0x1.d3e853695c4fcp-18 + z2 * 0x1.075d6c11e2b1bp-22));
    /* sinc(r) = 1 - pi^2 / 6 * z + q * z^2 */
    double product = z_head * 0x1.a51a662000000p+0, high = 1.0 - product;
    double low = ((1.0 - high) - product) - (z_low * 0x1.a51a662000000p+0 + z * 0x1.4c1f4c8c39ec5p-30) + q * z2;
    if (ax <= 0.5) return high + low;
    double s = high + low, s_head = tz_head(s), s_low = (high - s_head) + low;
    double inverse = 1.0 / ax, ax_head = tz_head(ax), t = tz_head(r * s * inverse);
    double rest = ((r_head * s_head - t * ax_head) + (r_low * s_head - t * (ax - ax_head))) + r * s_low;
    double res = t + rest * inverse;
    return asdouble(asuint64(res) ^ (asuint64(shifted) << 63)) + 0.0;
}

float tsuzuri_math_sinc_f32(float x) {
    return (float)tsuzuri_math_sinc_f64((double)x);
}

/* The quotient and the polynomial are f64, so one rounding decides the f32 result (<= 0.51 ulp).
 * The octant selects table entries, not branches: its bits are random for ordinary points. */
float tsuzuri_math_atan2_f32(float y, float x) {
    static const struct { double base, sign; } octants[] = {
        { 0.0, 1.0 }, { M_PI_2, -1.0 }, { M_PI, -1.0 }, { M_PI_2, 1.0 },
        { -0.0, -1.0 }, { -M_PI_2, 1.0 }, { -M_PI, 1.0 }, { -M_PI_2, -1.0 },
    };
    /* One packed conversion: the scalar one keeps the upper half of its register on x86, which chains the calls. */
    typedef float tz_v2f __attribute__((vector_size(8)));
    typedef double tz_v2d __attribute__((vector_size(16)));
    tz_v2d wide = __builtin_convertvector(((tz_v2f){ y, x }), tz_v2d);
    double dy = wide[0], dx = wide[1], ay = __builtin_fabs(dy), ax = __builtin_fabs(dx);
    double q = (ay < ax ? ay : ax) / (ax > ay ? ax : ay), z = q * q, z2 = z * z, z4 = z2 * z2;
    double p = (-0x1.5555515fcf791p-2 + z * 0x1.9997fd0b837e8p-3) + z2 * (-0x1.24750334e6881p-3 + z * 0x1.c50713e7ec861p-4)
        + z4 * ((-0x1.69385ac3f62fap-4 + z * 0x1.14df4f9e9ccebp-4) + z2 * (-0x1.7033b0c217600p-5 + z * 0x1.74e80d8eee4cdp-6) + z4 * (-0x1.e673ac392dbf9p-8 + z * 0x1.2980c2c3ac078p-10));
    int octant = (ay > ax) + (int)(asuint64(dx) >> 63) * 2 + (int)(asuint64(dy) >> 63) * 4;
    double angle = q + q * z * p;
    if (q != q) {
        double sum = ay + ax; /* NaN only for a NaN argument */
        if (sum != sum) return (float)sum;
        angle = sum == 0.0 ? 0.0 : M_PI_4; /* both zero, or both infinite */
    }
    return (float)(octants[octant].base + octants[octant].sign * angle);
}

double tsuzuri_math_degrees_f64(double x) {
    return x * 57.29577951308232087679815481410517033;
}

float tsuzuri_math_degrees_f32(float x) {
    return (float)((double)x * 57.29577951308232087679815481410517033);
}

double tsuzuri_math_radians_f64(double x) {
    return x * 0.0174532925199432957692369076848861271;
}

float tsuzuri_math_radians_f32(float x) {
    return (float)((double)x * 0.0174532925199432957692369076848861271);
}

/* frexp decomposed into mantissa and exponent helpers (avoids pointer ABI in LLVM). */
double tsuzuri_math_frexp_mant_f64(double x) {
    uint64_t u = tz_f64_to_bits(x);
    int ee = (int)((u >> 52) & 0x7ff);
    if (ee == 0) {
        if (x == 0.0) return x;
        x *= 0x1p64;
        u = tz_f64_to_bits(x);
    } else if (ee == 0x7ff) {
        return x;
    }
    u = (u & UINT64_C(0x800fffffffffffff)) | UINT64_C(0x3fe0000000000000);
    return tz_bits_to_f64(u);
}

int32_t tsuzuri_math_frexp_exp_f64(double x) {
    uint64_t u = tz_f64_to_bits(x);
    int ee = (int)((u >> 52) & 0x7ff);
    if (ee == 0) {
        if (x == 0.0) return 0;
        x *= 0x1p64;
        u = tz_f64_to_bits(x);
        ee = (int)((u >> 52) & 0x7ff);
        return (int32_t)(ee - 0x3fe - 64);
    }
    if (ee == 0x7ff) return 0;
    return (int32_t)(ee - 0x3fe);
}

float tsuzuri_math_frexp_mant_f32(float x) {
    uint32_t u = tz_f32_to_bits(x);
    int ee = (int)((u >> 23) & 0xff);
    if (ee == 0) {
        if (x == 0.0f) return x;
        x *= 0x1p32f;
        u = tz_f32_to_bits(x);
    } else if (ee == 0xff) {
        return x;
    }
    u = (u & 0x807fffffu) | 0x3f000000u;
    return tz_bits_to_f32(u);
}

int32_t tsuzuri_math_frexp_exp_f32(float x) {
    uint32_t u = tz_f32_to_bits(x);
    int ee = (int)((u >> 23) & 0xff);
    if (ee == 0) {
        if (x == 0.0f) return 0;
        x *= 0x1p32f;
        u = tz_f32_to_bits(x);
        ee = (int)((u >> 23) & 0xff);
        return (int32_t)(ee - 0x7e - 32);
    }
    if (ee == 0xff) return 0;
    return (int32_t)(ee - 0x7e);
}

/* Exact IEEE 754 nextafter (musl algorithm). */
double tsuzuri_math_nextafter_f64(double x, double y) {
    if (tz_f64_isnan(x) || tz_f64_isnan(y)) return x + y;
    if (x == y) return y;
    uint64_t ux = tz_f64_to_bits(x);
    uint64_t ax = ux & UINT64_C(0x7fffffffffffffff);
    if (ax == 0) {
        return tz_bits_to_f64((tz_f64_to_bits(y) & UINT64_C(0x8000000000000000)) | UINT64_C(1));
    }
    uint64_t uy = tz_f64_to_bits(y);
    uint64_t ay = uy & UINT64_C(0x7fffffffffffffff);
    if ((ux >> 63) != (uy >> 63) || ax > ay) {
        ux--;
    } else {
        ux++;
    }
    return tz_bits_to_f64(ux);
}

float tsuzuri_math_nextafter_f32(float x, float y) {
    uint32_t ux = tz_f32_to_bits(x);
    uint32_t uy = tz_f32_to_bits(y);
    uint32_t ax = ux & 0x7fffffffu;
    uint32_t ay = uy & 0x7fffffffu;
    if (ax > 0x7f800000u || ay > 0x7f800000u) return x + y;
    if (x == y) return y;
    if (ax == 0) {
        return tz_bits_to_f32((uy & 0x80000000u) | 1u);
    }
    if ((ux >> 31) != (uy >> 31) || ax > ay) {
        ux--;
    } else {
        ux++;
    }
    return tz_bits_to_f32(ux);
}
