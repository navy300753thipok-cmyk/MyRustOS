/* paint.c - the first graphical program in ring 3: opens a window through system calls and paints with the mouse.
   Left drag = draw, right click = next colour, c = clear, the window can be resized, the close button ends it. */
#include <myos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static unsigned *pixels;
static int width = 480, height = 320;
static const unsigned COLORS[] = { 0x202020, 0xd03030, 0x2a8a3a, 0x2050c0, 0xe08a00, 0x8a40b0 };
static int color;

static void fill(int x, int y, int w, int h, unsigned c) {
    for (int j = y; j < y + h; j++)
        for (int i = x; i < x + w; i++)
            if (i >= 0 && j >= 0 && i < width && j < height) pixels[j * width + i] = c;
}

static void palette(void) {
    fill(0, 0, width, 24, 0xeeeeee);
    for (int i = 0; i < 6; i++) fill(6 + i * 24, 4, 18, 16, COLORS[i]);
    fill(6 + color * 24, 21, 18, 2, 0x000000); /* mark the colour in use */
}

static void clear(void) {
    for (int y = 0; y < height; y++)          /* soft gradient so the picture shows the window really is ours */
        for (int x = 0; x < width; x++)
            pixels[y * width + x] = 0xffffff - ((unsigned)(y * 24 / (height ? height : 1)) * 0x010101);
    palette();
}

/* thick line from (x0,y0) to (x1,y1): stamp 5x5 squares along the way */
static void line(int x0, int y0, int x1, int y1, int *bx0, int *by0, int *bx1, int *by1) {
    int dx = abs(x1 - x0), dy = abs(y1 - y0), steps = dx > dy ? dx : dy;
    for (int i = 0; i <= steps; i++) {
        int x = x0 + (steps ? (x1 - x0) * i / steps : 0), y = y0 + (steps ? (y1 - y0) * i / steps : 0);
        if (y > 26) fill(x - 2, y - 2, 5, 5, COLORS[color]);
    }
    *bx0 = (x0 < x1 ? x0 : x1) - 3; *by0 = (y0 < y1 ? y0 : y1) - 3;
    *bx1 = (x0 > x1 ? x0 : x1) + 3; *by1 = (y0 > y1 ? y0 : y1) + 3;
}

int main(void) {
    pixels = malloc((size_t)width * height * 4);
    clear();
    int win = myos_win_create(width, height, "Paint (C program)", strlen("Paint (C program)"));
    if (win < 0) { printf("cannot open a window (%d)\n", win); return 1; }
    myos_win_present(win, pixels, 0, 0, width, height);
    printf("paint: window %d open. Draw with the mouse, right click = colour, c = clear\n", win);
    int down = 0, lx = 0, ly = 0, strokes = 0;
    for (;;) {
        myos_event ev;
        int r = myos_win_event(win, &ev, 1000);
        if (r < 0) break;
        if (r == 0) continue;
        if (ev.kind == MYOS_EV_CLOSE) break;
        if (ev.kind == MYOS_EV_RESIZE) {
            unsigned *bigger = malloc((size_t)ev.w * ev.h * 4);
            if (!bigger) continue;
            free(pixels);
            pixels = bigger;
            width = ev.w; height = ev.h;
            myos_win_resize(win, width, height);
            clear();
            myos_win_present(win, pixels, 0, 0, width, height);
        } else if (ev.kind == MYOS_EV_DOWN && ev.button == 1) {
            if (ev.y < 24) { /* palette */
                int i = (ev.x - 6) / 24;
                if (i >= 0 && i < 6) { color = i; palette(); myos_win_present(win, pixels, 0, 0, width, 24); }
                continue;
            }
            down = 1; lx = ev.x; ly = ev.y;
            int a, b, c, d;
            line(lx, ly, lx, ly, &a, &b, &c, &d);
            myos_win_present(win, pixels, a, b, c - a, d - b);
        } else if (ev.kind == MYOS_EV_MOVE && down && ev.button == 1) {
            int a, b, c, d;
            line(lx, ly, ev.x, ev.y, &a, &b, &c, &d);
            myos_win_present(win, pixels, a, b, c - a, d - b);
            lx = ev.x; ly = ev.y;
        } else if (ev.kind == MYOS_EV_UP && ev.button == 1) {
            if (down) strokes++;
            down = 0;
        } else if (ev.kind == MYOS_EV_DOWN && ev.button == 2) {
            color = (color + 1) % 6;
            palette();
            myos_win_present(win, pixels, 0, 0, width, 24);
        } else if (ev.kind == MYOS_EV_KEY && ev.key == 'c') {
            clear();
            myos_win_present(win, pixels, 0, 0, width, height);
        } else if (ev.kind == MYOS_EV_KEY && ev.key == 't') {
            char title[64];
            snprintf(title, sizeof title, "Paint - %d strokes", strokes);
            myos_win_title(win, title, strlen(title));
        }
    }
    printf("paint: closed after %d strokes\n", strokes);
    return 0;
}
