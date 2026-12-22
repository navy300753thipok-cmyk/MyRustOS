/* iconv.c - character set conversion. Every conversion goes through Unicode code points:
   decode one character from the input set, encode it into the output set.
   Sets: UTF-8, UTF-16 (LE/BE, BOM), UTF-32/UCS-4 (LE/BE), ISO-8859-1, US-ASCII,
   WINDOWS-1252 and Thai TIS-620 / ISO-8859-11 / WINDOWS-874. */
#include <iconv.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

enum { UTF8, UTF16LE, UTF16BE, UTF16, UTF32LE, UTF32BE, LATIN1, ASCII, CP1252, THAI };

struct iconv_state { int from, to, translit, bom_done; };

/* Windows-1252 0x80-0x9F (0 = unused) */
static const unsigned short CP1252_HIGH[32] = {
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0,
    0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
};

static int lookup(const char *name, int *translit) {
    char n[32];
    size_t i = 0;
    for (; name[i] && name[i] != '/' && i < sizeof n - 1; i++) n[i] = name[i];
    n[i] = 0;
    if (translit) *translit = strstr(name, "//TRANSLIT") || strstr(name, "//IGNORE");
    static const struct { const char *name; int set; } NAMES[] = {
        { "UTF-8", UTF8 }, { "UTF8", UTF8 }, { "UTF-16LE", UTF16LE }, { "UTF-16BE", UTF16BE },
        { "UTF-16", UTF16 }, { "UCS-2", UTF16BE }, { "UCS-2LE", UTF16LE }, { "UCS-2BE", UTF16BE },
        { "UTF-32LE", UTF32LE }, { "UTF-32BE", UTF32BE }, { "UTF-32", UTF32BE }, { "UCS-4", UTF32BE },
        { "UCS-4LE", UTF32LE }, { "UCS-4BE", UTF32BE }, { "UCS-4-INTERNAL", UTF32LE }, { "WCHAR_T", UTF32LE },
        { "ISO-8859-1", LATIN1 }, { "ISO8859-1", LATIN1 }, { "LATIN1", LATIN1 }, { "L1", LATIN1 },
        { "US-ASCII", ASCII }, { "ASCII", ASCII }, { "ANSI_X3.4-1968", ASCII },
        { "WINDOWS-1252", CP1252 }, { "CP1252", CP1252 },
        { "TIS-620", THAI }, { "TIS620", THAI }, { "ISO-8859-11", THAI }, { "WINDOWS-874", THAI }, { "CP874", THAI },
    };
    for (size_t k = 0; k < sizeof NAMES / sizeof NAMES[0]; k++)
        if (!strcasecmp(n, NAMES[k].name)) return NAMES[k].set;
    return -1;
}

iconv_t iconv_open(const char *to, const char *from) {
    int t, f = lookup(from, 0), translit;
    t = lookup(to, &translit);
    if (t < 0 || f < 0) { errno = EINVAL; return (iconv_t)-1; }
    iconv_t cd = calloc(1, sizeof *cd);
    if (!cd) { errno = ENOMEM; return (iconv_t)-1; }
    cd->from = f;
    cd->to = t;
    cd->translit = translit;
    return cd;
}

int iconv_close(iconv_t cd) { free(cd); return 0; }

/* one character in: returns bytes used, 0 = need more input, -1 = invalid */
static int decode(iconv_t cd, const unsigned char *s, size_t n, unsigned *cp) {
    switch (cd->from) {
    case UTF8: {
        unsigned c = s[0];
        int len = c < 0x80 ? 1 : (c & 0xE0) == 0xC0 ? 2 : (c & 0xF0) == 0xE0 ? 3 : (c & 0xF8) == 0xF0 ? 4 : -1;
        if (len < 0) return -1;
        if ((size_t)len > n) return 0;
        if (len == 1) { *cp = c; return 1; }
        unsigned v = c & (0x7F >> len);
        for (int i = 1; i < len; i++) {
            if ((s[i] & 0xC0) != 0x80) return -1;
            v = v << 6 | (s[i] & 0x3F);
        }
        if ((len == 2 && v < 0x80) || (len == 3 && v < 0x800) || (len == 4 && (v < 0x10000 || v > 0x10FFFF))) return -1;
        *cp = v;
        return len;
    }
    case UTF16: case UTF16LE: case UTF16BE: {
        if (n < 2) return 0;
        int be = cd->from == UTF16BE;
        if (cd->from == UTF16 && !cd->bom_done) {
            cd->bom_done = 1;
            if (s[0] == 0xFF && s[1] == 0xFE) { cd->from = UTF16LE; *cp = 0xFEFF; return 2; }
            if (s[0] == 0xFE && s[1] == 0xFF) { cd->from = UTF16BE; *cp = 0xFEFF; return 2; }
            cd->from = UTF16BE;
            be = 1;
        }
        unsigned u = be ? (unsigned)s[0] << 8 | s[1] : (unsigned)s[1] << 8 | s[0];
        if (u >= 0xD800 && u < 0xDC00) {
            if (n < 4) return 0;
            unsigned l = be ? (unsigned)s[2] << 8 | s[3] : (unsigned)s[3] << 8 | s[2];
            if (l < 0xDC00 || l >= 0xE000) return -1;
            *cp = 0x10000 + ((u - 0xD800) << 10) + (l - 0xDC00);
            return 4;
        }
        if (u >= 0xDC00 && u < 0xE000) return -1;
        *cp = u;
        return 2;
    }
    case UTF32LE: case UTF32BE:
        if (n < 4) return 0;
        *cp = cd->from == UTF32LE ? (unsigned)s[3] << 24 | s[2] << 16 | s[1] << 8 | s[0]
                                  : (unsigned)s[0] << 24 | s[1] << 16 | s[2] << 8 | s[3];
        return *cp > 0x10FFFF ? -1 : 4;
    case LATIN1: *cp = s[0]; return 1;
    case ASCII: if (s[0] >= 0x80) return -1; *cp = s[0]; return 1;
    case CP1252:
        if (s[0] >= 0x80 && s[0] < 0xA0) { if (!CP1252_HIGH[s[0] - 0x80]) return -1; *cp = CP1252_HIGH[s[0] - 0x80]; }
        else *cp = s[0];
        return 1;
    case THAI:
        if (s[0] < 0x80) *cp = s[0];
        else if (s[0] >= 0xA1 && s[0] <= 0xFB && !(s[0] >= 0xDB && s[0] <= 0xDE)) *cp = 0x0E00 + (s[0] - 0xA0);
        else if (s[0] == 0x80) *cp = 0x20AC;
        else if (s[0] == 0x85) *cp = 0x2026;
        else if (s[0] >= 0x91 && s[0] <= 0x97) { static const unsigned short W[] = { 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014 }; *cp = W[s[0] - 0x91]; }
        else if (s[0] == 0xA0) *cp = 0xA0;
        else return -1;
        return 1;
    }
    return -1;
}

/* one character out: returns bytes written, 0 = no room, -1 = cannot be written in this set */
static int encode(iconv_t cd, unsigned cp, unsigned char *d, size_t n) {
    switch (cd->to) {
    case UTF8:
        if (cp < 0x80) { if (n < 1) return 0; d[0] = (unsigned char)cp; return 1; }
        if (cp < 0x800) { if (n < 2) return 0; d[0] = 0xC0 | cp >> 6; d[1] = 0x80 | (cp & 0x3F); return 2; }
        if (cp < 0x10000) { if (n < 3) return 0; d[0] = 0xE0 | cp >> 12; d[1] = 0x80 | (cp >> 6 & 0x3F); d[2] = 0x80 | (cp & 0x3F); return 3; }
        if (n < 4) return 0;
        d[0] = 0xF0 | cp >> 18; d[1] = 0x80 | (cp >> 12 & 0x3F); d[2] = 0x80 | (cp >> 6 & 0x3F); d[3] = 0x80 | (cp & 0x3F);
        return 4;
    case UTF16: case UTF16LE: case UTF16BE: {
        int be = cd->to != UTF16LE;
        unsigned units[2], count = 1;
        if (cp >= 0x10000) { cp -= 0x10000; units[0] = 0xD800 + (cp >> 10); units[1] = 0xDC00 + (cp & 0x3FF); count = 2; }
        else units[0] = cp;
        if (n < count * 2) return 0;
        for (unsigned i = 0; i < count; i++) {
            d[i * 2 + !be] = (unsigned char)(units[i] >> 8);
            d[i * 2 + be] = (unsigned char)units[i];
        }
        return (int)count * 2;
    }
    case UTF32LE: case UTF32BE:
        if (n < 4) return 0;
        if (cd->to == UTF32LE) { d[0] = cp; d[1] = cp >> 8; d[2] = cp >> 16; d[3] = cp >> 24; }
        else { d[3] = cp; d[2] = cp >> 8; d[1] = cp >> 16; d[0] = cp >> 24; }
        return 4;
    case LATIN1: case ASCII: case CP1252: case THAI: {
        int b = -1;
        if (cp < 0x80) b = (int)cp;
        else if (cd->to == LATIN1 && cp < 0x100) b = (int)cp;
        else if (cd->to == CP1252) {
            if (cp >= 0xA0 && cp < 0x100) b = (int)cp;
            else for (int i = 0; i < 32; i++) if (CP1252_HIGH[i] == cp) b = 0x80 + i;
        } else if (cd->to == THAI && cp >= 0x0E01 && cp <= 0x0E5B) b = (int)(cp - 0x0E00 + 0xA0);
        if (b < 0) return -1;
        if (n < 1) return 0;
        d[0] = (unsigned char)b;
        return 1;
    }
    }
    return -1;
}

size_t iconv(iconv_t cd, char **in, size_t *inleft, char **out, size_t *outleft) {
    if (!in || !*in) { if (cd->to == UTF16 || cd->from == UTF16) cd->bom_done = 0; return 0; }
    size_t irreversible = 0;
    while (*inleft) {
        unsigned cp;
        int used = decode(cd, (const unsigned char *)*in, *inleft, &cp);
        if (used == 0) { errno = EINVAL; return (size_t)-1; }
        if (used < 0) {
            if (!cd->translit) { errno = EILSEQ; return (size_t)-1; }
            used = 1;
            cp = '?';
        }
        int wrote = encode(cd, cp, (unsigned char *)*out, *outleft);
        if (wrote < 0) {
            if (!cd->translit) { errno = EILSEQ; return (size_t)-1; }
            wrote = encode(cd, '?', (unsigned char *)*out, *outleft);
            irreversible++;
        }
        if (wrote == 0) { errno = E2BIG; return (size_t)-1; }
        *in += used; *inleft -= used;
        *out += wrote; *outleft -= wrote;
    }
    return irreversible;
}
