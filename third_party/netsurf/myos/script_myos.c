/*
 * My Rust OS: the C half of modern.js.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * modern.js builds today's browser API out of the functions here (it calls them N.something). A page can replace
 * any function of the language or of modern.js that it can reach, so every rule that protects the user is kept on
 * this side: which site may read the answer of which other site, where cookies go, what the address bar shows.
 *
 * Loading: requests go to the kernel, which works on them in the background; a timer asks for the results.
 * Modules: a module is run only when everything it imports is there, so nothing ever waits.
 */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <ctype.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <myos.h>
#include <nsutils/time.h>

#include "utils/corestrings.h"
#include "utils/errors.h"
#include "utils/nsurl.h"
#include "utils/useragent.h"
#include "utils/utf8.h"
#include "netsurf/content.h"
#include "netsurf/misc.h"
#include "netsurf/window.h"
#include "netsurf/browser_window.h"
#include "content/hlcache.h"
#include "content/llcache.h"
#include "content/urldb.h"
#include "css/utils.h"
#include "desktop/browser_history.h"
#include "desktop/browser_private.h"
#include "desktop/gui_internal.h"
#include "desktop/textarea.h"
#include "html/html.h"
#include "html/private.h"
#include "html/box.h"
#include "html/css.h"
#include "html/box_construct.h"
#include "html/box_inspect.h"
#include "html/form_internal.h"
#include "html/interaction.h"
#include "html/layout_internal.h"

#include "duktape/binding.h"
#include "duktape/private.h"
#include "javascript/duktape/duktape.h"
#include "javascript/duktape/dukky.h"

#include "myos/video_myos.h"
#include "myos/css_myos.h"
#include "myos/csspage_myos.h"
#include "myos/selector_myos.h"
#include "myos/script_myos.h"

#define HOOKS MAGIC(MYOS_HOOKS)
#define CALLS MAGIC(MYOS_CALLS)
#define PAGE MAGIC(MYOS_PAGE)
#define TAGS MAGIC(MYOS_TAGS)

struct module {
	struct module *next;
	char *url, *text;
	size_t length;
	enum { LOADING, READY, FAILED } state;
	char **needs;
	int need_count;
	unsigned seen;
};

/* something that runs when a module and all it needs is there */
struct waiting {
	struct waiting *next;
	enum { SCRIPT, INLINE, IMPORT } what;
	struct module *root;
	dom_node *node;
	int call;		/* IMPORT: the function to tell */
	bool counted;		/* the page waits for it */
	bool ready;
};

struct mapping { struct mapping *next; char *from, *to; };

struct page {
	struct page *next;
	duk_context *ctx;
	struct browser_window *bw;
	html_content *c;
	nsurl *shown;		/* pushState() */
	dom_node *current;	/* document.currentScript */
	bool closed, loaded;
	int next_call;
	struct module *modules;
	struct waiting *waiting;
	struct mapping *map;
	char **scripts;		/* addresses for import(), by number */
	int script_count;
	uint64_t clicked;
	int inline_count;
	unsigned seen;
};

struct job {
	struct job *next;
	struct page *page;
	int id, request, hops;
	bool asking, special;	/* asking = the OPTIONS question before the real request */
	bool crossed;		/* it left the site of the page */
	bool dead;
	int cookies;		/* 0 never, 1 own site, 2 everywhere */
	enum { CORS, NO_CORS, SAME } mode;
	char *method, *headers, *body;
	size_t body_size;
	nsurl *url;
	struct module *module;	/* else: the function of modern.js with number id */
};

static struct page *pages;
static struct job *jobs;
static bool ticking;

static struct page *page_of(duk_context *ctx)
{
	for (struct page *p = pages; p != NULL; p = p->next) if (p->ctx == ctx) return p;
	return NULL;
}

static struct page *page_for(html_content *c)
{
	if (c == NULL || c->jsthread == NULL) return NULL;
	for (struct page *p = pages; p != NULL; p = p->next) if (p->c == c) return p->closed ? NULL : p;
	return NULL;
}

/* ---------- small things ---------- */

struct text { char *p; size_t n, room; };

static void put(struct text *t, const char *s, size_t n)
{
	if (t->n + n + 1 > t->room) {
		size_t room = (t->n + n + 1) * 2;
		char *more = realloc(t->p, room);
		if (more == NULL) return;
		t->p = more, t->room = room;
	}
	memcpy(t->p + t->n, s, n);
	t->n += n;
	t->p[t->n] = 0;
}
static void puts_(struct text *t, const char *s) { put(t, s, strlen(s)); }

static bool same_origin(nsurl *a, nsurl *b) { return nsurl_compare(a, b, NSURL_SCHEME | NSURL_HOST | NSURL_PORT); }
static nsurl *address(struct page *p) { return p->shown != NULL ? p->shown : content_get_url(&p->c->base); }

static bool scheme_is(nsurl *u, const char *name)
{
	lwc_string *s = nsurl_get_component(u, NSURL_SCHEME);
	bool r = s != NULL && lwc_string_length(s) == strlen(name) && strncasecmp(lwc_string_data(s), name, strlen(name)) == 0;
	if (s != NULL) lwc_string_unref(s);
	return r;
}
static bool is_web(nsurl *u) { return scheme_is(u, "http") || scheme_is(u, "https"); }

static void host_of_url(nsurl *u, char *out, size_t room)
{
	lwc_string *s = nsurl_get_component(u, NSURL_HOST);
	size_t n = s != NULL ? lwc_string_length(s) : 0;
	if (n >= room) n = room - 1;
	if (s != NULL) {
		memcpy(out, lwc_string_data(s), n);
		lwc_string_unref(s);
	}
	out[n] = 0;
}
static bool is_local(nsurl *u) { char h[256]; host_of_url(u, h, sizeof(h)); return strcmp(h, "localhost") == 0 || strncmp(h, "127.", 4) == 0 || strcmp(h, "[::1]") == 0; }

/* "https://example.com:8080", "null" for files */
static char *origin_of(nsurl *u)
{
	char *s = NULL;
	size_t n;
	if (!is_web(u) || nsurl_get(u, NSURL_SCHEME | NSURL_HOST | NSURL_PORT, &s, &n) != NSERROR_OK) return strdup("null");
	while (n > 0 && s[n - 1] == '/') s[--n] = 0;
	return s;
}

/* a.example.com and b.example.com belong together; example.co.uk and other.co.uk do not. Unsure = no */
static bool same_site(nsurl *a, nsurl *b)
{
	char x[256], y[256];
	host_of_url(a, x, sizeof(x)), host_of_url(b, y, sizeof(y));
	if (strcasecmp(x, y) == 0) return true;
	size_t n = strlen(x), m = strlen(y);
	const char *less = n < m ? x : y, *big = n < m ? y : x;
	size_t s = strlen(less), l = strlen(big);
	if (l > s && strchr(less, '.') != NULL && strcasecmp(big + l - s, less) == 0 && big[l - s - 1] == '.') return true;
	/* the last two parts, when the one before the end is too long to be "co", "com", "ac" */
	const char *d = strrchr(x, '.'), *e = strrchr(y, '.');
	if (d == NULL || e == NULL || isdigit((unsigned char)d[1]) || strcasecmp(d, e) != 0) return false;
	const char *f = d, *g = e;
	while (f > x && f[-1] != '.') f--;
	while (g > y && g[-1] != '.') g--;
	return d - f > 3 && strcasecmp(f, g) == 0;
}

/* ---------- calling modern.js ---------- */

/* ... args -> ... result */
static bool hook(struct page *p, const char *name, int args)
{
	duk_context *ctx = p->ctx;
	duk_get_global_string(ctx, HOOKS);
	if (duk_is_undefined(ctx, -1)) { /* modern.js did not start */
		duk_pop_n(ctx, args + 1);
		duk_push_undefined(ctx);
		return false;
	}
	duk_get_prop_string(ctx, -1, name);
	duk_remove(ctx, -2);
	duk_insert(ctx, -(args + 1));
	return dukky_pcall(ctx, args, true) == 0;
}

static void call_back(struct page *p, int id, int args, bool keep)
{
	duk_context *ctx = p->ctx;
	duk_get_global_string(ctx, CALLS);
	duk_get_prop_index(ctx, -1, id);
	duk_remove(ctx, -2);
	duk_insert(ctx, -(args + 1));
	if (!keep) {
		duk_get_global_string(ctx, CALLS);
		duk_push_int(ctx, id);
		duk_del_prop(ctx, -2);
		duk_pop(ctx);
	}
	dukky_pcall(ctx, args, true);
	duk_pop(ctx);
}

static int keep_call(struct page *p, duk_context *ctx, duk_idx_t idx)
{
	int id = ++p->next_call;
	idx = duk_normalize_index(ctx, idx);
	duk_get_global_string(ctx, CALLS);
	duk_dup(ctx, idx);
	duk_put_prop_index(ctx, -2, id);
	duk_pop(ctx);
	return id;
}

/* ---------- loading ---------- */

static void tick(void *unused);
static void module_arrived(struct page *p, struct module *m, const char *text, size_t n);

static void wake(void)
{
	if (ticking) return;
	ticking = true;
	guit->misc->schedule(1, tick, NULL);
}

static void free_job(struct job *j)
{
	if (j->request > 0) myos_http_cancel(j->request);
	free(j->method), free(j->headers), free(j->body);
	if (j->url != NULL) nsurl_unref(j->url);
	free(j);
}

/* the value of a header; next = where to go on looking */
static const char *header(const char *head, const char *name, size_t *n, const char **next)
{
	size_t k = strlen(name);
	while (head != NULL && *head != 0) {
		const char *end = strstr(head, "\r\n");
		size_t l = end != NULL ? (size_t)(end - head) : strlen(head);
		if (l > k && head[k] == ':' && strncasecmp(head, name, k) == 0) {
			const char *v = head + k + 1;
			l -= k + 1;
			while (l > 0 && (*v == ' ' || *v == '\t')) v++, l--;
			while (l > 0 && (v[l - 1] == ' ' || v[l - 1] == '\t')) l--;
			*n = l;
			if (next != NULL) *next = end != NULL ? end + 2 : NULL;
			return v;
		}
		head = end != NULL ? end + 2 : NULL;
	}
	return NULL;
}

/* is the word in a list like "GET, PUT"? */
static bool listed(const char *head, const char *name, const char *word, size_t w, bool star)
{
	const char *next = head, *v;
	size_t n;
	while ((v = header(next, name, &n, &next)) != NULL) {
		size_t i = 0;
		while (i < n) {
			while (i < n && (v[i] == ',' || v[i] == ' ')) i++;
			size_t s = i;
			while (i < n && v[i] != ',' && v[i] != ' ') i++;
			if ((i - s == w && strncasecmp(v + s, word, w) == 0) || (star && i - s == 1 && v[s] == '*')) return true;
		}
	}
	return false;
}

/* does the other site allow this page to read the answer? */
static bool allowed(struct job *j, const char *head)
{
	size_t n = 0;
	const char *v = header(head, "Access-Control-Allow-Origin", &n, NULL);
	bool secret = j->cookies == 2;
	if (v == NULL) return false;
	if (n == 1 && *v == '*') return !secret;
	char *me = origin_of(content_get_url(&j->page->c->base));
	bool r = me != NULL && strlen(me) == n && strncasecmp(me, v, n) == 0;
	free(me);
	if (r && secret) {
		v = header(head, "Access-Control-Allow-Credentials", &n, NULL);
		r = v != NULL && n == 4 && strncmp(v, "true", 4) == 0;
	}
	return r;
}

/* headers only the browser may set */
static bool forbidden(const char *s, size_t n)
{
	static const char *names[] = { "accept-charset", "accept-encoding", "access-control-request-headers", "access-control-request-method",
		"connection", "content-length", "cookie", "cookie2", "date", "dnt", "expect", "host", "keep-alive", "origin", "referer", "set-cookie",
		"te", "trailer", "transfer-encoding", "upgrade", "user-agent", "via", NULL };
	if ((n >= 4 && strncasecmp(s, "sec-", 4) == 0) || (n >= 6 && strncasecmp(s, "proxy-", 6) == 0)) return true;
	for (int i = 0; names[i] != NULL; i++) if (strlen(names[i]) == n && strncasecmp(s, names[i], n) == 0) return true;
	return n == 0;
}

static bool simple(const char *s, size_t n, const char *v, size_t m)
{
	if ((n == 6 && strncasecmp(s, "accept", 6) == 0) || (n == 15 && strncasecmp(s, "accept-language", 15) == 0) ||
	    (n == 16 && strncasecmp(s, "content-language", 16) == 0)) return true;
	if (n != 12 || strncasecmp(s, "content-type", 12) != 0) return false;
	for (size_t i = 0; i < m; i++) if (v[i] == ';') { m = i; break; }
	while (m > 0 && v[m - 1] == ' ') m--;
	return (m == 33 && strncasecmp(v, "application/x-www-form-urlencoded", m) == 0) || (m == 19 && strncasecmp(v, "multipart/form-data", m) == 0) ||
		(m == 10 && strncasecmp(v, "text/plain", m) == 0);
}

/* walk through "Name: value\r\n"...; false = the end */
static bool each(const char **at, const char **name, size_t *n, const char **value, size_t *m)
{
	const char *s = *at, *end, *colon;
	if (s == NULL || *s == 0) return false;
	end = strstr(s, "\r\n");
	if (end == NULL) end = s + strlen(s);
	colon = memchr(s, ':', end - s);
	*name = s;
	*n = colon != NULL ? (size_t)(colon - s) : 0;
	*value = colon != NULL ? colon + 1 : end;
	while (*value < end && **value == ' ') (*value)++;
	*m = end - *value;
	*at = *end != 0 ? end + 2 : end;
	return true;
}

static bool with_cookies(struct job *j)
{
	nsurl *me = content_get_url(&j->page->c->base);
	if (j->asking || j->cookies == 0 || (j->cookies == 1 && j->crossed)) return false;
	return same_site(me, j->url); /* what other sites put here for tracking stays at home */
}

static bool ask_kernel(struct job *j) /* false = the kernel is busy */
{
	struct text h = { 0 };
	const char *at = j->headers, *name, *value;
	size_t n, m;
	nsurl *page = content_get_url(&j->page->c->base);
	char *origin = origin_of(page);
	bool accept = false, first = true;

	puts_(&h, "User-Agent: "), puts_(&h, user_agent_string()), puts_(&h, "\r\nAccept-Language: en,th;q=0.9\r\n");
	if (j->asking) {
		puts_(&h, "Access-Control-Request-Method: "), puts_(&h, j->method), puts_(&h, "\r\n");
		while (each(&at, &name, &n, &value, &m)) {
			if (simple(name, n, value, m)) continue;
			puts_(&h, first ? "Access-Control-Request-Headers: " : ",");
			for (size_t i = 0; i < n; i++) { char c = tolower((unsigned char)name[i]); put(&h, &c, 1); }
			first = false;
		}
		if (!first) puts_(&h, "\r\n");
	} else {
		while (each(&at, &name, &n, &value, &m)) {
			if (n == 6 && strncasecmp(name, "accept", 6) == 0) accept = true;
			put(&h, name, n), puts_(&h, ": "), put(&h, value, m), puts_(&h, "\r\n");
		}
	}
	if (!accept) puts_(&h, "Accept: */*\r\n");
	if (j->crossed || (strcmp(j->method, "GET") != 0 && strcmp(j->method, "HEAD") != 0)) puts_(&h, "Origin: "), puts_(&h, origin), puts_(&h, "\r\n");
	if (is_web(page) && !(scheme_is(page, "https") && !scheme_is(j->url, "https"))) {
		char *full = NULL;
		size_t k;
		if (!j->crossed && nsurl_get(address(j->page), NSURL_COMPLETE & ~NSURL_FRAGMENT & ~NSURL_CREDENTIALS, &full, &k) == NSERROR_OK)
			puts_(&h, "Referer: "), puts_(&h, full), puts_(&h, "\r\n");
		else puts_(&h, "Referer: "), puts_(&h, origin), puts_(&h, "/\r\n");
		free(full);
	}
	if (with_cookies(j)) {
		char *cookie = urldb_get_cookie(j->url, true);
		if (cookie != NULL) puts_(&h, "Cookie: "), puts_(&h, cookie), puts_(&h, "\r\n");
		free(cookie);
	}
	int id = myos_http_async(j->asking ? "OPTIONS" : j->method, nsurl_access(j->url), h.p, j->asking ? NULL : j->body, j->asking ? 0 : j->body_size, 0);
	free(h.p);
	free(origin);
	if (id == -EAGAIN) return false;
	j->request = id;
	return true;
}

/* tell who asked. status 0 = failed (text = why), -1 = arrived, but the page may not look at it */
static void answer(struct job *j, int status, const char *text, const char *head, const char *body, size_t size)
{
	struct page *p = j->page;
	duk_context *ctx = p->ctx;
	if (j->module != NULL) {
		if (status >= 200 && status < 300) module_arrived(p, j->module, body, size);
		else {
			fprintf(stderr, "module %s: %s\n", j->module->url, status == 0 ? text : "not found");
			module_arrived(p, j->module, NULL, 0);
		}
		return;
	}
	duk_push_int(ctx, status);
	duk_push_string(ctx, text);
	struct text h = { 0 };
	const char *at = head, *name, *value;
	size_t n, m;
	while (status > 0 && each(&at, &name, &n, &value, &m)) {
		static const char *safe[] = { "cache-control", "content-language", "content-length", "content-type", "expires", "last-modified", "pragma", NULL };
		bool ok = !j->crossed || listed(head, "Access-Control-Expose-Headers", name, n, j->cookies != 2);
		for (int i = 0; !ok && safe[i] != NULL; i++) ok = strlen(safe[i]) == n && strncasecmp(safe[i], name, n) == 0;
		if ((n == 10 && strncasecmp(name, "set-cookie", 10) == 0) || (n == 11 && strncasecmp(name, "x-final-url", 11) == 0)) ok = false;
		if (ok && n > 0) put(&h, name, n), puts_(&h, ":"), put(&h, value, m), puts_(&h, "\r\n");
	}
	duk_push_lstring(ctx, h.p, h.n);
	free(h.p);
	duk_push_string(ctx, status > 0 ? nsurl_access(j->url) : "");
	void *to = duk_push_buffer(ctx, status > 0 ? size : 0, false);
	if (to != NULL && status > 0 && size > 0) memcpy(to, body, size);
	call_back(p, j->id, 5, false);
}

/* returns true when the job is finished */
static bool arrived(struct job *j, char *all, size_t size)
{
	char *end = strstr(all, "\r\n\r\n"), *line = strstr(all, "\r\n");
	int status = size > 12 ? atoi(all + 9) : 0;
	nsurl *me = content_get_url(&j->page->c->base);
	if (end == NULL || line == NULL || status == 0) {
		if (line != NULL) *line = 0;
		answer(j, 0, size > 11 ? all + 11 : "no answer", NULL, NULL, 0);
		return true;
	}
	*line = 0;
	char *head = line == end ? end : line + 2, *body = end + 4;
	size_t body_size = size - (size_t)(body - all);
	end[line == end ? 0 : 2] = 0;
	if (line == end) head = "";
	const char *text = strlen(all) > 13 ? all + 13 : "";

	if (j->asking) { /* may we? */
		bool ok = status >= 200 && status < 300 && allowed(j, head);
		bool star = j->cookies != 2;
		if (ok && strcmp(j->method, "GET") != 0 && strcmp(j->method, "HEAD") != 0 && strcmp(j->method, "POST") != 0)
			ok = listed(head, "Access-Control-Allow-Methods", j->method, strlen(j->method), star);
		const char *at = j->headers, *name, *value;
		size_t n, m;
		while (ok && each(&at, &name, &n, &value, &m))
			if (!simple(name, n, value, m))
				ok = listed(head, "Access-Control-Allow-Headers", name, n, star && !(n == 13 && strncasecmp(name, "authorization", 13) == 0));
		if (!ok) {
			fprintf(stderr, "CORS: %s does not allow this request\n", nsurl_access(j->url));
			answer(j, 0, "the other site does not allow it", NULL, NULL, 0);
			return true;
		}
		j->asking = false;
		j->request = 0;
		return false;
	}
	if (with_cookies(j)) {
		const char *next = head, *v;
		size_t n;
		while ((v = header(next, "Set-Cookie", &n, &next)) != NULL) {
			char *one = strndup(v, n);
			if (one != NULL) urldb_set_cookie(one, j->url, me);
			free(one);
		}
	}
	size_t n = 0;
	const char *where = header(head, "Location", &n, NULL);
	bool move = where != NULL && (status == 301 || status == 302 || status == 303 || status == 307 || status == 308);
	if (j->crossed && j->mode == CORS && !allowed(j, head)) {
		fprintf(stderr, "CORS: %s does not let this page read its answer\n", nsurl_access(j->url));
		answer(j, 0, "the other site does not allow it", NULL, NULL, 0);
		return true;
	}
	if (move) {
		char *to = strndup(where, n);
		nsurl *next = NULL;
		if (to != NULL) nsurl_join(j->url, to, &next);
		free(to);
		bool leaves = next != NULL && !same_origin(me, next);
		if (next == NULL || !is_web(next) || ++j->hops > 10 || (leaves && (j->mode == SAME || (j->special && j->mode == CORS))) ||
		    (scheme_is(me, "https") && scheme_is(next, "http") && !is_local(next))) {
			if (next != NULL) nsurl_unref(next);
			answer(j, 0, "bad redirect", NULL, NULL, 0);
			return true;
		}
		if (leaves) j->crossed = true;
		if (!same_origin(j->url, next)) { /* a password is meant for one site only */
			struct text kept = { 0 };
			const char *at = j->headers, *name, *value;
			size_t a, b;
			while (each(&at, &name, &a, &value, &b))
				if (!(a == 13 && strncasecmp(name, "authorization", 13) == 0)) put(&kept, name, a), puts_(&kept, ": "), put(&kept, value, b), puts_(&kept, "\r\n");
			free(j->headers);
			j->headers = kept.p;
		}
		if (status == 303 || (status < 303 && strcmp(j->method, "POST") == 0)) {
			if (strcmp(j->method, "HEAD") != 0) free(j->method), j->method = strdup("GET");
			free(j->body);
			j->body = NULL, j->body_size = 0;
		}
		nsurl_unref(j->url);
		j->url = next;
		j->request = 0;
		return false;
	}
	if (j->crossed && j->mode == NO_CORS) answer(j, -1, "", NULL, NULL, 0);
	else answer(j, status, text, head, body, body_size);
	return true;
}

static char *read_all(int fd, size_t *size)
{
	struct text t = { 0 };
	char *part = malloc(65536);
	long n;
	while (part != NULL && (n = read(fd, part, 65536)) > 0) put(&t, part, n);
	close(fd);
	free(part);
	*size = t.n;
	return t.p;
}

static void tick(void *unused)
{
	int busy = 0;
	(void)unused;
	ticking = false;
	/* scripts run in here: they may add requests, stop some, even leave the page. So: one at a time, from the start */
again:
	for (struct job **at = &jobs; *at != NULL;) {
		struct job *j = *at;
		if (j->dead) { *at = j->next; free_job(j); continue; }
		if (j->request <= 0) { at = &j->next; continue; }
		int fd = myos_http_poll(j->request);
		if (fd == -EAGAIN) { at = &j->next; continue; }
		j->request = 0;
		size_t size = 0;
		char *all = fd >= 0 ? read_all(fd, &size) : NULL;
		*at = j->next; /* nobody else sees it while scripts run */
		j->next = NULL;
		bool done = true;
		if (all == NULL) answer(j, 0, "request lost", NULL, NULL, 0);
		else done = arrived(j, all, size);
		free(all);
		if (done) free_job(j);
		else j->next = jobs, jobs = j;
		goto again;
	}
	for (struct job *j = jobs; j != NULL; j = j->next) if (j->request > 0) busy++;
	/* the kernel does 6 at a time for the whole computer, leave some for pictures. Oldest first = the end of the list */
	while (busy < 4) {
		struct job *oldest = NULL;
		for (struct job *j = jobs; j != NULL; j = j->next) if (j->request == 0 && !j->dead) oldest = j;
		if (oldest == NULL || !ask_kernel(oldest)) break;
		if (oldest->request < 0) {
			oldest->dead = true;
			oldest->request = 0;
			answer(oldest, 0, "cannot start the request", NULL, NULL, 0);
			break;
		}
		busy++;
	}
	if (jobs != NULL && !ticking) {
		ticking = true;
		guit->misc->schedule(10, tick, NULL);
	}
}

static struct job *new_job(struct page *p, const char *method, nsurl *url, const char *headers, const void *body, size_t size, int cookies, int mode)
{
	nsurl *me = content_get_url(&p->c->base);
	struct job *j = calloc(1, sizeof(*j));
	struct text h = { 0 };
	const char *at = headers, *name, *value;
	size_t n, m;
	if (j == NULL) return NULL;
	j->page = p;
	j->method = strdup(method);
	j->url = nsurl_ref(url);
	j->cookies = cookies;
	j->mode = mode;
	j->crossed = !same_origin(me, url);
	j->special = strcmp(method, "GET") != 0 && strcmp(method, "HEAD") != 0 && strcmp(method, "POST") != 0;
	while (each(&at, &name, &n, &value, &m)) {
		if (forbidden(name, n) || memchr(value, '\n', m) != NULL || memchr(value, '\r', m) != NULL) continue;
		if (!simple(name, n, value, m)) {
			if (mode == NO_CORS) continue;
			j->special = true;
		}
		put(&h, name, n), puts_(&h, ": "), put(&h, value, m), puts_(&h, "\r\n");
	}
	j->headers = h.p;
	j->asking = j->crossed && j->special && mode == CORS;
	if (body != NULL && size > 0 && (j->body = malloc(size)) != NULL) memcpy(j->body, body, size), j->body_size = size;
	j->next = jobs;
	jobs = j;
	wake();
	return j;
}

/* fetch(method, url, headers, body, cookies, mode, function) -> number, -1 = no */
static duk_ret_t n_fetch(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	const char *method = duk_to_string(ctx, 0), *address = duk_to_string(ctx, 1), *headers = duk_to_string(ctx, 2);
	const char *mode_name = duk_to_string(ctx, 5);
	nsurl *url = NULL, *me;
	size_t size = 0;
	void *body = myos_js_bytes(ctx, 3, &size);
	int mode = strcmp(mode_name, "no-cors") == 0 ? NO_CORS : strcmp(mode_name, "same-origin") == 0 ? SAME : CORS, cookies = duk_to_int(ctx, 4);
	bool ok = p != NULL && !p->closed && strlen(method) < 16 && method[0] != 0 && nsurl_create(address, &url) == NSERROR_OK;

	for (const char *s = method; ok && *s != 0; s++) if (!isalnum((unsigned char)*s) && strchr("!#$%&'*+-.^_`|~", *s) == NULL) ok = false;
	if (strcasecmp(method, "CONNECT") == 0 || strcasecmp(method, "TRACE") == 0 || strcasecmp(method, "TRACK") == 0) ok = false;
	if (ok) {
		me = content_get_url(&p->c->base);
		ok = is_web(url) && !(mode == SAME && !same_origin(me, url)) && !(scheme_is(me, "https") && scheme_is(url, "http") && !is_local(url)) &&
			!(mode == NO_CORS && strcmp(method, "GET") != 0 && strcmp(method, "HEAD") != 0 && strcmp(method, "POST") != 0);
	}
	int id = -1;
	if (ok) {
		struct job *j = new_job(p, method, url, headers, body, size, cookies, mode);
		if (j != NULL) id = j->id = keep_call(p, ctx, 6);
	}
	if (url != NULL) nsurl_unref(url);
	duk_push_int(ctx, id);
	return 1;
}

static duk_ret_t n_abort(duk_context *ctx)
{
	int id = duk_to_int(ctx, 0);
	for (struct job *j = jobs; j != NULL; j = j->next)
		if (j->page->ctx == ctx && j->module == NULL && j->id == id) {
			j->dead = true;
			duk_get_global_string(ctx, CALLS);
			duk_push_int(ctx, id);
			duk_del_prop(ctx, -2);
		}
	return 0;
}

/* ---------- modules ---------- */

static bool name_char(char c) { return isalnum((unsigned char)c) || c == '_' || c == '$' || (c & 0x80) != 0; }

/* the address an import means. free() it */
static char *resolve(struct page *p, const char *base, const char *name)
{
	struct mapping *best = NULL;
	nsurl *b = NULL, *u = NULL;
	char *r = NULL;
	size_t n;
	for (struct mapping *m = p->map; m != NULL; m = m->next) {
		size_t k = strlen(m->from);
		if (strcmp(m->from, name) == 0) return strdup(m->to);
		if (k > 0 && m->from[k - 1] == '/' && strncmp(m->from, name, k) == 0 && (best == NULL || strlen(best->from) < k)) best = m;
	}
	if (best != NULL) {
		struct text t = { 0 };
		puts_(&t, best->to), puts_(&t, name + strlen(best->from));
		return t.p;
	}
	bool relative = name[0] == '/' || strncmp(name, "./", 2) == 0 || strncmp(name, "../", 3) == 0;
	if (!relative && strstr(name, "://") == NULL && strncmp(name, "data:", 5) != 0) return NULL;
	/* an inline module: its base is the page */
	if (nsurl_create(base, &b) != NSERROR_OK || !is_web(b)) {
		if (b != NULL) nsurl_unref(b);
		b = nsurl_ref(p->c->base_url);
	}
	if (nsurl_join(b, name, &u) == NSERROR_OK) {
		nsurl_get(u, NSURL_COMPLETE & ~NSURL_FRAGMENT, &r, &n);
		nsurl_unref(u);
	}
	nsurl_unref(b);
	return r;
}

static struct module *find_module(struct page *p, const char *url)
{
	for (struct module *m = p->modules; m != NULL; m = m->next) if (strcmp(m->url, url) == 0) return m;
	return NULL;
}

static struct module *want_module(struct page *p, const char *url)
{
	struct module *m = find_module(p, url);
	nsurl *u = NULL;
	if (m != NULL) return m;
	m = calloc(1, sizeof(*m));
	if (m == NULL) return NULL;
	m->url = strdup(url);
	m->state = FAILED;
	m->next = p->modules;
	p->modules = m;
	nsurl *me = content_get_url(&p->c->base);
	if (nsurl_create(url, &u) == NSERROR_OK && is_web(u) && !(scheme_is(me, "https") && scheme_is(u, "http") && !is_local(u))) {
		struct job *j = new_job(p, "GET", u, "", NULL, 0, 1, CORS);
		if (j != NULL) j->module = m, m->state = LOADING;
	}
	if (u != NULL) nsurl_unref(u);
	return m;
}

static void need(struct page *p, struct module *m, const char *name, size_t n)
{
	char *plain = strndup(name, n), *url = plain != NULL ? resolve(p, m->url, plain) : NULL;
	free(plain);
	if (url == NULL) return;
	char **more = realloc(m->needs, sizeof(char *) * (m->need_count + 1));
	if (more == NULL) { free(url); return; }
	m->needs = more;
	m->needs[m->need_count++] = url;
	want_module(p, url);
}

/* Finds import ... from "x", import "x" and export ... from "x" without understanding the rest of the text.
   Something that only looks like one (in a string) loads a file too many, that is all */
static void find_needs(struct page *p, struct module *m)
{
	const char *s = m->text, *end = s + m->length;
	for (const char *q = s; q + 6 < end; q++) {
		bool in = memcmp(q, "import", 6) == 0, out = !in && memcmp(q, "export", 6) == 0;
		if (!in && !out) continue;
		if ((q > s && (name_char(q[-1]) || q[-1] == '.')) || name_char(q[6])) continue;
		const char *t = q + 6, *stop = t + 60000 < end ? t + 60000 : end;
		while (t < stop && isspace((unsigned char)*t)) t++;
		if (t < stop && out && *t != '*' && *t != '{') continue;
		/* names, commas, brackets, "as" ... up to a string */
		while (t < stop && (name_char(*t) || isspace((unsigned char)*t) || *t == '{' || *t == '}' || *t == ',' || *t == '*')) t++;
		if (t >= stop || (*t != '"' && *t != '\'')) continue;
		const char *b = t;
		while (b > q && isspace((unsigned char)b[-1])) b--;
		if (!(b == q + 6 && in) && !(b - q >= 10 && memcmp(b - 4, "from", 4) == 0)) continue;
		const char *close = memchr(t + 1, *t, stop - t - 1);
		if (close == NULL || close - t > 2000) continue;
		need(p, m, t + 1, close - t - 1);
		q = close;
	}
}

static bool all_there(struct page *p, struct module *m)
{
	if (m->state == LOADING) return false;
	if (m->seen == p->seen) return true;
	m->seen = p->seen;
	for (int i = 0; i < m->need_count; i++) {
		struct module *n = find_module(p, m->needs[i]);
		if (n != NULL && !all_there(p, n)) return false;
	}
	return true;
}

static void retry_modules(void *pw);

static void run_waiting(struct page *p, struct waiting *w)
{
	duk_context *ctx = p->ctx;
	html_content *c = p->c;
	if (w->what == IMPORT) {
		if (w->root->state == FAILED) duk_push_string(ctx, "cannot load the module");
		else duk_push_null(ctx);
		duk_push_string(ctx, w->root->url);
		call_back(p, w->call, 2, false);
	} else {
		bool ok = w->root->state == READY;
		if (ok) {
			duk_push_string(ctx, w->root->url);
			ok = hook(p, "module", 1);
			duk_pop(ctx);
		}
		if (w->what == SCRIPT && w->node != NULL) myos_script_fire(c, w->node, ok ? "load" : "error");
	}
	if (w->node != NULL) dom_node_unref(w->node);
	free(w);
}

/* the first one that may run, in the order of the page */
static struct waiting *take_ready(struct page *p)
{
	for (struct waiting **at = &p->waiting; *at != NULL; at = &(*at)->next) {
		struct waiting *w = *at;
		if (!w->ready || (w->what != IMPORT && (!p->c->parse_completed || p->c->box_conversion_context != NULL))) continue;
		*at = w->next;
		return w;
	}
	return NULL;
}

static bool alive(struct page *p) { for (struct page *q = pages; q != NULL; q = q->next) if (q == p) return !p->closed; return false; }

void myos_script_run_modules(html_content *c)
{
	struct page *p = page_for(c);
	struct waiting *w;
	while (p != NULL && alive(p) && (w = take_ready(p)) != NULL) run_waiting(p, w);
	if (p != NULL && alive(p) && c->box_conversion_context != NULL)
		for (w = p->waiting; w != NULL; w = w->next) if (w->ready) { guit->misc->schedule(20, retry_modules, p); break; }
}

static void retry_modules(void *pw) { struct page *p = pw; if (alive(p)) myos_script_run_modules(p->c); }

static void check_waiting(struct page *p)
{
	html_content *c = p->c;
	bool fewer = false;
	for (struct waiting *w = p->waiting; w != NULL; w = w->next) {
		if (w->ready) continue;
		p->seen++;
		if (!all_there(p, w->root)) continue;
		w->ready = true;
		if (w->counted) c->base.active--, fewer = true;
	}
	if (fewer && !c->aborted && html_can_begin_conversion(c) && !c->conversion_begun) html_begin_conversion(c); /* runs them */
	else if (c->parse_completed) myos_script_run_modules(c);
	else { /* import() of a script while the page is still read */
		struct waiting *w;
		while (alive(p) && (w = take_ready(p)) != NULL) run_waiting(p, w);
	}
	if (fewer && alive(p) && c->conversion_begun) html_proceed_to_done(c);
}

static void module_arrived(struct page *p, struct module *m, const char *text, size_t n)
{
	m->state = FAILED;
	if (text != NULL && (m->text = malloc(n + 1)) != NULL) {
		if (n > 0) memcpy(m->text, text, n);
		m->text[n] = 0;
		m->length = n;
		m->state = READY;
		find_needs(p, m);
	}
	check_waiting(p);
}

static void wait_for(struct page *p, int what, struct module *root, dom_node *node, int call, bool counted)
{
	struct waiting *w = calloc(1, sizeof(*w)), **end = &p->waiting;
	if (w == NULL || root == NULL) { free(w); return; }
	w->what = what, w->root = root, w->call = call, w->counted = counted;
	w->node = node != NULL ? dom_node_ref(node) : NULL;
	if (counted) p->c->base.active++;
	while (*end != NULL) end = &(*end)->next;
	*end = w;
}

static void check_later(void *pw) { struct page *p = pw; if (alive(p)) check_waiting(p); }

void myos_script_module(html_content *c, dom_node *script, nsurl *url, const char *text, size_t length)
{
	struct page *p = page_for(c);
	bool counted = !c->parse_completed;
	if (p == NULL) return;
	if (url != NULL) {
		wait_for(p, SCRIPT, want_module(p, nsurl_access(url)), script, 0, counted);
	} else {
		char name[64];
		struct module *m = calloc(1, sizeof(*m));
		snprintf(name, sizeof(name), "inline-module-%d", ++p->inline_count);
		if (m == NULL) return;
		m->url = strdup(name);
		m->text = strndup(text, length);
		m->length = m->text != NULL ? strlen(m->text) : 0;
		m->state = m->text != NULL ? READY : FAILED;
		m->next = p->modules;
		p->modules = m;
		if (m->text != NULL) find_needs(p, m);
		wait_for(p, INLINE, m, script, 0, counted);
	}
	guit->misc->schedule(1, check_later, p); /* it may be there already */
}

void myos_script_import_map(html_content *c, const char *text, size_t length)
{
	struct page *p = page_for(c);
	if (p == NULL) return;
	duk_push_lstring(p->ctx, text, length);
	hook(p, "importMap", 1);
	duk_pop(p->ctx);
}

static duk_ret_t n_map(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	struct mapping *m = calloc(1, sizeof(*m));
	const char *to = duk_to_string(ctx, 1);
	nsurl *u = NULL;
	if (p == NULL || m == NULL) { free(m); return 0; }
	m->from = strdup(duk_to_string(ctx, 0));
	m->to = strdup(nsurl_join(p->c->base_url, to, &u) == NSERROR_OK ? nsurl_access(u) : to);
	if (u != NULL) nsurl_unref(u);
	m->next = p->map;
	p->map = m;
	return 0;
}

/* import(number of the script, name, function(error, url)) */
static duk_ret_t n_module(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	int from = duk_to_int(ctx, 0);
	if (p == NULL || p->closed) return 0;
	char *url = resolve(p, from >= 0 && from < p->script_count ? p->scripts[from] : "", duk_to_string(ctx, 1));
	int call = keep_call(p, ctx, 2);
	struct module *m = url != NULL ? want_module(p, url) : NULL;
	free(url);
	if (m == NULL) { /* a name without an address */
		static struct module nowhere = { .url = "", .state = FAILED };
		m = &nowhere;
	}
	wait_for(p, IMPORT, m, NULL, call, false);
	guit->misc->schedule(1, check_later, p);
	return 0;
}

/* load(url) -> promise of the module */
static duk_ret_t n_load(duk_context *ctx) { myos_js_import(ctx, duk_to_string(ctx, 0)); return 1; }

static int script_number(struct page *p, const char *url)
{
	for (int i = 0; i < p->script_count; i++) if (strcmp(p->scripts[i], url) == 0) return i;
	char **more = realloc(p->scripts, sizeof(char *) * (p->script_count + 1));
	if (more == NULL) return -1;
	p->scripts = more;
	p->scripts[p->script_count] = strdup(url);
	return p->script_count++;
}

char *myos_script_rewrite(duk_context *ctx, const char *text, size_t length, const char *url, size_t *out)
{
	struct page *p = page_of(ctx);
	struct text t = { 0 };
	const char *from = text, *end = text + length;
	if (p == NULL) return NULL;
	for (const char *q = text; q + 7 < end; q++) {
		q = memchr(q, 'i', end - q - 7);
		if (q == NULL) break;
		if (memcmp(q, "import", 6) != 0 || (q > text && (name_char(q[-1]) || q[-1] == '.'))) continue;
		const char *s = q + 6;
		while (s < end && isspace((unsigned char)*s)) s++;
		if (s >= end || *s != '(') continue;
		const char *close = s; /* a method that is called import: import(e) { */
		int depth = 0;
		do {
			depth += *close == '(' ? 1 : *close == ')' ? -1 : 0;
			close++;
		} while (depth > 0 && close < end && close - s < 300);
		while (depth == 0 && close < end && isspace((unsigned char)*close)) close++;
		if (depth == 0 && close < end && *close == '{') continue;
		char call[48];
		snprintf(call, sizeof(call), "$$import(%d,", script_number(p, url));
		put(&t, from, q - from), puts_(&t, call);
		from = s + 1;
		q = s;
	}
	if (t.p == NULL) return NULL;
	put(&t, from, end - from);
	*out = t.n;
	return t.p;
}

static char *module_resolve(duk_context *ctx, const char *base, const char *name)
{
	struct page *p = page_of(ctx);
	if (p == NULL) return NULL;
	if (strcmp(base, name) == 0) return strdup(name); /* N.load() */
	return resolve(p, base, name);
}

static char *module_load(duk_context *ctx, const char *url, size_t *length)
{
	struct page *p = page_of(ctx);
	struct module *m = p != NULL ? find_module(p, url) : NULL;
	if (m == NULL || m->state != READY) return NULL;
	char *changed = myos_script_rewrite(ctx, m->text, m->length, m->url, length);
	if (changed != NULL) return changed;
	*length = m->length;
	changed = malloc(m->length + 1);
	if (changed != NULL) memcpy(changed, m->text, m->length + 1);
	return changed;
}

/* ---------- the page ---------- */

static dom_node *node_at(duk_context *ctx, duk_idx_t idx) /* NULL = not a node; not referenced */
{
	node_private_t *n = myos_js_private(ctx, idx, PROTO_NAME(NODE));
	return n != NULL ? n->node : NULL;
}

static bool is_element(dom_node *n) { dom_node_type t = 0; return n != NULL && dom_node_get_node_type(n, &t) == DOM_NO_ERR && t == DOM_ELEMENT_NODE; }

/* select(root, text, all) -> array; undefined = bad selector */
static duk_ret_t n_select(duk_context *ctx)
{
	dom_node *root = node_at(ctx, 0), *n = NULL, *next;
	duk_size_t length;
	const char *text = duk_to_lstring(ctx, 1, &length);
	bool all = duk_to_boolean(ctx, 2);
	const struct myos_selector *s = root != NULL ? myos_selector(text, length) : NULL;
	int count = 0;
	if (s == NULL) return 0;
	duk_push_array(ctx);
	dom_node_get_first_child(root, &n);
	while (n != NULL) {
		if (is_element(n) && myos_selector_matches(s, n, root)) {
			dukky_push_node(ctx, n);
			duk_put_prop_index(ctx, -2, count++);
			if (!all) { dom_node_unref(n); break; }
		}
		next = NULL;
		dom_node_get_first_child(n, &next);
		while (next == NULL) {
			dom_node_get_next_sibling(n, &next);
			if (next != NULL) break;
			dom_node *up = NULL;
			dom_node_get_parent_node(n, &up);
			dom_node_unref(n);
			n = up;
			if (n == NULL || n == root) break;
		}
		if (n != NULL) dom_node_unref(n);
		n = next;
	}
	return 1;
}

static duk_ret_t n_matches(duk_context *ctx)
{
	dom_node *n = node_at(ctx, 0);
	duk_size_t length;
	const char *text = duk_to_lstring(ctx, 1, &length);
	const struct myos_selector *s = is_element(n) ? myos_selector(text, length) : NULL;
	if (s == NULL) return 0;
	duk_push_boolean(ctx, myos_selector_matches(s, n, n));
	return 1;
}

static duk_ret_t n_attributes(duk_context *ctx)
{
	dom_node *n = node_at(ctx, 0);
	dom_namednodemap *map = NULL;
	dom_ulong count = 0;
	duk_push_array(ctx);
	if (!is_element(n) || dom_node_get_attributes(n, &map) != DOM_NO_ERR || map == NULL) return 1;
	dom_namednodemap_get_length(map, &count);
	for (dom_ulong i = 0; i < count; i++) {
		dom_attr *a = NULL;
		dom_string *name = NULL, *value = NULL;
		if (dom_namednodemap_item(map, i, (void *)&a) != DOM_NO_ERR || a == NULL) continue;
		dom_attr_get_name(a, &name);
		dom_attr_get_value(a, &value);
		duk_push_array(ctx);
		duk_push_lstring(ctx, name != NULL ? dom_string_data(name) : "", name != NULL ? dom_string_byte_length(name) : 0);
		duk_put_prop_index(ctx, -2, 0);
		duk_push_lstring(ctx, value != NULL ? dom_string_data(value) : "", value != NULL ? dom_string_byte_length(value) : 0);
		duk_put_prop_index(ctx, -2, 1);
		duk_put_prop_index(ctx, -2, i);
		if (name != NULL) dom_string_unref(name);
		if (value != NULL) dom_string_unref(value);
		dom_node_unref(a);
	}
	dom_namednodemap_unref(map);
	return 1;
}

static struct box *box_at(struct page *p, dom_node *n)
{
	return p != NULL && p->c->layout != NULL && is_element(n) && !p->c->relayout_running ? box_for_node(n) : NULL;
}

/* rect(element) -> [x, y, width, height, inner width, inner height, content width, content height]; undefined = not shown */
static duk_ret_t n_rect(duk_context *ctx)
{
	struct box *box = box_at(page_of(ctx), node_at(ctx, 0)), *b;
	int x0 = 0, y0 = 0, x1 = 0, y1 = 0;
	bool any = false;
	if (box == NULL) return 0;
	for (b = box; b != NULL; b = b == box->inline_end ? NULL : b->next) {
		int x, y;
		box_coords(b, &x, &y);
		int l = x - b->border[LEFT].width, t = y - b->border[TOP].width;
		int w = b->width == UNKNOWN_WIDTH || b->width == AUTO ? 0 : b->width;
		int h = b->height == AUTO ? 0 : b->height;
		int r = x + b->padding[LEFT] + w + b->padding[RIGHT] + b->border[RIGHT].width, e = y + b->padding[TOP] + h + b->padding[BOTTOM] + b->border[BOTTOM].width;
		if (!any || l < x0) x0 = l;
		if (!any || t < y0) y0 = t;
		if (!any || r > x1) x1 = r;
		if (!any || e > y1) y1 = e;
		any = true;
		if (box->inline_end == NULL) break;
	}
	int inner_w = x1 - x0 - box->border[LEFT].width - box->border[RIGHT].width, inner_h = y1 - y0 - box->border[TOP].width - box->border[BOTTOM].width;
	int v[8] = { x0, y0, x1 - x0, y1 - y0, inner_w, inner_h, box->descendant_x1 > inner_w ? box->descendant_x1 : inner_w, box->descendant_y1 > inner_h ? box->descendant_y1 : inner_h };
	duk_push_array(ctx);
	for (int i = 0; i < 8; i++) duk_push_int(ctx, v[i]), duk_put_prop_index(ctx, -2, i);
	return 1;
}

static void push_color(duk_context *ctx, css_color c)
{
	unsigned a = c >> 24;
	if (a == 255) duk_push_sprintf(ctx, "rgb(%u, %u, %u)", c >> 16 & 255, c >> 8 & 255, c & 255);
	else duk_push_sprintf(ctx, "rgba(%u, %u, %u, %.3g)", c >> 16 & 255, c >> 8 & 255, c & 255, a / 255.0);
}

static const char *word_of(const char *const *list, unsigned value, unsigned count) { return value < count && list[value] != NULL ? list[value] : ""; }
#define WORD(list, value) word_of(list, value, sizeof(list) / sizeof(list[0]))

/* style(element, name) -> text, undefined = we cannot say */
static duk_ret_t n_style(duk_context *ctx)
{
	static const char *const display[] = { [CSS_DISPLAY_INLINE] = "inline", [CSS_DISPLAY_BLOCK] = "block", [CSS_DISPLAY_LIST_ITEM] = "list-item",
		[CSS_DISPLAY_RUN_IN] = "run-in", [CSS_DISPLAY_INLINE_BLOCK] = "inline-block", [CSS_DISPLAY_TABLE] = "table", [CSS_DISPLAY_INLINE_TABLE] = "inline-table",
		[CSS_DISPLAY_TABLE_ROW_GROUP] = "table-row-group", [CSS_DISPLAY_TABLE_HEADER_GROUP] = "table-header-group", [CSS_DISPLAY_TABLE_FOOTER_GROUP] = "table-footer-group",
		[CSS_DISPLAY_TABLE_ROW] = "table-row", [CSS_DISPLAY_TABLE_CELL] = "table-cell", [CSS_DISPLAY_TABLE_CAPTION] = "table-caption", [CSS_DISPLAY_NONE] = "none",
		[CSS_DISPLAY_FLEX] = "flex", [CSS_DISPLAY_INLINE_FLEX] = "inline-flex", [CSS_DISPLAY_GRID] = "grid", [CSS_DISPLAY_INLINE_GRID] = "inline-grid" };
	static const char *const position[] = { [CSS_POSITION_STATIC] = "static", [CSS_POSITION_RELATIVE] = "relative", [CSS_POSITION_ABSOLUTE] = "absolute", [CSS_POSITION_FIXED] = "fixed" };
	static const char *const visibility[] = { [CSS_VISIBILITY_VISIBLE] = "visible", [CSS_VISIBILITY_HIDDEN] = "hidden", [CSS_VISIBILITY_COLLAPSE] = "collapse" };
	static const char *const overflow[] = { [CSS_OVERFLOW_VISIBLE] = "visible", [CSS_OVERFLOW_HIDDEN] = "hidden", [CSS_OVERFLOW_SCROLL] = "scroll", [CSS_OVERFLOW_AUTO] = "auto" };
	static const char *const align[] = { [CSS_TEXT_ALIGN_LEFT] = "left", [CSS_TEXT_ALIGN_RIGHT] = "right", [CSS_TEXT_ALIGN_CENTER] = "center", [CSS_TEXT_ALIGN_JUSTIFY] = "justify", [CSS_TEXT_ALIGN_DEFAULT] = "start" };
	static const char *const flow[] = { [CSS_FLOAT_LEFT] = "left", [CSS_FLOAT_RIGHT] = "right", [CSS_FLOAT_NONE] = "none" };
	static const char *const direction[] = { [CSS_FLEX_DIRECTION_ROW] = "row", [CSS_FLEX_DIRECTION_ROW_REVERSE] = "row-reverse", [CSS_FLEX_DIRECTION_COLUMN] = "column", [CSS_FLEX_DIRECTION_COLUMN_REVERSE] = "column-reverse" };
	static const char *const space[] = { [CSS_WHITE_SPACE_NORMAL] = "normal", [CSS_WHITE_SPACE_PRE] = "pre", [CSS_WHITE_SPACE_NOWRAP] = "nowrap", [CSS_WHITE_SPACE_PRE_WRAP] = "pre-wrap", [CSS_WHITE_SPACE_PRE_LINE] = "pre-line" };
	static const char *const sides[] = { "top", "right", "bottom", "left" };
	struct page *p = page_of(ctx);
	dom_node *n = node_at(ctx, 0);
	const char *name = duk_to_string(ctx, 1);
	if (p == NULL || !is_element(n)) return 0;
	struct box *box = box_at(p, n);
	if (box == NULL || box->style == NULL) {
		const char *v = strcmp(name, "display") == 0 ? (p->c->layout != NULL ? "none" : "block") : strcmp(name, "position") == 0 ? "static" : strcmp(name, "visibility") == 0 ? "visible" :
			strcmp(name, "opacity") == 0 ? "1" : strcmp(name, "direction") == 0 ? "ltr" : NULL;
		if (v == NULL) return 0;
		duk_push_string(ctx, v);
		return 1;
	}
	const css_computed_style *s = box->style;
	css_color c = 0;
	css_fixed f = 0;
	css_unit u = CSS_UNIT_PX;
	if (strcmp(name, "display") == 0) duk_push_string(ctx, WORD(display, css_computed_display(s, false)));
	else if (strcmp(name, "position") == 0) duk_push_string(ctx, WORD(position, css_computed_position(s)));
	else if (strcmp(name, "visibility") == 0) duk_push_string(ctx, WORD(visibility, css_computed_visibility(s)));
	else if (strcmp(name, "overflow") == 0 || strcmp(name, "overflow-x") == 0) duk_push_string(ctx, WORD(overflow, css_computed_overflow_x(s)));
	else if (strcmp(name, "overflow-y") == 0) duk_push_string(ctx, WORD(overflow, css_computed_overflow_y(s)));
	else if (strcmp(name, "text-align") == 0) duk_push_string(ctx, WORD(align, css_computed_text_align(s)));
	else if (strcmp(name, "float") == 0) duk_push_string(ctx, WORD(flow, css_computed_float(s)));
	else if (strcmp(name, "flex-direction") == 0) duk_push_string(ctx, WORD(direction, css_computed_flex_direction(s)));
	else if (strcmp(name, "white-space") == 0) duk_push_string(ctx, WORD(space, css_computed_white_space(s)));
	else if (strcmp(name, "direction") == 0) duk_push_string(ctx, css_computed_direction(s) == CSS_DIRECTION_RTL ? "rtl" : "ltr");
	else if (strcmp(name, "box-sizing") == 0) duk_push_string(ctx, css_computed_box_sizing(s) == CSS_BOX_SIZING_BORDER_BOX ? "border-box" : "content-box");
	else if (strcmp(name, "opacity") == 0) duk_push_sprintf(ctx, "%.3g", css_computed_opacity(s, &f) == CSS_OPACITY_SET ? FIXTOFLT(f) : 1.0);
	else if (strcmp(name, "color") == 0) css_computed_color(s, &c), push_color(ctx, c);
	else if (strcmp(name, "background-color") == 0) push_color(ctx, css_computed_background_color(s, &c) == CSS_BACKGROUND_COLOR_COLOR ? c : 0);
	else if (strcmp(name, "font-size") == 0) css_computed_font_size(s, &f, &u), duk_push_sprintf(ctx, "%.4gpx", FIXTOFLT(css_unit_len2css_px(s, &p->c->unit_len_ctx, f, u)));
	else if (strcmp(name, "line-height") == 0) {
		uint8_t t = css_computed_line_height(s, &f, &u);
		if (t == CSS_LINE_HEIGHT_NORMAL) duk_push_string(ctx, "normal");
		else if (t == CSS_LINE_HEIGHT_NUMBER) {
			css_fixed size = 0;
			css_unit su = CSS_UNIT_PX;
			css_computed_font_size(s, &size, &su);
			duk_push_sprintf(ctx, "%.4gpx", FIXTOFLT(FMUL(f, css_unit_len2css_px(s, &p->c->unit_len_ctx, size, su))));
		} else duk_push_sprintf(ctx, "%.4gpx", FIXTOFLT(css_unit_len2css_px(s, &p->c->unit_len_ctx, f, u)));
	} else if (strcmp(name, "font-weight") == 0) {
		uint8_t w = css_computed_font_weight(s);
		duk_push_string(ctx, w == CSS_FONT_WEIGHT_BOLD || w == CSS_FONT_WEIGHT_700 ? "700" : w == CSS_FONT_WEIGHT_500 ? "500" : w == CSS_FONT_WEIGHT_600 ? "600" : w == CSS_FONT_WEIGHT_800 ? "800" : w == CSS_FONT_WEIGHT_900 ? "900" : w == CSS_FONT_WEIGHT_300 ? "300" : "400");
	} else if (strcmp(name, "font-family") == 0) {
		lwc_string **names = NULL;
		uint8_t g = css_computed_font_family(s, &names);
		struct text t = { 0 };
		for (; names != NULL && *names != NULL; names++) { if (t.n > 0) puts_(&t, ", "); puts_(&t, "\""), put(&t, lwc_string_data(*names), lwc_string_length(*names)), puts_(&t, "\""); }
		if (t.n > 0) puts_(&t, ", ");
		puts_(&t, g == CSS_FONT_FAMILY_SERIF ? "serif" : g == CSS_FONT_FAMILY_MONOSPACE ? "monospace" : "sans-serif");
		duk_push_lstring(ctx, t.p, t.n);
		free(t.p);
	} else if (strcmp(name, "z-index") == 0) {
		int32_t z = 0;
		if (css_computed_z_index(s, &z) == CSS_Z_INDEX_SET) duk_push_sprintf(ctx, "%d", (int)FIXTOINT(z));
		else duk_push_string(ctx, "auto");
	} else if (strcmp(name, "width") == 0 || strcmp(name, "height") == 0) {
		int v = name[0] == 'w' ? box->width : box->height;
		if (css_computed_box_sizing(s) == CSS_BOX_SIZING_BORDER_BOX)
			v += name[0] == 'w' ? box->padding[LEFT] + box->padding[RIGHT] + box->border[LEFT].width + box->border[RIGHT].width :
				box->padding[TOP] + box->padding[BOTTOM] + box->border[TOP].width + box->border[BOTTOM].width;
		if (box->type == BOX_INLINE || v < 0 || v == UNKNOWN_WIDTH) duk_push_string(ctx, "auto");
		else duk_push_sprintf(ctx, "%dpx", v);
	} else {
		for (int i = 0; i < 4; i++) {
			size_t k = strlen(sides[i]);
			if (strncmp(name, "margin-", 7) == 0 && strcmp(name + 7, sides[i]) == 0) { duk_push_sprintf(ctx, "%dpx", box->margin[i] == AUTO ? 0 : box->margin[i]); return 1; }
			if (strncmp(name, "padding-", 8) == 0 && strcmp(name + 8, sides[i]) == 0) { duk_push_sprintf(ctx, "%dpx", box->padding[i]); return 1; }
			if (strncmp(name, "border-", 7) == 0 && strncmp(name + 7, sides[i], k) == 0 && strcmp(name + 7 + k, "-width") == 0) { duk_push_sprintf(ctx, "%dpx", box->border[i].width); return 1; }
			if (strcmp(name, sides[i]) == 0) {
				uint8_t (*get[4])(const css_computed_style *, css_fixed *, css_unit *) = { css_computed_top, css_computed_right, css_computed_bottom, css_computed_left };
				if (get[i](s, &f, &u) == CSS_TOP_SET && u != CSS_UNIT_PCT) duk_push_sprintf(ctx, "%.4gpx", FIXTOFLT(css_unit_len2css_px(s, &p->c->unit_len_ctx, f, u)));
				else duk_push_string(ctx, "auto");
				return 1;
			}
		}
		return 0;
	}
	return 1;
}

static duk_ret_t n_variable(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	duk_size_t n;
	const char *name = duk_to_lstring(ctx, 1, &n);
	for (size_t i = 0; i < n; i++) if (!name_char(name[i]) && name[i] != '-') n = 0;
	if (p == NULL || n < 3) { duk_push_string(ctx, ""); return 1; }
	char *v = myos_page_variable(p->c, name, n), *from = v;
	size_t k = v != NULL ? strlen(v) : 0;
	while (k > 0 && isspace((unsigned char)*from)) from++, k--;
	while (k > 0 && isspace((unsigned char)from[k - 1])) k--;
	duk_push_lstring(ctx, from, k);
	free(v);
	return 1;
}

static duk_ret_t n_media(duk_context *ctx) { duk_size_t n; const char *s = duk_to_lstring(ctx, 0, &n); duk_push_boolean(ctx, myos_css_media(s, n)); return 1; }
static duk_ret_t n_supports(duk_context *ctx) { duk_size_t n; const char *s = duk_to_lstring(ctx, 0, &n); duk_push_boolean(ctx, myos_css_supports(s, n)); return 1; }

static duk_ret_t pair(duk_context *ctx, int a, int b)
{
	duk_push_array(ctx);
	duk_push_int(ctx, a), duk_put_prop_index(ctx, -2, 0);
	duk_push_int(ctx, b), duk_put_prop_index(ctx, -2, 1);
	return 1;
}

static duk_ret_t n_viewport(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	int w = 1024, h = 768;
	if (p != NULL && !p->closed) browser_window_get_dimensions(p->bw, &w, &h);
	return pair(ctx, w, h);
}

static bool on_screen(struct page *p) { return p != NULL && !p->closed && p->c->bw != NULL && p->c->bw->window != NULL && p->c->bw->current_content != NULL && hlcache_handle_get_content(p->c->bw->current_content) == &p->c->base; }

static duk_ret_t n_scrolled(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	int x = 0, y = 0;
	if (on_screen(p)) guit->window->get_scroll(p->c->bw->window, &x, &y);
	return pair(ctx, x, y);
}

static duk_ret_t n_scroll(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	union content_msg_data d;
	if (!on_screen(p)) return 0;
	memset(&d, 0, sizeof(d));
	d.scroll.area = false;
	d.scroll.x0 = duk_to_int(ctx, 0);
	d.scroll.y0 = duk_to_int(ctx, 1);
	if (d.scroll.x0 < 0) d.scroll.x0 = 0;
	if (d.scroll.y0 < 0) d.scroll.y0 = 0;
	content_broadcast(&p->c->base, CONTENT_MSG_SCROLL, &d);
	return 0;
}

static struct form *form_of(html_content *c, dom_node *n)
{
	for (struct form *f = c->forms; f != NULL; f = f->prev) if (f->node == n) return f;
	return NULL;
}

static duk_ret_t n_submit(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	struct form *f = p != NULL && !p->closed && p->c->bw != NULL ? form_of(p->c, node_at(ctx, 0)) : NULL;
	if (f != NULL) form_submit(content_get_url(&p->c->base), p->c->bw, f, NULL);
	duk_push_boolean(ctx, f != NULL);
	return 1;
}

static duk_ret_t n_focus(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->closed || p->c->bw == NULL) return 0;
	dom_node *n = node_at(ctx, 0);
	if (n == NULL) {
		union html_focus_owner o = { .self = true };
		html_set_focus(p->c, HTML_FOCUS_SELF, o, true, 0, 0, 0, NULL);
		return 0;
	}
	struct box *box = box_at(p, n);
	struct form_control *g = box != NULL ? box->gadget : NULL;
	if (g != NULL && (g->type == GADGET_TEXTBOX || g->type == GADGET_PASSWORD || g->type == GADGET_TEXTAREA) && g->data.text.ta != NULL && p->c->had_initial_layout)
		textarea_set_caret(g->data.text.ta, g->value != NULL ? (int)utf8_bounded_length(g->value, strlen(g->value)) : 0);
	return 0;
}

/* join(base, address) -> text, undefined = not an address */
static duk_ret_t n_join(duk_context *ctx)
{
	nsurl *b = NULL, *u = NULL;
	if (nsurl_create(duk_to_string(ctx, 0), &b) != NSERROR_OK) return 0;
	bool ok = nsurl_join(b, duk_to_string(ctx, 1), &u) == NSERROR_OK && u != NULL;
	if (ok) duk_push_string(ctx, nsurl_access(u)), nsurl_unref(u);
	nsurl_unref(b);
	return ok;
}

static duk_ret_t n_base(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL) return 0;
	/* <base href> wins; else pushState() moves the base too */
	duk_push_string(ctx, nsurl_access(p->shown != NULL && nsurl_compare(p->c->base_url, content_get_url(&p->c->base), NSURL_COMPLETE) ? p->shown : p->c->base_url));
	return 1;
}

static duk_ret_t n_url(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL) return 0;
	nsurl *u = content_get_url(&p->c->base), *asked = p->bw->loading_parameters.url;
	duk_push_string(ctx, nsurl_access(asked != NULL && nsurl_compare(asked, u, NSURL_COMPLETE & ~NSURL_FRAGMENT) ? asked : u));
	return 1;
}

/* may this page send the user there? Files of the computer and our own pages are not for the web */
static nsurl *target(struct page *p, const char *text)
{
	nsurl *u = NULL, *me = content_get_url(&p->c->base);
	if (nsurl_create(text, &u) != NSERROR_OK) return NULL;
	if (!is_web(u) && is_web(me)) { nsurl_unref(u); return NULL; }
	return u;
}

static duk_ret_t n_go(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	bool replace = duk_to_boolean(ctx, 1);
	nsurl *u = p != NULL && !p->closed ? target(p, duk_to_string(ctx, 0)) : NULL;
	if (u == NULL) return 0;
	browser_window_navigate(p->bw, u, content_get_url(&p->c->base), replace ? BW_NAVIGATE_NONE : BW_NAVIGATE_HISTORY, NULL, NULL, NULL);
	nsurl_unref(u);
	return 0;
}

/* a form that a script made: post(url, "a=1&b=2") */
static duk_ret_t n_post(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	nsurl *u = p != NULL && !p->closed ? target(p, duk_to_string(ctx, 0)) : NULL;
	if (u == NULL) return 0;
	browser_window_navigate(p->bw, u, content_get_url(&p->c->base), BW_NAVIGATE_HISTORY, duk_to_string(ctx, 1), NULL, NULL);
	nsurl_unref(u);
	return 0;
}

static duk_ret_t n_reload(duk_context *ctx) { struct page *p = page_of(ctx); if (p != NULL && !p->closed) browser_window_reload(p->bw, false); return 0; }

static duk_ret_t n_history(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	int by = duk_to_int(ctx, 0);
	if (p == NULL || p->closed) return 0;
	if (by < 0 && browser_window_history_back_available(p->bw)) browser_window_history_back(p->bw, false);
	else if (by > 0 && browser_window_history_forward_available(p->bw)) browser_window_history_forward(p->bw, false);
	return 0;
}

/* pushState(): the address bar. Only addresses of the same site, whatever the script says */
static duk_ret_t n_shown(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	nsurl *u = NULL;
	bool ok = p != NULL && !p->closed && nsurl_create(duk_to_string(ctx, 0), &u) == NSERROR_OK && same_origin(u, content_get_url(&p->c->base)) && is_web(u);
	if (ok) {
		if (p->shown != NULL) nsurl_unref(p->shown);
		p->shown = nsurl_ref(u);
		if (on_screen(p)) guit->window->set_url(p->c->bw->window, u);
	}
	if (u != NULL) nsurl_unref(u);
	duk_push_boolean(ctx, ok);
	return 1;
}

static duk_ret_t n_title(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->closed) return 0;
	const char *t = duk_to_string(ctx, 0);
	content__set_title(&p->c->base, t);
	if (on_screen(p)) guit->window->set_title(p->c->bw->window, t);
	return 0;
}

/* a <link> changed: load the sheet if that did not happen yet */
static duk_ret_t n_link(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	dom_node *n = node_at(ctx, 0);
	if (p == NULL || p->closed || !is_element(n)) return 0;
	for (unsigned int i = 0; i < p->c->stylesheet_count; i++) if (p->c->stylesheets[i].node == n) return 0;
	html_css_process_link(p->c, n);
	return 0;
}

static duk_ret_t n_script(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->current == NULL) duk_push_null(ctx);
	else dukky_push_node(ctx, p->current);
	return 1;
}

static duk_ret_t n_comment(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	duk_size_t n;
	const char *s = duk_to_lstring(ctx, 0, &n);
	dom_string *text = NULL;
	dom_comment *node = NULL;
	if (p == NULL || dom_string_create((const uint8_t *)s, n, &text) != DOM_NO_ERR) return 0;
	dom_exception e = dom_document_create_comment(p->c->document, text, &node);
	dom_string_unref(text);
	if (e != DOM_NO_ERR || node == NULL) return 0;
	dukky_push_node(ctx, (dom_node *)node);
	dom_node_unref(node);
	return 1;
}

/* hold(event): the listeners shall see this very object. drop(event): it was for something outside of the page */
static duk_ret_t event_map(duk_context *ctx, bool hold)
{
	event_private_t *e = myos_js_private(ctx, 0, PROTO_NAME(EVENT));
	if (e == NULL) return 0;
	duk_get_global_string(ctx, MAGIC(EVENT_MAP));
	duk_push_pointer(ctx, e->evt);
	if (hold) duk_dup(ctx, 0), duk_put_prop(ctx, -3);
	else duk_del_prop(ctx, -2);
	return 0;
}
static duk_ret_t n_hold(duk_context *ctx) { return event_map(ctx, true); }
static duk_ret_t n_drop(duk_context *ctx) { return event_map(ctx, false); }

/* ---------- not about the page ---------- */

static duk_ret_t n_now(duk_context *ctx) { uint64_t t = 0; nsu_getmonotonic_ms(&t); duk_push_number(ctx, (double)t); return 1; }

/* for whoever works on this: with ~/netsurf.log (see main_myos.c), ~/netsurf.js runs in every page 10 seconds after it is loaded */
static duk_ret_t n_debug(duk_context *ctx)
{
	const char *home = getenv("HOME");
	char path[256], part[4096];
	struct stat st;
	struct text t = { 0 };
	size_t n;
	snprintf(path, sizeof(path), "%s/netsurf.log", home != NULL ? home : "");
	if (stat(path, &st) != 0) return 0;
	snprintf(path, sizeof(path), "%s/netsurf.js", home != NULL ? home : "");
	FILE *f = fopen(path, "rb");
	if (f == NULL) return 0;
	while ((n = fread(part, 1, sizeof(part), f)) > 0) put(&t, part, n);
	fclose(f);
	duk_push_lstring(ctx, t.p, t.n);
	free(t.p);
	return 1;
}

static duk_ret_t n_random(duk_context *ctx)
{
	unsigned n = duk_to_uint(ctx, 0);
	if (n > 65536) n = 65536;
	void *b = duk_push_buffer(ctx, n, false);
	if (b == NULL || (n > 0 && myos_random(b, n) != 0)) return duk_error(ctx, DUK_ERR_ERROR, "no random numbers");
	return 1;
}

/* video(what, element or number, ...): <video> and <audio>, see video_myos.c and modern.js. Numbers come from us only,
   and the kernel checks that they belong to this program */
static duk_ret_t n_video(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	int what = duk_to_int(ctx, 0), id;
	long v[10];

	if (p == NULL || p->closed)
		return 0;
	if (what == MYOS_MEDIA_URL || what == MYOS_MEDIA_LIVE) { /* element, address -> number */
		dom_node *n = node_at(ctx, 1);
		if (n == NULL)
			return 0;
		myos_video_attach(p->c, n, 0);
		if (what == MYOS_MEDIA_URL) {
			duk_size_t length;
			const char *url = duk_to_lstring(ctx, 2, &length);
			char head[2100];
			int m = snprintf(head, sizeof(head), "Referer: %.2000s\r\n", nsurl_access(content_get_url(&p->c->base)));
			char *hash = strchr(head, '#');
			if (hash != NULL) m = snprintf(hash, 3, "\r\n") + (int)(hash - head);
			if (strncmp(nsurl_access(content_get_url(&p->c->base)), "http", 4) != 0 || m >= (int)sizeof(head)) m = 0;
			v[0] = (long)url, v[1] = (long)length, v[2] = (long)head, v[3] = m;
			id = (int)myos_media(what, 0, (long)v, 0, 0);
		} else {
			id = (int)myos_media(what, 0, 0, 0, 0);
		}
		if (id > 0)
			myos_video_attach(p->c, n, id);
		duk_push_int(ctx, id);
		return 1;
	}
	if (what == MYOS_MEDIA_CLOSE) {
		dom_node *n = node_at(ctx, 1);
		if (n != NULL)
			myos_video_attach(p->c, n, 0);
		return 0;
	}
	id = duk_to_int(ctx, 1);
	switch (what) {
	case MYOS_MEDIA_STATUS:
		if (myos_media(what, id, (long)v, 0, 0) != 0)
			return 0;
		duk_push_array(ctx);
		for (int i = 0; i < 9; i++) duk_push_number(ctx, (double)v[i]), duk_put_prop_index(ctx, -2, i);
		return 1;
	case MYOS_MEDIA_APPEND: { /* number, feed, bytes, offset, from, to */
		duk_size_t n = 0;
		void *data = myos_js_bytes(ctx, 3, &n);
		if (data == NULL && n > 0)
			return 0;
		v[0] = duk_to_int(ctx, 2), v[1] = (long)data, v[2] = (long)n;
		for (int i = 0; i < 3; i++) {
			double d = (duk_is_number(ctx, 4 + i) ? duk_require_number(ctx, 4 + i) : 0);
			v[3 + i] = d >= 9e18 || d != d ? 0x7fffffffffffffffL : d <= -9e18 ? -0x7fffffffffffffffL : (long)d;
		}
		duk_push_int(ctx, n == 0 ? 0 : (int)myos_media(what, id, (long)v, 0, 0));
		return 1;
	}
	case MYOS_MEDIA_BUFFERED: { /* number, lane -> from, to, from, to ... */
		long r[128];
		int n = (int)myos_media(what, id, duk_to_int(ctx, 2), (long)r, 64);
		duk_push_array(ctx);
		for (int i = 0; i < n * 2; i++) duk_push_number(ctx, (double)r[i]), duk_put_prop_index(ctx, -2, i);
		return 1;
	}
	case MYOS_MEDIA_WHY: {
		char why[200];
		long n = myos_media(what, id, (long)why, sizeof(why), 0);
		duk_push_lstring(ctx, why, n > 0 ? (duk_size_t)n : 0);
		return 1;
	}
	case MYOS_MEDIA_REMOVE:
	case MYOS_MEDIA_PLAY: case MYOS_MEDIA_SEEK: case MYOS_MEDIA_VOLUME: case MYOS_MEDIA_FULL: case MYOS_MEDIA_LENGTH: {
		for (int i = 0; i < 3; i++) {
			double d = (duk_is_number(ctx, 2 + i) ? duk_require_number(ctx, 2 + i) : 0);
			v[i] = d != d ? 0 : d >= 9e18 ? 0x7fffffffffffffffL : d <= -9e18 ? -0x7fffffffffffffffL : (long)d;
		}
		myos_media(what, id, v[0], v[1], v[2]);
		return 0;
	}
	}
	return 0;
}

static duk_ret_t n_encode(duk_context *ctx)
{
	duk_size_t n;
	const char *s = duk_to_lstring(ctx, 0, &n);
	void *b = duk_push_buffer(ctx, n, false);
	if (b != NULL && n > 0) memcpy(b, s, n);
	return 1;
}

static duk_ret_t n_decode(duk_context *ctx)
{
	size_t n;
	char *b = myos_js_bytes(ctx, 0, &n);
	size_t from = duk_to_uint(ctx, 1), size = duk_to_uint(ctx, 2);
	if (b == NULL || from > n || size > n - from) size = 0, b = "", from = 0;
	duk_push_lstring(ctx, b + from, size);
	return 1;
}

static bool storage_file(struct page *p, char *out, size_t room)
{
	const char *home = getenv("HOME");
	nsurl *me = content_get_url(&p->c->base);
	char *origin = is_web(me) ? origin_of(me) : NULL;
	if (origin == NULL || home == NULL || strlen(origin) > 200) { free(origin); return false; }
	snprintf(out, room, "%s/.netsurf/storage", home);
	mkdir(out, 0700);
	size_t n = strlen(out);
	out[n++] = '/';
	for (const char *s = origin; *s != 0 && n + 1 < room; s++) out[n++] = isalnum((unsigned char)*s) || *s == '.' || *s == '-' ? *s : '_';
	out[n] = 0;
	free(origin);
	return true;
}

#define MOST_STORED (8 << 20)

static duk_ret_t n_read(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	char name[512];
	struct text t = { 0 };
	if (p == NULL || !storage_file(p, name, sizeof(name))) return 0;
	FILE *f = fopen(name, "rb");
	if (f == NULL) return 0;
	char part[4096];
	size_t n;
	while (t.n < MOST_STORED && (n = fread(part, 1, sizeof(part), f)) > 0) put(&t, part, n);
	fclose(f);
	duk_push_lstring(ctx, t.p, t.n);
	free(t.p);
	return 1;
}

static duk_ret_t n_write(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	char name[512], fresh[520];
	duk_size_t n;
	const char *s = duk_to_lstring(ctx, 0, &n);
	if (p == NULL || n > MOST_STORED || !storage_file(p, name, sizeof(name))) return 0;
	if (n <= 2) { remove(name); return 0; }
	snprintf(fresh, sizeof(fresh), "%s.new", name);
	FILE *f = fopen(fresh, "wb");
	if (f == NULL) return 0;
	bool ok = fwrite(s, 1, n, f) == n;
	if (fclose(f) == 0 && ok) rename(fresh, name);
	else remove(fresh);
	return 0;
}

/* only just after a click: a page must not replace what the user copied somewhere else */
static duk_ret_t n_copy(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	duk_size_t n;
	const char *s = duk_to_lstring(ctx, 0, &n);
	uint64_t now = 0;
	nsu_getmonotonic_ms(&now);
	bool ok = p != NULL && p->clicked != 0 && now - p->clicked < 5000 && n < 1 << 20;
	if (ok) myos_clipboard_set(s, n);
	duk_push_boolean(ctx, ok);
	return 1;
}

static duk_ret_t n_prototypes(duk_context *ctx)
{
	duk_push_object(ctx);
	for (int i = 0;; i++) {
		myos_js_push_prototype(ctx, i);
		if (duk_is_undefined(ctx, -1)) break;
		duk_get_prop_string(ctx, -1, MAGIC(klass_name));
		duk_insert(ctx, -2);
		duk_put_prop(ctx, -3);
	}
	duk_pop(ctx);
	return 1;
}

static bool find_name(duk_context *ctx, const char *name)
{
	struct page *p = page_of(ctx);
	dom_string *s = NULL;
	dom_element *e = NULL;
	if (p == NULL || p->closed || p->c->document == NULL || dom_string_create((const uint8_t *)name, strlen(name), &s) != DOM_NO_ERR) return false;
	dom_document_get_element_by_id(p->c->document, s, &e);
	dom_string_unref(s);
	if (e == NULL) return false;
	dukky_push_node(ctx, (dom_node *)e);
	dom_node_unref(e);
	return true;
}

static duk_ret_t n_ready(duk_context *ctx)
{
	myos_js_names(ctx, find_name);
	duk_dup(ctx, 0);
	duk_put_global_string(ctx, HOOKS);
	duk_dup(ctx, 1);
	duk_put_global_string(ctx, TAGS);
	return 0;
}

/* ---------- called by NetSurf ---------- */

void myos_script_setup(struct myos_js_engine *engine) { myos_js_modules(engine, module_resolve, module_load); }

void myos_script_page(duk_context *ctx, void *window, void *document)
{
	static const struct { const char *name; duk_c_function f; int args; } list[] = {
		{ "fetch", n_fetch, 7 }, { "abort", n_abort, 1 }, { "map", n_map, 2 }, { "module", n_module, 3 }, { "load", n_load, 1 }, { "select", n_select, 3 },
		{ "matches", n_matches, 2 }, { "attributes", n_attributes, 1 }, { "rect", n_rect, 1 }, { "style", n_style, 2 }, { "variable", n_variable, 2 },
		{ "media", n_media, 1 }, { "supports", n_supports, 1 }, { "viewport", n_viewport, 0 }, { "scrolled", n_scrolled, 0 }, { "scroll", n_scroll, 2 },
		{ "submit", n_submit, 1 }, { "focus", n_focus, 1 }, { "join", n_join, 2 }, { "base", n_base, 0 }, { "url", n_url, 0 }, { "go", n_go, 2 }, { "post", n_post, 2 },
		{ "reload", n_reload, 0 }, { "history", n_history, 1 }, { "shown", n_shown, 1 }, { "title", n_title, 1 }, { "currentScript", n_script, 0 }, { "comment", n_comment, 1 },
		{ "link", n_link, 1 }, { "hold", n_hold, 1 }, { "drop", n_drop, 1 }, { "debug", n_debug, 0 }, { "now", n_now, 0 }, { "random", n_random, 1 }, { "video", n_video, 7 }, { "encode", n_encode, 1 }, { "decode", n_decode, 3 }, { "read", n_read, 0 },
		{ "write", n_write, 1 }, { "copy", n_copy, 1 }, { "prototypes", n_prototypes, 0 }, { "ready", n_ready, 2 },
	};
	struct page *p = calloc(1, sizeof(*p));
	if (p == NULL) return;
	p->ctx = ctx;
	p->bw = window;
	p->c = document;
	p->next = pages;
	pages = p;
	duk_push_object(ctx);
	duk_put_global_string(ctx, CALLS);
	duk_push_object(ctx);
	for (size_t i = 0; i < sizeof(list) / sizeof(list[0]); i++) {
		duk_push_c_function(ctx, list[i].f, list[i].args);
		duk_put_prop_string(ctx, -2, list[i].name);
	}
	dukky_push_generics(ctx, "makeStyle");
	duk_put_prop_string(ctx, -2, "makeStyle");
	duk_put_global_string(ctx, "__myos");
}

void myos_script_leave(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->closed) return;
	hook(p, "leave", 0);
	duk_pop(ctx);
	p->closed = true;
	for (struct job *j = jobs; j != NULL; j = j->next)
		if (j->page == p) j->dead = true;
}

/* the window is about to go: scripts that say goodbye may still ask how big it is, so they run first */
void myos_script_leave_window(void *window)
{
	for (struct page *p = pages, *next; p != NULL; p = next) {
		next = p->next;
		if (p->bw == window) myos_script_leave(p->ctx);
	}
}

struct later { struct later *next; struct page *page; dom_node *node; char type[16]; };
static struct later *latest;

void myos_script_page_end(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL) return;
	p->closed = true; /* no more scripts: the page is half gone */
	myos_video_leave(p->c);
	for (struct page **at = &pages; *at != NULL; at = &(*at)->next) if (*at == p) { *at = p->next; break; }
	for (struct job **at = &jobs; *at != NULL;) {
		struct job *j = *at;
		if (j->page == p) { *at = j->next; free_job(j); }
		else at = &j->next;
	}
	for (struct later **at = &latest; *at != NULL;) {
		struct later *l = *at;
		if (l->page == p) { *at = l->next; dom_node_unref(l->node); free(l); }
		else at = &l->next;
	}
	guit->misc->schedule(-1, retry_modules, p);
	guit->misc->schedule(-1, check_later, p);
	while (p->waiting != NULL) {
		struct waiting *w = p->waiting;
		p->waiting = w->next;
		if (w->node != NULL) dom_node_unref(w->node);
		free(w);
	}
	while (p->modules != NULL) {
		struct module *m = p->modules;
		p->modules = m->next;
		for (int i = 0; i < m->need_count; i++) free(m->needs[i]);
		free(m->needs), free(m->url), free(m->text), free(m);
	}
	while (p->map != NULL) {
		struct mapping *m = p->map;
		p->map = m->next;
		free(m->from), free(m->to), free(m);
	}
	for (int i = 0; i < p->script_count; i++) free(p->scripts[i]);
	free(p->scripts);
	if (p->shown != NULL) nsurl_unref(p->shown);
	if (p->current != NULL) dom_node_unref(p->current);
	free(p);
}

void myos_script_load(duk_context *ctx)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->closed || p->loaded) return;
	p->loaded = true;
	hook(p, "load", 0);
	duk_pop(ctx);
}

void myos_script_error(duk_context *ctx, const char *text, const char *file)
{
	struct page *p = page_of(ctx);
	if (p == NULL || p->closed) return;
	duk_push_string(ctx, text);
	duk_push_string(ctx, file);
	hook(p, "error", 2);
	duk_pop(ctx);
}

void myos_script_node(duk_context *ctx, dom_node *node)
{
	dom_string *name = NULL;
	char tag[24];
	/* ... object */
	duk_get_global_string(ctx, TAGS);
	if (!duk_is_undefined(ctx, -1) && dom_node_get_node_name(node, &name) == DOM_NO_ERR && name != NULL) {
		size_t n = dom_string_byte_length(name);
		if (n < sizeof(tag)) {
			for (size_t i = 0; i < n; i++) tag[i] = tolower((unsigned char)dom_string_data(name)[i]);
			tag[n] = 0;
			duk_get_prop_string(ctx, -1, tag);
			if (!duk_is_undefined(ctx, -1)) {
				duk_dup(ctx, -3);
				duk_insert(ctx, -2);
				/* ... object tags object proto */
				myos_js_wear(ctx, -2);
			}
			duk_pop(ctx);
		}
		dom_string_unref(name);
	}
	duk_pop(ctx);
}

void myos_script_current(html_content *c, dom_node *script)
{
	struct page *p = page_for(c);
	if (p == NULL) return;
	if (p->current != NULL) dom_node_unref(p->current);
	p->current = script != NULL ? dom_node_ref(script) : NULL;
}

void myos_script_fire(html_content *c, dom_node *node, const char *type)
{
	struct page *p = page_for(c);
	if (p == NULL || node == NULL) return;
	dukky_push_node(p->ctx, node);
	duk_push_string(p->ctx, type);
	hook(p, "fire", 2);
	duk_pop(p->ctx);
}

static void later_fire(void *unused)
{
	(void)unused;
	int most = 200;
	while (latest != NULL && most-- > 0) {
		struct later *l = latest;
		latest = l->next;
		if (!l->page->closed) myos_script_fire(l->page->c, l->node, l->type);
		dom_node_unref(l->node);
		free(l);
	}
	if (latest != NULL) guit->misc->schedule(1, later_fire, NULL);
}

void myos_script_later(html_content *c, dom_node *node, const char *type)
{
	struct page *p = page_for(c);
	struct later *l, **end = &latest;
	if (p == NULL || node == NULL || (l = calloc(1, sizeof(*l))) == NULL) return;
	l->page = p;
	l->node = dom_node_ref(node);
	snprintf(l->type, sizeof(l->type), "%s", type);
	while (*end != NULL) end = &(*end)->next;
	*end = l;
	guit->misc->schedule(1, later_fire, NULL);
}

/* the answer of a hook: false only when it says so */
static bool yes(struct page *p, bool ran)
{
	bool r = !ran || !duk_is_boolean(p->ctx, -1) || duk_get_boolean(p->ctx, -1);
	duk_pop(p->ctx);
	return r;
}

bool myos_script_mouse(html_content *c, dom_node *node, const char *type, int x, int y, unsigned modifiers)
{
	struct page *p = page_for(c);
	int sx = 0, sy = 0;
	if (p == NULL || node == NULL) return true;
	if (strcmp(type, "click") == 0) nsu_getmonotonic_ms(&p->clicked);
	if (on_screen(p)) guit->window->get_scroll(c->bw->window, &sx, &sy);
	dukky_push_node(p->ctx, node);
	duk_push_string(p->ctx, type);
	duk_push_int(p->ctx, x - sx), duk_push_int(p->ctx, y - sy);
	duk_push_int(p->ctx, x), duk_push_int(p->ctx, y);
	duk_push_int(p->ctx, modifiers);
	return yes(p, hook(p, "mouse", 7));
}

bool myos_script_submit(html_content *c, dom_node *form, dom_node *button)
{
	struct page *p = page_for(c);
	if (p == NULL || form == NULL) return true;
	dukky_push_node(p->ctx, form);
	if (button != NULL) dukky_push_node(p->ctx, button);
	else duk_push_null(p->ctx);
	return yes(p, hook(p, "submit", 2));
}

void myos_script_clicked(html_content *c, dom_node *node)
{
	struct page *p = page_for(c);
	if (p == NULL || node == NULL) return;
	dukky_push_node(p->ctx, node);
	hook(p, "clicked", 1);
	duk_pop(p->ctx);
}

bool myos_script_hash(html_content *c, nsurl *url)
{
	struct page *p = page_for(c);
	if (p == NULL || url == NULL || !nsurl_compare(url, address(p), NSURL_COMPLETE & ~NSURL_FRAGMENT) || !nsurl_has_component(url, NSURL_FRAGMENT)) return false;
	duk_push_string(p->ctx, nsurl_access(url));
	hook(p, "hash", 1);
	duk_pop(p->ctx);
	return true;
}

