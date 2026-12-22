/* fetch.c - like a tiny curl: fetch URL [-o FILE] [-i] [-d DATA]
   Uses system call 24 (the kernel's HTTP/HTTPS) and reads the answer with ordinary read(). */
#include <myos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *url = 0, *out = 0, *data = 0;
    int show_head = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "-o") && i + 1 < argc) out = argv[++i];
        else if (!strcmp(argv[i], "-d") && i + 1 < argc) data = argv[++i];
        else if (!strcmp(argv[i], "-i")) show_head = 1;
        else url = argv[i];
    }
    if (!url) { printf("usage: fetch URL [-i] [-o FILE] [-d POSTDATA]\n"); return 2; }

    int fd = myos_http(data ? "POST" : "GET", url,
                       data ? "Content-Type: application/x-www-form-urlencoded\r\n" : "",
                       data, data ? strlen(data) : 0, 1);
    if (fd < 0) { printf("fetch: error %d\n", fd); return 1; }

    /* read the whole answer */
    size_t cap = 65536, len = 0;
    char *buf = malloc(cap);
    for (;;) {
        if (len == cap) { cap *= 2; buf = realloc(buf, cap); }
        int n = read(fd, buf + len, cap - len);
        if (n <= 0) break;
        len += n;
    }
    close(fd);

    char *end = 0;
    for (size_t i = 0; i + 3 < len; i++)
        if (!memcmp(buf + i, "\r\n\r\n", 4)) { end = buf + i; break; }
    if (!end) { printf("fetch: bad answer\n"); return 1; }
    int status = atoi(buf + 9);
    char *body = end + 4;
    size_t body_len = len - (body - buf);
    if (status == 0) {
        *strchr(buf, '\r') = 0;
        printf("fetch: %s\n", buf + 11);
        return 1;
    }
    if (show_head) fwrite(buf, 1, body - buf, stdout);
    if (out) {
        FILE *f = fopen(out, "wb");
        if (!f) { perror(out); return 1; }
        fwrite(body, 1, body_len, f);
        fclose(f);
        printf("status %d, saved %zu bytes to %s\n", status, body_len, out);
    } else {
        fwrite(body, 1, body_len > 1500 ? 1500 : body_len, stdout);
        printf("\n-- status %d, %zu bytes\n", status, body_len);
    }
    return status >= 400;
}
