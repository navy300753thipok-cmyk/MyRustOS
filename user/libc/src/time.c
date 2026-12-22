/* time.c - clock and calendar. The OS clock is the PC's real-time clock (local time, no time zones),
   so localtime and gmtime give the same answer. */
#include <time.h>
#include <string.h>
#include <stdio.h>
#include <myos.h>

time_t time(time_t *t) {
    time_t now = __syscall(SYS_TIME, 0, 0, 0, 0);
    if (t) *t = now;
    return now;
}
/* processor time: we have no per-program CPU counter yet, so this is the time since the program started
   (CLOCKS_PER_SEC = 1000, milliseconds) */
unsigned long __program_start_ms;
clock_t clock(void) { return (clock_t)(myos_uptime_ms() - __program_start_ms); }
double difftime(time_t a, time_t b) { return (double)(a - b); }

/* days since 1970-01-01 <-> year/month/day ("civil from days", the same formula as the kernel's tls.rs) */
static long days_from_civil(long y, int m, int d) {
    y -= m <= 2;
    long era = (y >= 0 ? y : y - 399) / 400;
    long yoe = y - era * 400;
    long doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;
    long doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return era * 146097 + doe - 719468;
}

struct tm *gmtime_r(const time_t *t, struct tm *tm) {
    long s = *t, days = s / 86400, rem = s % 86400;
    if (rem < 0) rem += 86400, days--;
    tm->tm_hour = (int)(rem / 3600);
    tm->tm_min = (int)(rem / 60 % 60);
    tm->tm_sec = (int)(rem % 60);
    tm->tm_wday = (int)((days % 7 + 11) % 7); /* 1970-01-01 was a Thursday */
    long z = days + 719468, era = (z >= 0 ? z : z - 146096) / 146097;
    long doe = z - era * 146097;
    long yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    long y = yoe + era * 400, doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    long mp = (5 * doy + 2) / 153, d = doy - (153 * mp + 2) / 5 + 1, m = mp < 10 ? mp + 3 : mp - 9;
    y += m <= 2;
    tm->tm_year = (int)(y - 1900);
    tm->tm_mon = (int)(m - 1);
    tm->tm_mday = (int)d;
    tm->tm_yday = (int)(days - days_from_civil(y, 1, 1));
    tm->tm_isdst = 0;
    return tm;
}
struct tm *localtime_r(const time_t *t, struct tm *tm) { return gmtime_r(t, tm); }
struct tm *gmtime(const time_t *t) { static struct tm tm; return gmtime_r(t, &tm); }
struct tm *localtime(const time_t *t) { return gmtime(t); }

time_t mktime(struct tm *tm) {
    /* normalise first (month 13 = January next year, second 75 = 1 minute 15, ...) */
    long mon = tm->tm_mon, year = tm->tm_year + 1900L + mon / 12;
    mon %= 12;
    if (mon < 0) mon += 12, year--;
    long t = days_from_civil(year, (int)mon + 1, 1) + tm->tm_mday - 1;
    t = t * 86400 + tm->tm_hour * 3600L + tm->tm_min * 60L + tm->tm_sec;
    gmtime_r(&t, tm);
    return t;
}

static const char *const DAYS[] = { "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday" };
static const char *const MONTHS[] = { "January", "February", "March", "April", "May", "June", "July",
                                      "August", "September", "October", "November", "December" };

size_t strftime(char *s, size_t max, const char *fmt, const struct tm *tm) {
    size_t n = 0;
    char tmp[64];
    for (; *fmt; fmt++) {
        const char *add = tmp;
        if (*fmt != '%') { tmp[0] = *fmt; tmp[1] = 0; }
        else switch (*++fmt) {
        case 'Y': snprintf(tmp, sizeof tmp, "%d", tm->tm_year + 1900); break;
        case 'y': snprintf(tmp, sizeof tmp, "%02d", (tm->tm_year + 1900) % 100); break;
        case 'C': snprintf(tmp, sizeof tmp, "%02d", (tm->tm_year + 1900) / 100); break;
        case 'm': snprintf(tmp, sizeof tmp, "%02d", tm->tm_mon + 1); break;
        case 'd': snprintf(tmp, sizeof tmp, "%02d", tm->tm_mday); break;
        case 'e': snprintf(tmp, sizeof tmp, "%2d", tm->tm_mday); break;
        case 'H': snprintf(tmp, sizeof tmp, "%02d", tm->tm_hour); break;
        case 'I': snprintf(tmp, sizeof tmp, "%02d", tm->tm_hour % 12 ? tm->tm_hour % 12 : 12); break;
        case 'M': snprintf(tmp, sizeof tmp, "%02d", tm->tm_min); break;
        case 'S': snprintf(tmp, sizeof tmp, "%02d", tm->tm_sec); break;
        case 'j': snprintf(tmp, sizeof tmp, "%03d", tm->tm_yday + 1); break;
        case 'w': snprintf(tmp, sizeof tmp, "%d", tm->tm_wday); break;
        case 'p': add = tm->tm_hour < 12 ? "AM" : "PM"; break;
        case 'a': snprintf(tmp, sizeof tmp, "%.3s", DAYS[tm->tm_wday % 7]); break;
        case 'A': add = DAYS[tm->tm_wday % 7]; break;
        case 'b': case 'h': snprintf(tmp, sizeof tmp, "%.3s", MONTHS[tm->tm_mon % 12]); break;
        case 'B': add = MONTHS[tm->tm_mon % 12]; break;
        case 'c': snprintf(tmp, sizeof tmp, "%.3s %.3s %2d %02d:%02d:%02d %d", DAYS[tm->tm_wday % 7], MONTHS[tm->tm_mon % 12],
                           tm->tm_mday, tm->tm_hour, tm->tm_min, tm->tm_sec, tm->tm_year + 1900); break;
        case 'x': case 'D': snprintf(tmp, sizeof tmp, "%02d/%02d/%02d", tm->tm_mon + 1, tm->tm_mday, (tm->tm_year + 1900) % 100); break;
        case 'X': case 'T': snprintf(tmp, sizeof tmp, "%02d:%02d:%02d", tm->tm_hour, tm->tm_min, tm->tm_sec); break;
        case 'F': snprintf(tmp, sizeof tmp, "%d-%02d-%02d", tm->tm_year + 1900, tm->tm_mon + 1, tm->tm_mday); break;
        case 'R': snprintf(tmp, sizeof tmp, "%02d:%02d", tm->tm_hour, tm->tm_min); break;
        case 'n': add = "\n"; break;
        case 't': add = "\t"; break;
        case 'Z': add = "UTC"; break;
        case 'z': add = "+0000"; break;
        case '%': add = "%"; break;
        case 0: fmt--; add = ""; break;
        default: return 0; /* unknown conversion: Lua checks the format itself before calling */
        }
        size_t l = strlen(add);
        if (n + l >= max) return 0;
        memcpy(s + n, add, l);
        n += l;
    }
    s[n] = 0;
    return n;
}

/* "Mon Dec 21 14:05:00 2026\n" */
char *asctime(const struct tm *tm) {
    static char buf[32];
    strftime(buf, sizeof buf, "%a %b %d %H:%M:%S %Y\n", tm);
    return buf;
}
char *ctime(const time_t *t) { return asctime(localtime(t)); }
