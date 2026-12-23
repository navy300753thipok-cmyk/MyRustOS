/*
 * fetch_myos.c - NetSurf fetcher for http: and https: on My Rust OS.
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 *
 * Instead of libcurl + OpenSSL, the kernel does the network work: TCP, TLS (rustls) and HTTP live
 * in the kernel (src/http.rs). Each request goes to the kernel with system call 24 in "async" mode:
 * the kernel loads it in a background task and we ask with system call 28 whether it is done, so
 * NetSurf keeps drawing and reacting to the mouse while pages and images load (up to 4 at once).
 * The answer arrives as one block laid out like an HTTP response; we hand NetSurf the status, each
 * header line and the body, exactly as the curl fetcher does.
 *
 * Registered under the name fetch_curl_register() so content/fetch.c calls it unchanged
 * (content/fetch.c is compiled with -DWITH_CURL, see tools/build_netsurf.py).
 */

#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <stdio.h>
#include <myos.h>

#include <libwapcaplet/libwapcaplet.h>

#include "utils/errors.h"
#include "utils/log.h"
#include "utils/nsurl.h"
#include "utils/ring.h"
#include "utils/corestrings.h"
#include "utils/messages.h"
#include "utils/useragent.h"
#include "content/urldb.h"
#include "content/fetch.h"
#include "content/fetchers.h"
#include "download_myos.h"

struct myos_fetch {
	struct fetch *parent;
	nsurl *url;
	bool only_2xx;
	char *method;      /* "GET" or "POST" */
	char *headers;     /* all request headers, "Name: value\r\n" each */
	char *body;        /* POST data or NULL */
	size_t body_len;
	int request;       /* kernel request id, 0 = not sent yet */
	bool aborted;
	bool locked;
	struct myos_fetch *r_next, *r_prev;
};

static struct myos_fetch *ring = NULL;

static void append(char **s, size_t *len, size_t *cap, const char *add, size_t n)
{
	if (*len + n + 1 > *cap) {
		size_t want = (*len + n + 1) * 2;
		char *bigger = realloc(*s, want);
		if (bigger == NULL) return;
		*s = bigger;
		*cap = want;
	}
	memcpy(*s + *len, add, n);
	*len += n;
	(*s)[*len] = '\0';
}

static void append_str(char **s, size_t *len, size_t *cap, const char *add)
{
	append(s, len, cap, add, strlen(add));
}

/* multipart/form-data body for forms with enctype="multipart/form-data" */
static char *multipart_body(const struct fetch_multipart_data *parts, const char *boundary, size_t *out_len)
{
	char *s = NULL;
	size_t len = 0, cap = 0;
	for (; parts != NULL; parts = parts->next) {
		append_str(&s, &len, &cap, "--");
		append_str(&s, &len, &cap, boundary);
		append_str(&s, &len, &cap, "\r\nContent-Disposition: form-data; name=\"");
		append_str(&s, &len, &cap, parts->name);
		if (parts->file) {
			append_str(&s, &len, &cap, "\"; filename=\"");
			append_str(&s, &len, &cap, parts->value);
			append_str(&s, &len, &cap, "\"\r\nContent-Type: application/octet-stream\r\n\r\n");
			FILE *f = parts->rawfile ? fopen(parts->rawfile, "rb") : NULL;
			if (f != NULL) {
				char buf[4096];
				size_t n;
				while ((n = fread(buf, 1, sizeof buf, f)) > 0)
					append(&s, &len, &cap, buf, n);
				fclose(f);
			}
			append_str(&s, &len, &cap, "\r\n");
		} else {
			append_str(&s, &len, &cap, "\"\r\n\r\n");
			append_str(&s, &len, &cap, parts->value);
			append_str(&s, &len, &cap, "\r\n");
		}
	}
	append_str(&s, &len, &cap, "--");
	append_str(&s, &len, &cap, boundary);
	append_str(&s, &len, &cap, "--\r\n");
	*out_len = len;
	return s;
}

static bool myos_fetch_initialise(lwc_string *scheme)
{
	return true;
}

static void myos_fetch_finalise(lwc_string *scheme)
{
}

static bool myos_fetch_acceptable(const nsurl *url)
{
	return true;
}

static void *myos_fetch_setup(struct fetch *parent, nsurl *url, bool only_2xx, bool downgrade_tls,
		const char *post_urlenc, const struct fetch_multipart_data *post_multipart,
		const char **headers)
{
	struct myos_fetch *f = calloc(1, sizeof *f);
	if (f == NULL) return NULL;
	f->parent = parent;
	f->url = nsurl_ref(url);
	f->only_2xx = only_2xx;

	size_t len = 0, cap = 0;
	char *h = NULL;
	append_str(&h, &len, &cap, "User-Agent: ");
	append_str(&h, &len, &cap, user_agent_string());
	append_str(&h, &len, &cap, "\r\nAccept: text/html,application/xhtml+xml,image/*,text/css,*/*;q=0.8\r\n");
	append_str(&h, &len, &cap, "Accept-Language: en,th;q=0.9\r\n");
	for (int i = 0; headers != NULL && headers[i] != NULL; i++) {
		append_str(&h, &len, &cap, headers[i]);
		append_str(&h, &len, &cap, "\r\n");
	}
	char *cookie = urldb_get_cookie(url, true);
	if (cookie != NULL) {
		append_str(&h, &len, &cap, "Cookie: ");
		append_str(&h, &len, &cap, cookie);
		append_str(&h, &len, &cap, "\r\n");
		free(cookie);
	}

	if (post_urlenc != NULL) {
		f->method = strdup("POST");
		f->body = strdup(post_urlenc);
		f->body_len = strlen(post_urlenc);
		append_str(&h, &len, &cap, "Content-Type: application/x-www-form-urlencoded\r\n");
	} else if (post_multipart != NULL) {
		char boundary[64];
		snprintf(boundary, sizeof boundary, "----MyRustOSFormBoundary%lx", myos_uptime_ms());
		f->method = strdup("POST");
		f->body = multipart_body(post_multipart, boundary, &f->body_len);
		append_str(&h, &len, &cap, "Content-Type: multipart/form-data; boundary=");
		append_str(&h, &len, &cap, boundary);
		append_str(&h, &len, &cap, "\r\n");
	} else {
		f->method = strdup("GET");
	}
	f->headers = h;

	RING_INSERT(ring, f);
	return f;
}

static bool myos_fetch_start(void *ctx)
{
	return true;
}

static void myos_fetch_abort(void *ctx)
{
	struct myos_fetch *f = ctx;
	f->aborted = true;
}

static void myos_fetch_free(void *ctx)
{
	struct myos_fetch *f = ctx;
	nsurl_unref(f->url);
	free(f->method);
	free(f->headers);
	free(f->body);
	free(f);
}

static void send_msg(struct myos_fetch *f, fetch_msg *msg)
{
	f->locked = true;
	fetch_send_callback(msg, f->parent);
	f->locked = false;
}

/* read the whole answer from the descriptor the kernel gave us */
static char *read_all(int fd, size_t *out_len)
{
	size_t cap = 65536, len = 0;
	char *buf = malloc(cap + 1);
	if (buf == NULL) { close(fd); return NULL; }
	for (;;) {
		if (len == cap) {
			char *bigger = realloc(buf, cap * 2 + 1);
			if (bigger == NULL) break;
			buf = bigger;
			cap *= 2;
		}
		long n = read(fd, buf + len, cap - len);
		if (n <= 0) break;
		len += (size_t)n;
	}
	close(fd);
	buf[len] = '\0';
	*out_len = len;
	return buf;
}

/* Content-Disposition: ...; filename*=UTF-8''%E0%B9%84.pdf  -> filename="%E0%B9%84.pdf"
   (NetSurf knows only the plain form; the kernel turns %XX into letters). NULL = leave the line alone */
static char *file_name_header(const char *line, size_t n)
{
	if (n < 20 || strncasecmp(line, "Content-Disposition:", 20) != 0)
		return NULL;
	for (size_t i = 20; i + 10 < n; i++) {
		if (strncasecmp(line + i, "filename*=", 10) != 0)
			continue;
		size_t from = i + 10, end = from;
		for (; end < n && line[end] != ';' && line[end] != ' ' && line[end] != '"'; end++)
			if (line[end] == '\'')
				from = end + 1;
		char *out = malloc(end - from + 64);
		if (out != NULL)
			sprintf(out, "Content-Disposition: attachment; filename=\"%.*s\"", (int)(end - from), line + from);
		return out;
	}
	return NULL;
}

/* give NetSurf the answer: status, headers, body */
static void deliver(struct myos_fetch *f, char *answer, size_t len)
{
	fetch_msg msg;
	char *end = strstr(answer, "\r\n\r\n");
	if (end == NULL || len < 12) {
		msg.type = FETCH_ERROR;
		msg.data.error = "bad answer from the kernel";
		send_msg(f, &msg);
		return;
	}
	long status = strtol(answer + 9, NULL, 10);
	if (status == 0) {
		/* could not connect: the reason text follows the status */
		char *eol = strstr(answer, "\r\n");
		*eol = '\0';
		msg.type = FETCH_ERROR;
		msg.data.error = answer + 11;
		send_msg(f, &msg);
		return;
	}
	fetch_set_http_code(f->parent, status);

	char *location = NULL;
	char *line = strstr(answer, "\r\n") + 2;
	while (line < end + 2 && !f->aborted) {
		char *eol = strstr(line, "\r\n");
		if (eol == NULL || eol == line) break;
		size_t n = (size_t)(eol - line);
		if (n > 12 && strncasecmp(line, "X-Final-Url:", 12) == 0) {
			/* ours, not the server's */
		} else if (n > 12 && strncasecmp(line, "X-Truncated:", 12) == 0) {
			myos_download_cut(f->url);
		} else {
			char *better = file_name_header(line, n);
			msg.type = FETCH_HEADER;
			msg.data.header_or_data.buf = (const uint8_t *)(better != NULL ? better : line);
			msg.data.header_or_data.len = better != NULL ? strlen(better) : n;
			send_msg(f, &msg);
			free(better);
			if (n > 9 && strncasecmp(line, "Location:", 9) == 0) {
				const char *v = line + 9;
				while (*v == ' ' || *v == '\t') v++;
				free(location);
				location = strndup(v, (size_t)(eol - v));
			} else if (n > 11 && strncasecmp(line, "Set-Cookie:", 11) == 0) {
				char *v = strndup(line + 11, n - 11);
				char *p = v;
				while (*p == ' ' || *p == '\t') p++;
				fetch_set_cookie(f->parent, p);
				free(v);
			}
		}
		line = eol + 2;
	}
	if (f->aborted) { free(location); return; }

	if (status == 304 && strcmp(f->method, "GET") == 0) {
		msg.type = FETCH_NOTMODIFIED;
		send_msg(f, &msg);
	} else if (status >= 300 && status < 400 && location != NULL) {
		msg.type = FETCH_REDIRECT;
		msg.data.redirect = location;
		send_msg(f, &msg);
	} else if (status == 401) {
		msg.type = FETCH_AUTH;
		msg.data.auth.realm = "";
		send_msg(f, &msg);
	} else if (f->only_2xx && (status < 200 || status > 299)) {
		msg.type = FETCH_ERROR;
		msg.data.error = messages_get("Not2xx");
		send_msg(f, &msg);
	} else {
		size_t body_len = len - (size_t)(end + 4 - answer);
		if (body_len == 0 && f->only_2xx == false && strstr(answer, "\r\nX-Truncated: 1") != NULL)
			body_len = 1; /* the zero byte after the headers: without any data NetSurf would not look at the type */
		if (body_len > 0) {
			msg.type = FETCH_DATA;
			msg.data.header_or_data.buf = (const uint8_t *)end + 4;
			msg.data.header_or_data.len = body_len;
			send_msg(f, &msg);
		}
		if (!f->aborted) {
			msg.type = FETCH_FINISHED;
			send_msg(f, &msg);
		}
	}
	free(location);
}

static void myos_fetch_poll(lwc_string *scheme)
{
	struct myos_fetch *f, *keep = NULL;
	/* http and https share one ring: whichever scheme is polled serves both */
	while (ring != NULL) {
		f = ring;
		RING_REMOVE(ring, f);
		if (f->locked) { RING_INSERT(keep, f); continue; }

		if (f->aborted) {
			if (f->request > 0)
				myos_http_cancel(f->request); /* the kernel stops loading it, freeing the slot */
			fetch_remove_from_queues(f->parent);
			fetch_free(f->parent);
			continue;
		}
		if (f->request == 0) {
			int id = myos_http_async(f->method, nsurl_access(f->url), f->headers, f->body, f->body_len, 0);
			if (id == -11) { RING_INSERT(keep, f); continue; } /* kernel busy: try next round */
			if (id < 0) {
				fetch_msg msg;
				msg.type = FETCH_ERROR;
				msg.data.error = "cannot start the request";
				send_msg(f, &msg);
				fetch_remove_from_queues(f->parent);
				fetch_free(f->parent);
				continue;
			}
			f->request = id;
			fetch_msg msg;
			msg.type = FETCH_PROGRESS;
			msg.data.progress = "Loading";
			send_msg(f, &msg);
			if (f->aborted) { RING_INSERT(keep, f); continue; }
		}
		int fd = myos_http_poll(f->request);
		if (fd == -11) { RING_INSERT(keep, f); continue; }
		if (fd < 0) {
			fetch_msg msg;
			msg.type = FETCH_ERROR;
			msg.data.error = "request lost";
			send_msg(f, &msg);
		} else {
			size_t len = 0;
			char *answer = read_all(fd, &len);
			if (answer != NULL) {
				deliver(f, answer, len);
				free(answer);
			}
		}
		fetch_remove_from_queues(f->parent);
		fetch_free(f->parent);
	}
	ring = keep;
}

nserror fetch_curl_register(void)
{
	const struct fetcher_operation_table ops = {
		.initialise = myos_fetch_initialise,
		.acceptable = myos_fetch_acceptable,
		.setup = myos_fetch_setup,
		.start = myos_fetch_start,
		.abort = myos_fetch_abort,
		.free = myos_fetch_free,
		.poll = myos_fetch_poll,
		.finalise = myos_fetch_finalise,
	};
	nserror err = fetcher_add(lwc_string_ref(corestring_lwc_http), &ops);
	if (err != NSERROR_OK) return err;
	return fetcher_add(lwc_string_ref(corestring_lwc_https), &ops);
}
