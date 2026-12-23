/* math.c - math functions using the x87 FPU, which has instructions for sin, cos, atan, log2 and 2^x
   and computes in 80 bits (more precise than double), so results come out right in the last digit nearly always. */
#include <math.h>
#include <stdint.h>

typedef long double ld;

double fabs(double x) { return __builtin_fabs(x); }
float fabsf(float x) { return __builtin_fabsf(x); }
/* sqrtsd: one SSE2 instruction. Written as asm: __builtin_sqrt would compile into a call to sqrt
   (to set errno for negative numbers), and that is this very function: it called itself forever. */
double sqrt(double x) { double r; __asm__("sqrtsd %1, %0" : "=x"(r) : "x"(x)); return r; }

static ld x87_rint(ld x) { ld r; __asm__("frndint" : "=t"(r) : "0"(x)); return r; }

double trunc(double x) {
    if (!(fabs(x) < 4503599627370496.0)) return x; /* 2^52 or more (or nan): already whole */
    return (double)(int64_t)x;
}
double floor(double x) { double t = trunc(x); return t > x ? t - 1 : t; }
double ceil(double x) { double t = trunc(x); return t < x ? t + 1 : t; }
float floorf(float x) { return (float)floor(x); }
float ceilf(float x) { return (float)ceil(x); }
float roundf(float x) { return (float)round(x); }
float truncf(float x) { return (float)trunc(x); }
float sqrtf(float x) { return (float)sqrt(x); }
long lroundf(float x) { return (long)round(x); }
double round(double x) { return x < 0 ? -floor(-x + 0.5) : floor(x + 0.5); }

double fmod(double x, double y) {
    ld r, a = x, b = y;
    /* fprem gives a partial remainder; repeat until the FPU says it is done (C2 flag cleared) */
    __asm__("1: fprem; fnstsw %%ax; testw $0x400, %%ax; jnz 1b" : "=t"(r) : "0"(a), "u"(b) : "ax", "cc");
    return (double)r;
}

double modf(double x, double *ip) {
    double t = trunc(x);
    *ip = t;
    return isinf(x) ? (x > 0 ? 0.0 : -0.0) : x - t;
}

/* 2^x for any x: split into whole part (fscale) and fraction (f2xm1 works for |f| <= 1) */
static ld exp2l_x87(ld x) {
    if (x != x) return x;
    if (x > 16384) return __builtin_infl();
    if (x < -16500) return 0;
    ld i = x87_rint(x), f = x - i, r;
    __asm__("f2xm1" : "=t"(r) : "0"(f));
    r += 1;
    __asm__("fscale" : "=t"(r) : "0"(r), "u"(i));
    return r;
}
static ld log2l_x87(ld x) { ld r; __asm__("fld1; fxch; fyl2x" : "=t"(r) : "0"(x) : "st(1)"); return r; }

double exp2(double x) { return (double)exp2l_x87(x); }
double exp(double x) { return (double)exp2l_x87((ld)x * 1.442695040888963407359924681001892137L); }
double log2(double x) {
    if (x < 0 || x != x) return __builtin_nan("");
    if (x == 0) return -__builtin_inf();
    return (double)log2l_x87(x);
}
double log(double x) { ld r; if (x <= 0 || x != x) return log2(x); __asm__("fldln2; fxch; fyl2x" : "=t"(r) : "0"((ld)x) : "st(1)"); return (double)r; }
double log10(double x) { ld r; if (x <= 0 || x != x) return log2(x); __asm__("fldlg2; fxch; fyl2x" : "=t"(r) : "0"((ld)x) : "st(1)"); return (double)r; }

double pow(double x, double y) {
    if (y == 0 || x == 1) return 1;
    if (x != x || y != y) return __builtin_nan("");
    int y_int = trunc(y) == y;
    int y_odd = y_int && fabs(y) < 9007199254740992.0 && ((int64_t)y & 1);
    if (x == 0) {
        if (y < 0) return y_odd ? __builtin_copysign(__builtin_inf(), x) : __builtin_inf();
        return y_odd ? x : 0;
    }
    if (isinf(y)) {
        if (fabs(x) == 1) return 1;
        return (fabs(x) > 1) == (y > 0) ? __builtin_inf() : 0;
    }
    if (x < 0) {
        if (!y_int) return __builtin_nan(""); /* (-8)^0.5 has no real answer */
        double r = (double)exp2l_x87((ld)y * log2l_x87(-(ld)x));
        return y_odd ? -r : r;
    }
    if (y_int && fabs(y) <= 64) {
        /* whole powers by multiplying: exact for small cases like 2^10 or 10^3 */
        ld r = 1, b = x;
        int64_t n = (int64_t)fabs(y);
        while (n) { if (n & 1) r *= b; b *= b; n >>= 1; }
        return (double)(y < 0 ? 1 / r : r);
    }
    return (double)exp2l_x87((ld)y * log2l_x87(x));
}

/* fsin/fcos/fptan work for |x| < 2^63; reduce first with fprem1 by 2*pi for large inputs */
static ld reduce(ld x) {
    if (fabs((double)x) < 1e15) return x;
    ld r, twopi = 6.283185307179586476925286766559L;
    __asm__("1: fprem1; fnstsw %%ax; testw $0x400, %%ax; jnz 1b" : "=t"(r) : "0"(x), "u"(twopi) : "ax", "cc");
    return r;
}
double sin(double x) { if (isinf(x)) return __builtin_nan(""); ld r; __asm__("fsin" : "=t"(r) : "0"(reduce(x))); return (double)r; }
double cos(double x) { if (isinf(x)) return __builtin_nan(""); ld r; __asm__("fcos" : "=t"(r) : "0"(reduce(x))); return (double)r; }
double tan(double x) {
    if (isinf(x)) return __builtin_nan("");
    ld r, one;
    __asm__("fptan" : "=t"(one), "=u"(r) : "0"(reduce(x))); /* fptan pushes 1.0 after the result */
    return (double)r;
}
double atan2(double y, double x) { ld r; __asm__("fpatan" : "=t"(r) : "0"((ld)x), "u"((ld)y) : "st(1)"); return (double)r; }
double atan(double x) { return atan2(x, 1.0); }
double asin(double x) { if (fabs(x) > 1) return __builtin_nan(""); return atan2(x, sqrt((1 - x) * (1 + x))); }
double acos(double x) { if (fabs(x) > 1) return __builtin_nan(""); return atan2(sqrt((1 - x) * (1 + x)), x); }
double sinh(double x) { double e = exp(x); return (e - 1 / e) / 2; }
double cosh(double x) { double e = exp(x); return (e + 1 / e) / 2; }
double tanh(double x) { if (fabs(x) > 20) return x > 0 ? 1 : -1; double e = exp(2 * x); return (e - 1) / (e + 1); }

/* frexp: x = m * 2^e with 0.5 <= |m| < 1   ldexp: m * 2^e */
double frexp(double x, int *e) {
    union { double d; uint64_t u; } v = { x };
    int ex = (int)(v.u >> 52 & 0x7ff);
    if (ex == 0) {
        if (x == 0) { *e = 0; return x; }
        v.d = x * 18446744073709551616.0; /* subnormal: scale up by 2^64 first */
        ex = (int)(v.u >> 52 & 0x7ff) - 64;
    } else if (ex == 0x7ff) { *e = 0; return x; }
    *e = ex - 1022;
    v.u = (v.u & ~(0x7ffULL << 52)) | (1022ULL << 52);
    return v.d;
}
double ldexp(double x, int e) {
    ld r;
    __asm__("fscale" : "=t"(r) : "0"((ld)x), "u"((ld)e));
    return (double)r;
}

/* cube root: pow() gives the first guess, one Newton step makes it exact for perfect cubes */
double cbrt(double x) {
    if (x == 0 || x != x || x - x != 0) return x; /* 0, nan, inf */
    double a = x < 0 ? -x : x, r = pow(a, 1.0 / 3.0);
    r -= (r * r * r - a) / (3 * r * r);
    return x < 0 ? -r : r;
}

/* ---------- the rest of C99 that QuickJS needs ---------- */
double scalbn(double x, int e) { return ldexp(x, e); }
double copysign(double x, double y) { return __builtin_copysign(x, y); }
/* rounds halves to the even number, as the FPU is set */
double rint(double x) { return fabs(x) < 4503599627370496.0 ? copysign((double)x87_rint(x), x) : x; }
double nearbyint(double x) { return rint(x); }
long lrint(double x) { return (long)rint(x); }
double fmin(double x, double y) { return x != x ? y : y != y ? x : x < y || (x == y && signbit(x)) ? x : y; }
double fmax(double x, double y) { return x != x ? y : y != y ? x : x > y || (x == y && !signbit(x)) ? x : y; }
double hypot(double x, double y) {
    if (isinf(x) || isinf(y)) return __builtin_inf();
    ld a = x, b = y, r = a * a + b * b; /* 80 bits: the squares do not overflow */
    __asm__("fsqrt" : "=t"(r) : "0"(r));
    return (double)r;
}
/* log(1 + x) without losing the small x */
static ld log1pl_x87(ld x) {
    ld r;
    if (x > -0.29L && x < 0.29L) __asm__("fldln2; fxch; fyl2xp1" : "=t"(r) : "0"(x) : "st(1)");
    else __asm__("fldln2; fxch; fyl2x" : "=t"(r) : "0"(1 + x) : "st(1)");
    return r;
}
double log1p(double x) {
    if (x < -1 || x != x) return __builtin_nan("");
    if (x == -1) return -__builtin_inf();
    if (x == 0 || isinf(x)) return x;
    return (double)log1pl_x87(x);
}
double expm1(double x) {
    if (x == 0 || x != x) return x;
    ld y = (ld)x * 1.442695040888963407359924681001892137L, r;
    if (y > -1 && y < 1) { __asm__("f2xm1" : "=t"(r) : "0"(y)); return (double)r; }
    return (double)(exp2l_x87(y) - 1);
}
double asinh(double x) {
    if (x == 0 || x != x || isinf(x)) return x;
    ld a = fabs(x), q = a * a, root;
    __asm__("fsqrt" : "=t"(root) : "0"(q + 1));
    return copysign((double)log1pl_x87(a + q / (1 + root)), x);
}
double acosh(double x) {
    if (x < 1 || x != x) return __builtin_nan("");
    if (isinf(x)) return x;
    ld t = (ld)x - 1, root;
    __asm__("fsqrt" : "=t"(root) : "0"(t * (t + 2)));
    return (double)log1pl_x87(t + root);
}
double atanh(double x) {
    if (x < -1 || x > 1 || x != x) return __builtin_nan("");
    if (x == 0) return x;
    if (fabs(x) == 1) return copysign(__builtin_inf(), x);
    ld a = fabs(x);
    return copysign((double)(log1pl_x87(2 * a / (1 - a)) / 2), x);
}
