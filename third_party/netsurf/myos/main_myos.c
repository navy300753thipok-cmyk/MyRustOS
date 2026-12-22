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

struct resource { const char *path; const unsigned char *data; unsigned long size; };
#include "resources.inc" /* static const struct resource resources[]; */

int netsurf_main(int argc, char **argv);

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
		snprintf(path, sizeof path, "%s/.netsurf/res/%s", home, resources[i].path);
		if (stat(path, &st) != 0 || (unsigned long)st.st_size != size) {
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
