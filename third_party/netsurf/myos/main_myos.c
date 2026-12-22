/*
 * main_myos.c - start NetSurf on My Rust OS.
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 *
 * NetSurf reads its resources (translated messages, default style sheets, built-in pages, icons)
 * from files. They are compiled into the program (resources.inc, made by tools/build_netsurf.py)
 * and written to /.netsurf/res the first time, or again when this build carries different ones.
 * Then NetSurf's own main() (frontends/framebuffer/gui.c, compiled as netsurf_main) runs with
 * our window surface "myos".
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

struct resource { const char *path; const unsigned char *data; unsigned long size; };
#include "resources.inc" /* static const struct resource resources[]; */

int netsurf_main(int argc, char **argv);

static void install(void)
{
	mkdir("/.netsurf", 0755);
	mkdir("/.netsurf/res", 0755);
	mkdir("/.netsurf/res/icons", 0755);
	for (size_t i = 0; i < sizeof resources / sizeof resources[0]; i++) {
		char path[256];
		struct stat st;
		snprintf(path, sizeof path, "/.netsurf/res/%s", resources[i].path);
		if (stat(path, &st) == 0 && (unsigned long)st.st_size == resources[i].size)
			continue; /* already there */
		FILE *f = fopen(path, "wb");
		if (f == NULL) {
			printf("netsurf: cannot write %s\n", path);
			continue;
		}
		fwrite(resources[i].data, 1, resources[i].size, f);
		fclose(f);
	}
}

int main(int argc, char **argv)
{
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
