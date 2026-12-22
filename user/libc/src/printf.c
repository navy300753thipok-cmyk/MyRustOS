/* printf.c - the printf family and strtod.
   Floating point uses the x87 "long double" (64-bit mantissa, 3 more decimal digits than double),
   so printing a double with up to 17 significant digits comes out right. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdarg.h>
#include <stdint.h>
#include <ctype.h>

typedef struct { char *buf; size_t cap, len; FILE *file; } Out;

static void put(Out *o, const char *s, size_t n) {
    if (o->file) { fwrite(s, 1, n, o->file); o->len += n; return; }
    for (size_t i = 0; i < n; i++, o->len++)
        if (o->len + 1 < o->cap) o->buf[o->len] = s[i];
}
static void pad(Out *o, char c, int n) { while (n-- > 0) put(o, &c, 1); }

/* 10^k as long double (exact up to 10^27) */
static long double pow10l(int k) {
    long double r = 1, b = 10;
    unsigned n = k < 0 ? -k : k;
    while (n) { if (n & 1) r *= b; b *= b; n >>= 1; }
    return k < 0 ? 1 / r : r;
}
static long double log10l_x87(long double x) {
    long double r;
    __asm__("fldlg2; fxch; fyl2x" : "=t"(r) : "0"(x) : "st(1)");
    return r;
}
static long double rintl_x87(long double x) { long double r; __asm__("frndint" : "=t"(r) : "0"(x)); return r; }

/* first n significant digits (n <= 19) of x > 0, rounded; *e = power of ten of the first digit */
static void sig_digits(long double x, int n, char *out, int *e) {
    int ex = (int)log10l_x87(x);
    if (log10l_x87(x) < 0 && (long double)ex != log10l_x87(x)) ex--; /* floor */
    uint64_t lim = 1;
    for (int i = 1; i < n; i++) lim *= 10; /* 10^(n-1) */
    long double v = rintl_x87(x * pow10l(n - 1 - ex));
    if (v >= (long double)lim * 10) { ex++; v = rintl_x87(x * pow10l(n - 1 - ex)); }
    else if (v < (long double)lim) { ex--; v = rintl_x87(x * pow10l(n - 1 - ex)); }
    if (v >= (long double)lim * 10) { v /= 10; ex++; } /* 9.99.. rounded up to 10.0 */
    uint64_t d = (uint64_t)v;
    for (int i = n - 1; i >= 0; i--) { out[i] = (char)('0' + d % 10); d /= 10; }
    *e = ex;
}

#define F_MINUS 1
#define F_PLUS 2
#define F_SPACE 4
#define F_HASH 8
#define F_ZERO 16

/* body of a number (without sign) → buf; returns length */
static int fmt_float(char *buf, long double x, int prec, char conv, int flags) {
    char dig[40];
    int n = 0, e;
    int upper = isupper((unsigned char)conv);
    char c = (char)tolower((unsigned char)conv);
    if (x != x) return (int)strlen(strcpy(buf, upper ? "NAN" : "nan"));
    if (x > 1e4932L || x > __LDBL_MAX__) return (int)strlen(strcpy(buf, upper ? "INF" : "inf"));
    if (prec < 0) prec = 6;
    if (c == 'g') {
        int p = prec == 0 ? 1 : prec;
        int ex = 0;
        if (x != 0) { char t[20]; sig_digits(x, p > 19 ? 19 : p, t, &ex); }
        if (ex < -4 || ex >= p) { c = 'e'; prec = p - 1; }
        else { c = 'f'; prec = p - 1 - ex; }
        int len = fmt_float(buf, x, prec, upper ? (char)toupper(c) : c, flags);
        if (!(flags & F_HASH) && strchr(buf, '.')) {
            /* %g drops zeros at the end of the fraction (and the point if nothing is left) */
            char *exp = strpbrk(buf, "eE");
            char tail[16] = "";
            if (exp) { strcpy(tail, exp); *exp = 0; }
            len = (int)strlen(buf);
            while (len > 0 && buf[len - 1] == '0') len--;
            if (len > 0 && buf[len - 1] == '.') len--;
            buf[len] = 0;
            strcat(buf, tail);
            len = (int)strlen(buf);
        }
        return len;
    }
    if (c == 'e') {
        int nd = prec + 1;
        if (x == 0) { memset(dig, '0', 19); e = 0; }
        else sig_digits(x, nd > 19 ? 19 : nd, dig, &e);
        buf[n++] = dig[0];
        if (prec > 0 || (flags & F_HASH)) buf[n++] = '.';
        for (int i = 1; i < nd && n < 300; i++) buf[n++] = i < 19 ? dig[i] : '0';
        buf[n++] = upper ? 'E' : 'e';
        buf[n++] = e < 0 ? '-' : '+';
        int ae = e < 0 ? -e : e;
        if (ae >= 100) buf[n++] = (char)('0' + ae / 100);
        buf[n++] = (char)('0' + ae / 10 % 10);
        buf[n++] = (char)('0' + ae % 10);
        buf[n] = 0;
        return n;
    }
    /* 'f': digits before the point = e + 1 */
    if (prec > 60) prec = 60;
    if (x == 0) e = 0, memset(dig, '0', 19);
    else {
        int nd;
        sig_digits(x, 19, dig, &e);
        nd = e + 1 + prec; /* significant digits we need */
        if (nd <= 0) {
            /* rounds to 0 or to one unit in the last place */
            e = 0;
            memset(dig, '0', 19);
            if (nd == 0 && x * pow10l(prec) >= 0.5L) { dig[0] = '1'; e = -prec; }
        } else if (nd < 19) {
            sig_digits(x, nd, dig, &e);
            if (e + 1 + prec > nd) dig[nd] = '0'; /* rounding added a digit in front */
            for (int i = nd; i < 19; i++) dig[i] = '0';
        }
    }
    int k = 0; /* index into dig */
    if (e < 0) buf[n++] = '0';
    for (int i = e; i >= 0 && n < 360; i--) buf[n++] = k < 19 ? dig[k++] : '0';
    if (prec > 0 || (flags & F_HASH)) buf[n++] = '.';
    for (int i = 1; i <= prec; i++) {
        int pos = -i; /* power of ten of this digit */
        buf[n++] = pos > e ? '0' : (k < 19 ? dig[k++] : '0');
    }
    buf[n] = 0;
    return n;
}

static int format(Out *o, const char *fmt, va_list ap) {
    char tmp[400];
    for (; *fmt; fmt++) {
        if (*fmt != '%') {
            const char *s = fmt;
            while (fmt[1] && fmt[1] != '%') fmt++;
            put(o, s, (size_t)(fmt - s + 1));
            continue;
        }
        fmt++;
        int flags = 0, width = -1, prec = -1, len = 0; /* len: 1 = l, 2 = ll, -1 = h, -2 = hh, 3 = L */
        for (;; fmt++) {
            if (*fmt == '-') flags |= F_MINUS;
            else if (*fmt == '+') flags |= F_PLUS;
            else if (*fmt == ' ') flags |= F_SPACE;
            else if (*fmt == '#') flags |= F_HASH;
            else if (*fmt == '0') flags |= F_ZERO;
            else break;
        }
        if (*fmt == '*') { width = va_arg(ap, int); fmt++; if (width < 0) { flags |= F_MINUS; width = -width; } }
        else if (isdigit((unsigned char)*fmt)) { width = 0; while (isdigit((unsigned char)*fmt)) width = width * 10 + *fmt++ - '0'; }
        if (*fmt == '.') {
            fmt++;
            prec = 0;
            if (*fmt == '*') { prec = va_arg(ap, int); fmt++; }
            else while (isdigit((unsigned char)*fmt)) prec = prec * 10 + *fmt++ - '0';
        }
        for (;; fmt++) {
            if (*fmt == 'l') len = len == 1 ? 2 : 1;
            else if (*fmt == 'h') len = len == -1 ? -2 : -1;
            else if (*fmt == 'L') len = 3;
            else if (*fmt == 'z' || *fmt == 'j' || *fmt == 't') len = 1;
            else break;
        }
        char conv = *fmt;
        if (!conv) break;
        const char *body = tmp;
        int blen = 0;
        char sign = 0;
        const char *prefix = "";
        switch (conv) {
        case '%': put(o, "%", 1); continue;
        case 'c': tmp[0] = (char)va_arg(ap, int); blen = 1; break;
        case 's': {
            const char *s = va_arg(ap, const char *);
            if (!s) s = "(null)";
            size_t l = strlen(s);
            if (prec >= 0 && (size_t)prec < l) l = (size_t)prec;
            body = s; blen = (int)l;
            prec = -1;
            break;
        }
        case 'n': *va_arg(ap, int *) = (int)o->len; continue;
        case 'd': case 'i': case 'u': case 'x': case 'X': case 'o': case 'p': {
            unsigned long long v;
            int base = conv == 'x' || conv == 'X' || conv == 'p' ? 16 : conv == 'o' ? 8 : 10;
            if (conv == 'p') { v = (uintptr_t)va_arg(ap, void *); prefix = "0x"; }
            else if (conv == 'd' || conv == 'i') {
                long long s = len >= 2 ? va_arg(ap, long long) : len == 1 ? va_arg(ap, long) : va_arg(ap, int);
                if (len == -1) s = (short)s; else if (len == -2) s = (signed char)s;
                if (s < 0) { sign = '-'; v = -(unsigned long long)s; } else v = (unsigned long long)s;
                if (!sign && (flags & F_PLUS)) sign = '+'; else if (!sign && (flags & F_SPACE)) sign = ' ';
            } else {
                v = len >= 2 ? va_arg(ap, unsigned long long) : len == 1 ? va_arg(ap, unsigned long) : va_arg(ap, unsigned);
                if (len == -1) v = (unsigned short)v; else if (len == -2) v = (unsigned char)v;
                if ((flags & F_HASH) && v && base == 16) prefix = conv == 'X' ? "0X" : "0x";
            }
            const char *digits = conv == 'X' ? "0123456789ABCDEF" : "0123456789abcdef";
            char *end = tmp + sizeof tmp, *p = end;
            while (v) { *--p = digits[v % (unsigned)base]; v /= (unsigned)base; }
            if (conv == 'o' && (flags & F_HASH) && (p == end || *p != '0')) *--p = '0';
            while (end - p < prec) *--p = '0';
            if (p == end && prec != 0) *--p = '0';
            body = p; blen = (int)(end - p);
            if (prec >= 0) flags &= ~F_ZERO;
            prec = -1;
            break;
        }
        case 'f': case 'F': case 'e': case 'E': case 'g': case 'G': case 'a': case 'A': {
            long double x = len == 3 ? va_arg(ap, long double) : (long double)va_arg(ap, double);
            if (__builtin_signbit(x)) { sign = '-'; x = -x; }
            else if (flags & F_PLUS) sign = '+';
            else if (flags & F_SPACE) sign = ' ';
            if (conv == 'a' || conv == 'A') conv = 'e', prec = prec < 0 ? 13 : prec; /* close enough */
            blen = fmt_float(tmp, x, prec, conv, flags);
            if (x != x || x > __LDBL_MAX__) flags &= ~F_ZERO;
            prec = -1;
            break;
        }
        default: put(o, fmt - 1, 2); continue;
        }
        int total = blen + (sign != 0) + (int)strlen(prefix);
        if (!(flags & F_MINUS) && !(flags & F_ZERO)) pad(o, ' ', width - total);
        if (sign) put(o, &sign, 1);
        put(o, prefix, strlen(prefix));
        if (!(flags & F_MINUS) && (flags & F_ZERO)) pad(o, '0', width - total);
        put(o, body, (size_t)blen);
        if (flags & F_MINUS) pad(o, ' ', width - total);
    }
    return (int)o->len;
}

int vsnprintf(char *s, size_t n, const char *fmt, va_list ap) {
    Out o = { s, n, 0, 0 };
    format(&o, fmt, ap);
    if (n) s[o.len < n ? o.len : n - 1] = 0;
    return (int)o.len;
}
int vsprintf(char *s, const char *fmt, va_list ap) { return vsnprintf(s, (size_t)-1 >> 1, fmt, ap); }
int vfprintf(FILE *f, const char *fmt, va_list ap) {
    Out o = { 0, 0, 0, f };
    flockfile(f); /* one printf = one piece, also with threads */
    int r = format(&o, fmt, ap);
    funlockfile(f);
    return r;
}
int vprintf(const char *fmt, va_list ap) { return vfprintf(stdout, fmt, ap); }
int snprintf(char *s, size_t n, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vsnprintf(s, n, fmt, ap); va_end(ap); return r; }
int sprintf(char *s, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vsprintf(s, fmt, ap); va_end(ap); return r; }
int fprintf(FILE *f, const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vfprintf(f, fmt, ap); va_end(ap); return r; }
int printf(const char *fmt, ...) { va_list ap; va_start(ap, fmt); int r = vfprintf(stdout, fmt, ap); va_end(ap); return r; }

/* vsscanf: %d %i %u %x %o %f %e %g %s %c %[...] %n %%, with field width, '*' (skip), and h/hh/l/ll/z sizes */
static void store_int(va_list *ap, int size, unsigned long long v) {
    switch (size) {
    case -2: *va_arg(*ap, char *) = (char)v; break;
    case -1: *va_arg(*ap, short *) = (short)v; break;
    case 0: *va_arg(*ap, int *) = (int)v; break;
    default: *va_arg(*ap, long long *) = (long long)v; break; /* long, long long and size_t are all 64-bit */
    }
}

int vsscanf(const char *s, const char *fmt, va_list ap_in) {
    va_list ap;
    va_copy(ap, ap_in);
    const char *start = s;
    int count = 0;
    for (; *fmt; fmt++) {
        if (isspace((unsigned char)*fmt)) { while (isspace((unsigned char)*s)) s++; continue; }
        if (*fmt != '%') { if (*s != *fmt) break; s++; continue; }
        fmt++;
        if (*fmt == '%') { while (isspace((unsigned char)*s)) s++; if (*s != '%') break; s++; continue; }
        int skip = 0, width = 0, size = 0;
        if (*fmt == '*') skip = 1, fmt++;
        while (isdigit((unsigned char)*fmt)) width = width * 10 + (*fmt++ - '0');
        for (;;) {
            if (*fmt == 'h') size--, fmt++;
            else if (*fmt == 'l' || *fmt == 'z' || *fmt == 'j' || *fmt == 't' || *fmt == 'L') size = 1, fmt++;
            else break;
        }
        char c = *fmt;
        if (c == 'n') { if (!skip) store_int(&ap, size, (unsigned long long)(s - start)); continue; }
        if (c != 'c' && c != '[') while (isspace((unsigned char)*s)) s++;
        if (!*s) break;
        /* copy at most `width` characters so strtol and friends cannot read further */
        char field[128];
        size_t limit = width ? (size_t)width : sizeof field - 1;
        if (limit > sizeof field - 1) limit = sizeof field - 1;
        if (c == 'd' || c == 'i' || c == 'u' || c == 'x' || c == 'X' || c == 'o' || c == 'p') {
            size_t n = 0;
            while (s[n] && n < limit) field[n] = s[n], n++;
            field[n] = 0;
            char *end;
            int base = c == 'd' || c == 'u' ? 10 : c == 'i' ? 0 : c == 'o' ? 8 : 16;
            unsigned long long v = (c == 'd' || c == 'i') ? (unsigned long long)strtoll(field, &end, base)
                                                          : strtoull(field, &end, base);
            if (end == field) break;
            s += end - field;
            if (!skip) { if (c == 'p') *va_arg(ap, void **) = (void *)v; else store_int(&ap, size, v); count++; }
        } else if (c == 'f' || c == 'g' || c == 'e' || c == 'E' || c == 'G' || c == 'a') {
            size_t n = 0;
            while (s[n] && n < limit) field[n] = s[n], n++;
            field[n] = 0;
            char *end;
            double v = strtod(field, &end);
            if (end == field) break;
            s += end - field;
            if (!skip) { if (size > 0) *va_arg(ap, double *) = v; else *va_arg(ap, float *) = (float)v; count++; }
        } else if (c == 's') {
            char *d = skip ? 0 : va_arg(ap, char *);
            size_t n = 0, max = width ? (size_t)width : (size_t)-1;
            while (s[n] && !isspace((unsigned char)s[n]) && n < max) { if (d) d[n] = s[n]; n++; }
            if (d) d[n] = 0;
            s += n;
            if (!skip) count++;
        } else if (c == 'c') {
            size_t n = width ? (size_t)width : 1;
            char *d = skip ? 0 : va_arg(ap, char *);
            for (size_t i = 0; i < n; i++) { if (!s[i]) goto done; if (d) d[i] = s[i]; }
            s += n;
            if (!skip) count++;
        } else if (c == '[') {
            fmt++;
            int invert = *fmt == '^';
            if (invert) fmt++;
            const char *set = fmt;
            if (*fmt == ']') fmt++;
            while (*fmt && *fmt != ']') fmt++;
            size_t set_len = fmt - set;
            char *d = skip ? 0 : va_arg(ap, char *);
            size_t n = 0, max = width ? (size_t)width : (size_t)-1;
            while (s[n] && n < max) {
                int in = 0;
                for (size_t i = 0; i < set_len; i++) {
                    if (i + 2 < set_len && set[i + 1] == '-') {
                        if ((unsigned char)s[n] >= (unsigned char)set[i] && (unsigned char)s[n] <= (unsigned char)set[i + 2]) in = 1;
                        i += 2;
                    } else if (s[n] == set[i]) in = 1;
                }
                if (in == invert) break;
                if (d) d[n] = s[n];
                n++;
            }
            if (!n) break;
            if (d) d[n] = 0;
            s += n;
            if (!skip) count++;
        } else break;
    }
done:
    va_end(ap);
    return count;
}

int sscanf(const char *s, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = vsscanf(s, fmt, ap);
    va_end(ap);
    return r;
}

/* strtod: decimal ("12.5e-3") and hexadecimal ("0x1.8p3"), inf, nan */
long double strtold(const char *s, char **end) {
    const char *p = s;
    while (isspace((unsigned char)*p)) p++;
    int neg = 0;
    if (*p == '+' || *p == '-') neg = *p++ == '-';
    long double r;
    if (!strncmp(p, "inf", 3) || !strncmp(p, "INF", 3)) {
        p += 3;
        if (!strncmp(p, "inity", 5)) p += 5;
        r = __builtin_infl();
    } else if (!strncmp(p, "nan", 3) || !strncmp(p, "NAN", 3)) {
        p += 3;
        r = __builtin_nanl("");
    } else if (p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) {
        const char *q = p + 2;
        long double m = 0;
        int ex = 0, any = 0, point = 0;
        for (;; q++) {
            int d;
            if (*q == '.' && !point) { point = 1; continue; }
            if (isdigit((unsigned char)*q)) d = *q - '0';
            else if (isxdigit((unsigned char)*q)) d = tolower((unsigned char)*q) - 'a' + 10;
            else break;
            m = m * 16 + d;
            if (point) ex -= 4;
            any = 1;
        }
        if (!any) { if (end) *end = (char *)s; return 0; }
        if (*q == 'p' || *q == 'P') {
            const char *e = q + 1;
            int en = 0, eneg = 0;
            if (*e == '+' || *e == '-') eneg = *e++ == '-';
            if (isdigit((unsigned char)*e)) {
                while (isdigit((unsigned char)*e)) en = en * 10 + *e++ - '0';
                ex += eneg ? -en : en;
                q = e;
            }
        }
        r = m;
        while (ex > 0) { r *= 2; ex--; }
        while (ex < 0) { r /= 2; ex++; }
        p = q;
    } else {
        uint64_t m = 0;
        int digits = 0, ex = 0, any = 0;
        for (; isdigit((unsigned char)*p); p++, any = 1)
            if (digits < 19) { m = m * 10 + (uint64_t)(*p - '0'); if (m) digits++; } else ex++;
        if (*p == '.') {
            p++;
            for (; isdigit((unsigned char)*p); p++, any = 1)
                if (digits < 19) { m = m * 10 + (uint64_t)(*p - '0'); if (m) digits++; ex--; }
        }
        if (!any) { if (end) *end = (char *)s; return 0; }
        if (*p == 'e' || *p == 'E') {
            const char *e = p + 1;
            int en = 0, eneg = 0;
            if (*e == '+' || *e == '-') eneg = *e++ == '-';
            if (isdigit((unsigned char)*e)) {
                while (isdigit((unsigned char)*e)) { if (en < 100000) en = en * 10 + *e - '0'; e++; }
                ex += eneg ? -en : en;
                p = e;
            }
        }
        r = (long double)m;
        if (m && ex) {
            if (ex < -4950) r = 0;
            else if (ex > 4950) r = __builtin_infl();
            else if (ex < 0) r /= pow10l(-ex);
            else r *= pow10l(ex);
        }
    }
    if (end) *end = (char *)p;
    return neg ? -r : r;
}
double strtod(const char *s, char **end) { return (double)strtold(s, end); }
float strtof(const char *s, char **end) { return (float)strtold(s, end); }
