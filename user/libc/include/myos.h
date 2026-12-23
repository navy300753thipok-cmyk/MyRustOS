/* myos.h - system calls of My Rust OS (int 0x80, number in rax, arguments in rdi rsi rdx r10) */
#ifndef MYOS_H
#define MYOS_H
#include <stddef.h>
enum {
    SYS_EXIT = 0, SYS_WRITE = 1, SYS_READ_KEYS = 2, SYS_SLEEP = 3, SYS_GETPID = 4, SYS_UPTIME = 5,
    SYS_BRK = 8, SYS_OPEN = 9, SYS_CLOSE = 10, SYS_READ = 11, SYS_WRITE_FD = 12, SYS_LSEEK = 13,
    SYS_TIME = 14, SYS_REMOVE = 15, SYS_RENAME = 16, SYS_ARGS = 17,
    SYS_WIN_CREATE = 18, SYS_WIN_PRESENT = 19, SYS_WIN_EVENT = 20, SYS_WIN_CLOSE = 21, SYS_WIN_RESIZE = 22,
    SYS_WIN_TITLE = 23, SYS_HTTP = 24, SYS_STAT = 25, SYS_MKDIR = 26, SYS_LISTDIR = 27,
    /* threads: use pthread.h */
    SYS_THREAD_CREATE = 32, SYS_THREAD_EXIT = 33, SYS_FUTEX_WAIT = 34, SYS_FUTEX_WAKE = 35, SYS_SET_TLS = 36,
    SYS_GETTID = 37, SYS_THREAD_COUNT = 38, SYS_YIELD = 39, SYS_CORES = 40,
    SYS_GETUID = 41, SYS_CHMOD = 42, SYS_CHOWN = 43, SYS_STAT_FULL = 44, SYS_USER = 45,
    SYS_AUDIO_OPEN = 46, SYS_AUDIO_WRITE = 47, SYS_AUDIO_CONTROL = 48,
    SYS_FONT = 49, SYS_THEME = 50, /* 0 = dark, 1 = light */
    SYS_WIN_MENUS = 51, SYS_CLIPBOARD = 52, SYS_DOWNLOAD = 53, SYS_RANDOM = 54, SYS_MEDIA = 55,
};

static inline long __syscall(long n, long a, long b, long c, long d) {
    long ret;
    register long r10 __asm__("r10") = d;
    __asm__ volatile("int $0x80" : "=a"(ret) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10) : "memory");
    return ret;
}
/* Unix-style wrappers (return -1 and set errno on failure) */
int open(const char *path, int flags, ...);
int close(int fd);
long read(int fd, void *buf, size_t n);
long write(int fd, const void *buf, size_t n);
long lseek(int fd, long offset, int whence);
void *sbrk(long increment);
int isatty(int fd);
unsigned long myos_uptime_ms(void);
void myos_sleep_ms(unsigned long ms);
#define O_RDONLY 0
#define O_WRONLY 1
#define O_RDWR 2
#define O_CREAT 0x40
#define O_TRUNC 0x200
#define O_APPEND 0x400
/* ---- sound (kernel: src/audio.rs) ----
   Samples are signed 16-bit, left then right. The kernel mixes all programs together. */
static inline int myos_audio_open(int rate, int channels) { return (int)__syscall(SYS_AUDIO_OPEN, rate, channels, 0, 0); }
static inline long myos_audio_write(int stream, const short *samples, size_t bytes) { return __syscall(SYS_AUDIO_WRITE, stream, (long)samples, (long)bytes, 0); }
static inline long myos_audio_drain(int stream) { return __syscall(SYS_AUDIO_CONTROL, stream, 1, 0, 0); } /* play the rest, then close */
static inline long myos_audio_close(int stream) { return __syscall(SYS_AUDIO_CONTROL, stream, 0, 0, 0); }
static inline long myos_audio_pause(int stream, int on) { return __syscall(SYS_AUDIO_CONTROL, stream, 2, on, 0); }
static inline long myos_audio_volume(int stream, int percent) { return __syscall(SYS_AUDIO_CONTROL, stream, 3, percent, 0); }
static inline long myos_audio_queued(int stream) { return __syscall(SYS_AUDIO_CONTROL, stream, 4, 0, 0); } /* frames */
/* ---- windows (kernel: src/usergfx.rs) ----
   The program draws into its own pixel buffer (0x00RRGGBB, width * height) and calls myos_win_present
   with the part that changed. Events come back one at a time. */
typedef struct {
    unsigned kind;      /* MYOS_EV_* */
    int x, y;
    int button;         /* 1 left, 2 right; for MYOS_EV_WHEEL: lines (+ = down) */
    unsigned key;       /* Unicode character or MYOS_KEY_* */
    unsigned mods;      /* MYOS_MOD_* */
    int w, h;           /* MYOS_EV_RESIZE: new size */
} myos_event;
enum { MYOS_EV_MOVE = 1, MYOS_EV_DOWN = 2, MYOS_EV_UP = 3, MYOS_EV_WHEEL = 4, MYOS_EV_KEY = 5,
       MYOS_EV_RESIZE = 6, MYOS_EV_CLOSE = 7, MYOS_EV_MENU = 8 /* key = number of the chosen item */ };
enum { MYOS_KEY_ENTER = 13, MYOS_KEY_BACKSPACE = 8, MYOS_KEY_TAB = 9, MYOS_KEY_ESCAPE = 27, MYOS_KEY_DELETE = 127,
       MYOS_KEY_LEFT = 0x1001, MYOS_KEY_RIGHT, MYOS_KEY_UP, MYOS_KEY_DOWN, MYOS_KEY_HOME, MYOS_KEY_END,
       MYOS_KEY_PAGEUP, MYOS_KEY_PAGEDOWN };
enum { MYOS_MOD_CTRL = 1, MYOS_MOD_SHIFT = 2 };

static inline int myos_win_create(int w, int h, const char *title, size_t title_len) {
    return (int)__syscall(SYS_WIN_CREATE, w, h, (long)title, (long)title_len);
}
static inline int myos_win_present(int id, const unsigned *pixels, int x, int y, int w, int h) {
    return (int)__syscall(SYS_WIN_PRESENT, id, (long)pixels, (long)((unsigned long)(unsigned)x | (unsigned long)(unsigned)y << 32),
                          (long)((unsigned long)(unsigned)w | (unsigned long)(unsigned)h << 32));
}
/* returns 1 with an event, 0 if none came within timeout_ms (0 = do not wait), negative on error */
static inline int myos_win_event(int id, myos_event *ev, unsigned timeout_ms) {
    return (int)__syscall(SYS_WIN_EVENT, id, (long)ev, timeout_ms, 0);
}
static inline int myos_win_close(int id) { return (int)__syscall(SYS_WIN_CLOSE, id, 0, 0, 0); }
static inline int myos_win_resize(int id, int w, int h) { return (int)__syscall(SYS_WIN_RESIZE, id, w, h, 0); }
static inline int myos_win_title(int id, const char *t, size_t n) { return (int)__syscall(SYS_WIN_TITLE, id, (long)t, (long)n, 0); }
/* Menus in the top bar, between File and Window. One line each: "#Edit" starts a menu, "-" is a line,
   "5\tCopy\tCtrl+C" is an item (number > 0, name, shortcut to show; a negative number = grey). */
static inline int myos_win_menus(int id, const char *text, size_t n) { return (int)__syscall(SYS_WIN_MENUS, id, (long)text, (long)n, 0); }
/* the text clipboard of the whole system. get: returns the full length, copies only when it fits */
static inline long myos_clipboard_get(char *buf, size_t n) { return __syscall(SYS_CLIPBOARD, (long)buf, (long)n, 0, 0); }
/* video and sound of web pages (kernel: media.rs). what = one of these, id = what the first two return (> 0):
   URL(table of 4: url, bytes, headers, bytes)  LIVE() waits for APPEND  CLOSE  PLAY(0/1)  SEEK(us)  VOLUME(0-100)
   STATUS(long[10]: picture number, width, height, now us, length us, flags, bytes kept, shown, skipped, -)
   FRAME(buffer, bytes) -> width << 32 | height of the picture, 0x00RRGGBB   APPEND(table of 6: feed, data, bytes, offset, from, to)
   -> 0, 1 = damaged, 2 = full   REMOVE(lane, from, to)  BUFFERED(lane, long[2 n], n) -> count   BOX(w, h)  FULL(0/1)  LENGTH(us)  WHY(buffer, bytes) */
enum { MYOS_MEDIA_URL, MYOS_MEDIA_LIVE, MYOS_MEDIA_CLOSE, MYOS_MEDIA_PLAY, MYOS_MEDIA_SEEK, MYOS_MEDIA_VOLUME, MYOS_MEDIA_STATUS, MYOS_MEDIA_FRAME,
       MYOS_MEDIA_APPEND, MYOS_MEDIA_REMOVE, MYOS_MEDIA_BUFFERED, MYOS_MEDIA_BOX, MYOS_MEDIA_FULL, MYOS_MEDIA_LENGTH, MYOS_MEDIA_WHY };
enum { MYOS_MEDIA_KNOWN = 1, MYOS_MEDIA_FAILED = 2, MYOS_MEDIA_PLAYING = 4, MYOS_MEDIA_ENDED = 8, MYOS_MEDIA_WAITING = 16, MYOS_MEDIA_SEEKING = 32, MYOS_MEDIA_ALL = 64, MYOS_MEDIA_ENOUGH = 128 };
static inline long myos_media(int what, int id, long b, long c, long d) { return __syscall(SYS_MEDIA, what | (long)id << 8, b, c, d); }
/* random numbers nobody can guess; 0 = done */
static inline long myos_random(void *buf, size_t n) { return __syscall(SYS_RANDOM, (long)buf, (long)n, 0, 0); }
static inline long myos_clipboard_set(const char *text, size_t n) { return __syscall(SYS_CLIPBOARD, (long)text, (long)n, 1, 0); }
/* ---- web (kernel: http.rs + tls.rs, system call 24) ----
   Sends one HTTP/HTTPS request and returns a file descriptor holding the whole answer, laid out like a real
   HTTP response: "HTTP/1.1 200 OK\r\n", headers (plus X-Final-Url), an empty line, then the body.
   If the server cannot be reached the status is 0 and the reason text says why. */
static inline int myos_http(const char *method, const char *url, const char *headers,
                            const void *body, size_t body_len, int follow_redirects) {
    unsigned long t[8] = { (unsigned long)method, method ? __builtin_strlen(method) : 0,
                           (unsigned long)url, __builtin_strlen(url),
                           (unsigned long)headers, headers ? __builtin_strlen(headers) : 0,
                           (unsigned long)body, body ? body_len : 0 };
    return (int)__syscall(24, (long)t, follow_redirects ? 1 : 0, 0, 0);
}
/* Same request without waiting: returns a request id at once (-11 = EAGAIN: too many running, try later).
   myos_http_poll(id) returns the file descriptor when the answer is complete, -11 while it is still loading. */
static inline int myos_http_async(const char *method, const char *url, const char *headers,
                                  const void *body, size_t body_len, int follow_redirects) {
    unsigned long t[8] = { (unsigned long)method, method ? __builtin_strlen(method) : 0,
                           (unsigned long)url, __builtin_strlen(url),
                           (unsigned long)headers, headers ? __builtin_strlen(headers) : 0,
                           (unsigned long)body, body ? body_len : 0 };
    return (int)__syscall(24, (long)t, (follow_redirects ? 1 : 0) | 2, 0, 0);
}
static inline int myos_http_poll(int id) { return (int)__syscall(28, id, 0, 0, 0); }

/* Keep a file in the Downloads folder of the user. With data: written at once. data NULL: the kernel loads the
   address itself in the background, of any size, and the desktop shows the progress. name "" = from the address */
static inline int myos_download(const char *url, const char *headers, const char *name, const void *data, size_t size) {
    unsigned long t[8] = { (unsigned long)url, __builtin_strlen(url), (unsigned long)headers, __builtin_strlen(headers),
                           (unsigned long)name, __builtin_strlen(name), (unsigned long)data, size };
    return (int)__syscall(SYS_DOWNLOAD, (long)t, 0, 0, 0);
}

/* pictures: the kernel's own PNG / JPEG / BMP decoder.
   myos_image_size reads only the header; myos_image_decode fills out (width * height pixels, 0x00RRGGBB)
   Both return width | height << 32, or a negative error. */
/* stop an async request (myos_http_async) that is no longer wanted */
static inline int myos_http_cancel(int id) { return (int)__syscall(31, id, 0, 0, 0); }

static inline long myos_image_size(const void *data, unsigned long len) {
    return __syscall(29, (long)data, (long)len, 0, 0);
}
static inline long myos_image_decode(const void *data, unsigned long len, unsigned *out, unsigned long out_len) {
    return __syscall(30, (long)data, (long)len, (long)out, (long)out_len);
}
/* the same, but pixels are 0xTTRRGGBB: TT = 255 - alpha, 0 = solid (an older system gives an error) */
static inline long myos_image_decode_clear(const void *data, unsigned long len, unsigned *out, unsigned long out_len) {
    return __syscall(30, (long)data, (long)len, (long)out, (long)(out_len | 1ul << 63));
}

#endif
