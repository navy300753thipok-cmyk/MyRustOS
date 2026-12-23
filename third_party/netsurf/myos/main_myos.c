/*
 * main_myos.c - start NetSurf on My Rust OS.
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 *
 * NetSurf reads its resources (translated messages, default style sheets, built-in pages, icons)
 * from files. They are compiled into the program (resources.inc, made by tools/build_netsurf.py)
 * and written to .netsurf/res in the home folder the first time, or again when this build carries different ones.
 * Then NetSurf's own main() (frontends/framebuffer/gui.c, compiled as netsurf_main) runs with
 * our window surface "myos".
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <myos.h>
#include <stdbool.h>
#include <libnsfb.h>
#include <libnsfb_plot.h>
#include <libnsfb_event.h>
#include "netsurf/types.h"
#include "framebuffer/gui.h"
#include "framebuffer/fbtk.h"
#include "framebuffer/image_data.h"

struct resource { const char *path; const unsigned char *data; unsigned long size; };
#include "resources.inc" /* static const struct resource resources[]; */

int netsurf_main(int argc, char **argv);

int myos_light; /* 1 = the user chose the light theme in Settings; read once at the start */

/* The start page is written for the dark theme: these are its colours in the light one */
static const char *const page_colours[][2] = {
	{ "#e8e8ee", "#1c1c20" }, { "#252528", "#f6f6f8" }, { "#a8a9b4", "#5c5e68" }, { "#303034", "#ffffff" },
	{ "#3e3e44", "#d0d1d8" }, { "#78b4ff", "#1464d2" }, { "#8a8b96", "#666872" },
};

static char *light_page(const unsigned char *data, unsigned long size)
{
	char *out = malloc(size);
	if (out == NULL)
		return NULL;
	memcpy(out, data, size);
	for (unsigned long i = 0; i + 7 <= size; i++)
		for (size_t k = 0; out[i] == '#' && k < sizeof page_colours / sizeof page_colours[0]; k++)
			if (memcmp(out + i, page_colours[k][0], 7) == 0) {
				memcpy(out + i, page_colours[k][1], 7);
				break;
			}
	return out;
}

/* The toolbar pictures are light grey on nothing: turn them dark for the light theme */
static void dark_icons(void)
{
	struct fbtk_bitmap *all[] = {
		&left_arrow, &right_arrow, &reload, &stop_image, &history_image, &left_arrow_g, &right_arrow_g, &reload_g,
		&stop_image_g, &history_image_g, &scrolll, &scrollr, &scrollu, &scrolld,
	};
	for (size_t i = 0; i < sizeof all / sizeof all[0]; i++)
		for (int p = 0; p < all[i]->width * all[i]->height; p++)
			for (int c = 0; c < 3; c++)
				all[i]->pixdata[p * 4 + c] = 255 - all[i]->pixdata[p * 4 + c];
}

/* Choices names files in "/.netsurf/": put the user's home folder in front of each */
static char *personal(const unsigned char *data, unsigned long size, const char *home, unsigned long *out_size)
{
	static const char mark[] = "/.netsurf/";
	char *out = malloc(size * 4 + 1024);
	unsigned long n = 0;
	if (out == NULL)
		return NULL;
	for (unsigned long i = 0; i < size && n < size * 4; i++) {
		if (size - i >= sizeof mark - 1 && memcmp(data + i, mark, sizeof mark - 1) == 0) {
			memcpy(out + n, home, strlen(home));
			n += strlen(home);
		}
		out[n++] = (char)data[i];
	}
	*out_size = n;
	return out;
}

static void install(void)
{
	const char *home = getenv("HOME");
	char path[512];
	if (home == NULL)
		home = "";
	static const char *folders[] = { "/.netsurf", "/.netsurf/res", "/.netsurf/res/icons" };
	for (int i = 0; i < 3; i++) {
		snprintf(path, sizeof path, "%s%s", home, folders[i]);
		mkdir(path, 0755);
	}
	for (size_t i = 0; i < sizeof resources / sizeof resources[0]; i++) {
		struct stat st;
		const void *data = resources[i].data;
		unsigned long size = resources[i].size;
		char *own = NULL;
		if (strcmp(resources[i].path, "Choices") == 0) {
			own = personal(resources[i].data, size, home, &size);
			if (own != NULL)
				data = own;
		}
		int page = strcmp(resources[i].path, "welcome.html") == 0;
		if (page && myos_light) {
			own = light_page(data, size);
			if (own != NULL)
				data = own;
		}
		snprintf(path, sizeof path, "%s/.netsurf/res/%s", home, resources[i].path);
		if (page || stat(path, &st) != 0 || (unsigned long)st.st_size != size) {
			FILE *f = fopen(path, "wb");
			if (f == NULL) {
				printf("netsurf: cannot write %s\n", path);
			} else {
				fwrite(data, 1, size, f);
				fclose(f);
			}
		}
		free(own);
	}
}

int main(int argc, char **argv)
{
	/* for whoever works on this: with an (empty) file ~/netsurf.log, errors of scripts and console.error() go there */
	char path[256];
	struct stat st;
	snprintf(path, sizeof path, "%s/netsurf.log", getenv("HOME") != NULL ? getenv("HOME") : "");
	if (stat(path, &st) == 0) {
		FILE *f = fopen(path, "w");
		if (f != NULL) {
			setvbuf(f, NULL, _IONBF, 0);
			stderr = stdout = f;
		}
	}
	myos_light = __syscall(SYS_THEME, 0, 0, 0, 0) == 1;
	if (myos_light)
		dark_icons();
	install();
	/* NetSurf's options: our surface, the window size, then the user's arguments (a URL) */
	char *args[16];
	int n = 0;
	args[n++] = "netsurf";
	args[n++] = "-f";
	args[n++] = "myos";
	args[n++] = "-w";
	args[n++] = "900";
	args[n++] = "-h";
	args[n++] = "600";
	for (int i = 1; i < argc && n < 15; i++)
		args[n++] = argv[i];
	args[n] = NULL;
	return netsurf_main(n, args);
}
