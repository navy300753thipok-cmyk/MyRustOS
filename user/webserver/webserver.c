/* webserver - a small web server: a real Linux program that uses only raw Linux system calls.

   webserver [PORT] [FOLDER]      (default: port 8080, the folder "www" in your home folder)

   Every visitor gets a process of its own (fork), so a slow visitor never blocks the others.
   It only shows files inside FOLDER, never names that start with a dot, and it never writes files
   (except the first index.html, when the default folder does not exist yet). */
#include "../linuxtest/linux.h"

#define MAX_VISITORS 24

static char out[8192];
static u64 used;
static int client;

static int equal_part(const char *a, const char *b, u64 n) { while (n--) if (*a++ != *b++) return 0; return 1; }

static int send_all(const char *p, u64 n) {
    while (n) {
        long k = S6(44, client, p, n, 0x4000, 0, 0);
        if (k <= 0) return 0;
        p += k; n -= k;
    }
    return 1;
}
static void flush(void) { send_all(out, used); used = 0; }
static void add(const char *s) {
    for (; *s; s++) { if (used == sizeof out) flush(); out[used++] = *s; }
}
static void add_number(long v) {
    char b[24]; int i = 23; b[i] = 0;
    do b[--i] = '0' + v % 10, v /= 10; while (v);
    add(b + i);
}
/* text from file names must not become HTML */
static void add_safe(const char *s) {
    for (; *s; s++) {
        if (*s == '<') add("&lt;"); else if (*s == '>') add("&gt;"); else if (*s == '&') add("&amp;"); else if (*s == '"') add("&quot;");
        else { char one[2] = {*s, 0}; add(one); }
    }
}
static void add_link(const char *s) {
    const char *hex = here("0123456789ABCDEF");
    for (; *s; s++) {
        u8 c = (u8)*s;
        int plain = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '.' || c == '-' || c == '_' || c == '/';
        char part[4] = {(char)c, 0, 0, 0};
        if (!plain) part[0] = '%', part[1] = hex[c >> 4], part[2] = hex[c & 15];
        add(part);
    }
}

static void head(const char *status, const char *type, long size) {
    add("HTTP/1.1 "); add(status);
    add("\r\nServer: MyRustOS\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nContent-Type: "); add(type);
    if (size >= 0) { add("\r\nContent-Length: "); add_number(size); }
    add("\r\n\r\n");
}
static void trouble(const char *status, int body) {
    head(status, "text/html; charset=utf-8", -1);
    if (body) { add("<!doctype html><title>"); add(status); add("</title><h1>"); add(status); add("</h1><p>My Rust OS web server\n"); }
    flush();
}

static const char *type_of(const char *name) {
    const char *dot = 0;
    for (const char *p = name; *p; p++) if (*p == '.') dot = p + 1; else if (*p == '/') dot = 0;
    if (!dot) return "application/octet-stream";
    if (same(dot, "html") || same(dot, "htm")) return "text/html; charset=utf-8";
    if (same(dot, "txt") || same(dot, "md") || same(dot, "lua") || same(dot, "c") || same(dot, "sh")) return "text/plain; charset=utf-8";
    if (same(dot, "css")) return "text/css; charset=utf-8";
    if (same(dot, "js")) return "text/javascript; charset=utf-8";
    if (same(dot, "json")) return "application/json";
    if (same(dot, "png")) return "image/png";
    if (same(dot, "jpg") || same(dot, "jpeg")) return "image/jpeg";
    if (same(dot, "bmp")) return "image/bmp";
    if (same(dot, "gif")) return "image/gif";
    if (same(dot, "svg")) return "image/svg+xml";
    if (same(dot, "wav")) return "audio/wav";
    if (same(dot, "flac")) return "audio/flac";
    return "application/octet-stream";
}

static int hex_digit(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    c |= 32;
    return c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
}

/* "/a%20b/c.txt?x=1" -> "./a b/c.txt"; 0 = refused */
static int file_name(const char *url, char *name, u64 room) {
    u64 n = 0;
    name[n++] = '.';
    if (*url != '/') return 0;
    for (; *url && *url != '?' && *url != '#'; url++) {
        char c = *url;
        if (c == '%') {
            int a = hex_digit(url[1]), b = a < 0 ? -1 : hex_digit(url[2]);
            if (b < 0) return 0;
            c = (char)(a * 16 + b);
            url += 2;
        }
        if (c == 0 || c == '\\' || n + 16 > room) return 0;
        if (c == '.' && name[n - 1] == '/') return 0; /* hidden files, "." and ".." */
        if (c == '/' && name[n - 1] == '/') continue;
        name[n++] = c;
    }
    name[n] = 0;
    return 1;
}

static void send_folder(int fd, const char *name, int body) {
    static char list[16384];
    head("200 OK", "text/html; charset=utf-8", -1);
    if (!body) { flush(); return; }
    add("<!doctype html><meta charset=utf-8><title>"); add_safe(name + 1);
    add("</title><style>body{font:16px monospace;max-width:50em;margin:2em auto}</style><h1>"); add_safe(name + 1); add("</h1><ul>");
    if (name[1] && name[2]) add("<li><a href=\"../\">../</a>");
    long n;
    while ((n = S3(217, fd, list, sizeof list)) > 0) {
        for (long at = 0; at < n; at += *(u16 *)(list + at + 16)) {
            const char *entry = list + at + 19;
            if (entry[0] == '.') continue;
            const char *slash = list[at + 18] == 4 ? "/" : "";
            add("<li><a href=\""); add_link(entry); add(slash); add("\">"); add_safe(entry); add(slash); add("</a>");
        }
    }
    add("</ul>\n");
    flush();
}

static void serve(void) {
    static char request[8192], name[1024], data[32768];
    u64 have = 0;
    int complete = 0;
    long limit[2] = {10, 0};
    S6(54, client, 1, 20, limit, 16, 0); /* a silent visitor is dropped after 10 seconds */
    while (!complete && have < sizeof request - 1) {
        long k = S6(45, client, request + have, sizeof request - 1 - have, 0, 0, 0);
        if (k <= 0) return;
        have += k;
        request[have] = 0;
        for (u64 i = 3; i < have; i++) if (equal_part(request + i - 3, "\r\n\r\n", 4)) complete = 1;
    }
    if (!complete) { trouble("431 Request Header Fields Too Large", 1); return; }
    int body = equal_part(request, "GET ", 4);
    char *url = request + (body ? 4 : 5);
    if (!body && !equal_part(request, "HEAD ", 5)) { trouble("405 Method Not Allowed", 1); return; }
    char *end = url;
    while (*end && *end != ' ' && *end != '\r') end++;
    *end = 0;
    say("  "); say(body ? "GET " : "HEAD ");
    for (char *p = url; *p; p++) if ((u8)*p < 32 || *p == 127) *p = '?'; /* no escape codes in our terminal */
    say(url); say("\n");
    if (!file_name(url, name, sizeof name)) { trouble("404 Not Found", body); return; }

    int fd = S4(257, -100, name, 0x80000, 0);
    if (fd < 0) { trouble(fd == -13 ? "403 Forbidden" : "404 Not Found", body); return; }
    u8 info[144];
    S2(5, fd, info);
    if ((*(u32 *)(info + 24) & 0170000) == 0040000) {
        u64 n = len(name);
        if (name[n - 1] != '/') { /* links inside the page need the / at the end */
            add("HTTP/1.1 301 Moved Permanently\r\nConnection: close\r\nContent-Length: 0\r\nLocation: "); add_link(name + 1); add("/\r\n\r\n");
            flush();
            return;
        }
        memcpy(name + n, here("index.html"), 11);
        int page = S4(257, -100, name, 0x80000, 0);
        name[n] = 0;
        if (page < 0) { send_folder(fd, name, body); return; }
        memcpy(name + n, here("index.html"), 11);
        fd = page;
        S2(5, fd, info);
    }
    head("200 OK", type_of(name), *(long *)(info + 48));
    flush();
    long k;
    while (body && (k = S3(0, fd, data, sizeof data)) > 0) if (!send_all(data, k)) return;
}

static const char welcome[] =
    "<!doctype html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width\">\n<title>My Rust OS</title>\n"
    "<style>\nbody { font: 18px/1.6 monospace; background: #16161c; color: #ddd; max-width: 40em; margin: 4em auto; padding: 0 1em }\n"
    "h1 { color: #e8703a }\ncode { color: #7ec87e }\n</style>\n"
    "<h1>Hello from My Rust OS!</h1>\n<p>This page comes from a web server running on an operating system written from scratch in Rust.\n"
    "<p lang=\"th\">\xE0\xB8\xAA\xE0\xB8\xA7\xE0\xB8\xB1\xE0\xB8\xAA\xE0\xB8\x94\xE0\xB8\xB5</p>\n"
    "<p>Change it: open <code>www/index.html</code> in the Text Editor, save, and reload this page.\n</html>\n";

__attribute__((used)) static void start(u64 *sp) {
    long argc = sp[0];
    char **argv = (char **)(sp + 1), **envp = argv + argc + 1;
    const char *home = "/", *folder = 0;
    for (char **e = envp; *e; e++) if (equal_part(*e, "HOME=", 5)) home = *e + 5;
    long port = 8080;
    for (int i = 1; i < argc; i++) {
        long v = 0; const char *p = argv[i];
        while (*p >= '0' && *p <= '9' && v < 100000) v = v * 10 + *p++ - '0';
        if (!*p && p != argv[i] && i == 1) port = v; else folder = argv[i];
    }
    if (port < 1 || port > 65535 || (folder && folder[0] == '-')) { say("usage: webserver [PORT] [FOLDER]\n"); S1(231, 2); }
    if (!folder) {
        if (S1(80, home) < 0) { say("webserver: no home folder\n"); S1(231, 1); }
        folder = "www";
        if (S2(83, folder, 0755) == 0) {
            int fd = S3(2, "www/index.html", 0301, 0644);
            if (fd >= 0) { S3(1, fd, welcome, sizeof welcome - 1); S1(3, fd); }
        }
    }
    if (S1(80, folder) < 0) { say("webserver: cannot open the folder "); say(folder); say("\n"); S1(231, 1); }

    int door = S3(41, 2, 1 | 0x80000, 0);
    u8 name[16] = {2, 0, (u8)(port >> 8), (u8)port};
    long r = door < 0 ? door : S3(49, door, name, 16);
    if (r >= 0) r = S2(50, door, 32);
    if (r < 0) {
        say("webserver: cannot use port "); number(port);
        say(r == -98 ? ": another program is using it\n" : r == -13 ? ": ports below 1024 need sudo\n" : ": no network\n");
        S1(231, 1);
    }
    say("Web server on port "); number(port); say(", folder "); say(folder);
    say("\nIn this OS:      netsurf http://localhost:"); number(port);
    say("\nIn Windows:      http://localhost:8080 (run.ps1 passes port 8080 on)\nCtrl+C stops it.\n");
    int visitors = 0;
    for (;;) {
        int st;
        while (visitors > 0 && S4(61, -1, &st, visitors >= MAX_VISITORS ? 0 : 1, 0) > 0) visitors--;
        client = S4(288, door, 0, 0, 0x80000);
        if (client < 0) continue;
        long pid = S0(57);
        if (pid == 0) { S1(3, door); serve(); S1(231, 0); }
        if (pid > 0) visitors++;
        S1(3, client);
    }
}
ENTRY
