/*
 * download_myos.c - files the page cannot show go to ~/Downloads (system call 53, src/downloads.rs).
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 *
 * A small file is already here in full when NetSurf decides that it is a download: we hand it to the kernel.
 * Of a big one the kernel gave us only the headers (fetch_myos.c, X-Truncated): then the kernel loads it itself,
 * straight to the disk, and the desktop shows the progress. That goes on when this window is closed.
 */

#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <stdbool.h>
#include <myos.h>

#include "utils/errors.h"
#include "utils/nsurl.h"
#include "content/urldb.h"
#include "netsurf/download.h"
#include "netsurf/browser_window.h"
#include "netsurf/window.h"
#include "desktop/download.h"
#include "desktop/gui_internal.h"
#include "utils/useragent.h"

#include "download_myos.h"

struct gui_download_window {
	struct download_context *ctx;
	char *data;
	size_t size, room;
	bool broken;
};

/* addresses whose answer came without its body */
static nsurl *cut[8];
static unsigned next_cut;

void myos_download_cut(nsurl *url)
{
	nsurl **slot = &cut[next_cut++ % (sizeof cut / sizeof cut[0])];
	if (*slot != NULL)
		nsurl_unref(*slot);
	*slot = nsurl_ref(url);
}

static bool was_cut(nsurl *url)
{
	for (size_t i = 0; i < sizeof cut / sizeof cut[0]; i++)
		if (cut[i] != NULL && nsurl_compare(cut[i], url, NSURL_COMPLETE))
			return true;
	return false;
}

/* let the kernel load it: with the same cookies and the same name for the browser */
static void kernel_download(nsurl *url, const char *name)
{
	char *cookie = urldb_get_cookie(url, true);
	const char *agent = user_agent_string();
	size_t size = strlen(agent) + (cookie ? strlen(cookie) : 0) + 64;
	char *headers = malloc(size);
	if (headers != NULL) {
		snprintf(headers, size, "User-Agent: %s\r\nAccept: */*\r\n", agent);
		if (cookie != NULL && cookie[0] != '\0') {
			strcat(headers, "Cookie: ");
			strcat(headers, cookie);
			strcat(headers, "\r\n");
		}
		myos_download(nsurl_access(url), headers, name, NULL, 0);
		free(headers);
	}
	free(cookie);
}

static struct gui_download_window *download_create(struct download_context *ctx, struct gui_window *parent)
{
	struct gui_download_window *dw = calloc(1, sizeof *dw);
	if (dw != NULL)
		dw->ctx = ctx;
	if (parent != NULL)
		guit->window->set_status(parent, "Saving to the Downloads folder"); /* it said "Loading" for ever */
	return dw;
}

static nserror download_data(struct gui_download_window *dw, const char *data, unsigned int size)
{
	if (dw->broken)
		return NSERROR_OK;
	if (dw->size + size > dw->room) {
		size_t room = (dw->size + size) * 2;
		char *bigger = realloc(dw->data, room);
		if (bigger == NULL) {
			dw->broken = true;
			return NSERROR_OK;
		}
		dw->data = bigger;
		dw->room = room;
	}
	memcpy(dw->data + dw->size, data, size);
	dw->size += size;
	return NSERROR_OK;
}

static void finish(struct gui_download_window *dw)
{
	download_context_destroy(dw->ctx);
	free(dw->data);
	free(dw);
}

static void download_error(struct gui_download_window *dw, const char *error_msg)
{
	finish(dw);
}

static void download_done(struct gui_download_window *dw)
{
	nsurl *url = download_context_get_url(dw->ctx);
	const char *name = download_context_get_filename(dw->ctx);
	if (dw->broken || was_cut(url))
		kernel_download(url, name);
	else
		myos_download(nsurl_access(url), "", name, dw->data != NULL ? dw->data : "", dw->size);
	finish(dw);
}

static struct gui_download_table download_table = {
	.create = download_create,
	.data = download_data,
	.error = download_error,
	.done = download_done,
};
struct gui_download_table *myos_download_table = &download_table;

/* menu: keep the page (or picture) that is open now as a file */
void myos_save_page(struct browser_window *bw)
{
	nsurl *url = browser_window_access_url(bw);
	if (url != NULL && (strncmp(nsurl_access(url), "http://", 7) == 0 || strncmp(nsurl_access(url), "https://", 8) == 0))
		kernel_download(url, "");
}
