#ifndef _MATH_H
#define _MATH_H
#define HUGE_VAL (__builtin_huge_val())
#define HUGE_VALF (__builtin_huge_valf())
#define INFINITY (__builtin_inff())
#define NAN (__builtin_nanf(""))
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define signbit(x) __builtin_signbit(x)
#define M_PI 3.14159265358979323846
#define M_PI_2 1.57079632679489661923
#define M_PI_4 0.78539816339744830962
#define M_E 2.7182818284590452354
#define M_LN2 0.69314718055994530942
#define M_SQRT2 1.41421356237309504880
double fabs(double x); double floor(double x); double ceil(double x); double trunc(double x); double round(double x);
double fmod(double x, double y); double sqrt(double x); double exp(double x); double exp2(double x);
double log(double x); double log2(double x); double log10(double x); double cbrt(double x);
double pow(double x, double y);
double sin(double x); double cos(double x); double tan(double x); double asin(double x); double acos(double x);
double atan(double x); double atan2(double y, double x); double sinh(double x); double cosh(double x); double tanh(double x);
double scalbn(double x, int e); double copysign(double x, double y); long lrint(double x); double hypot(double x, double y);
double acosh(double x); double asinh(double x); double atanh(double x); double expm1(double x); double log1p(double x);
double rint(double x); double nearbyint(double x); double fmin(double x, double y); double fmax(double x, double y);
double frexp(double x, int *e); double ldexp(double x, int e); double modf(double x, double *ip);
float floorf(float x); float ceilf(float x); float roundf(float x); float truncf(float x); float sqrtf(float x); long lroundf(float x); float fabsf(float x);
#endif
