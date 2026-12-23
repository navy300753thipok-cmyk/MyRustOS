/*
 * webfonts_myos.c - @font-face: which font file a text wants (My Rust OS port of NetSurf; GPL v2 like NetSurf)
 *
 * css_myos.c finds the rules, csspage_myos.c hands them over for each page, font_myos.c asks for letters. A file is
 * fetched when the first letter needs it; until it is there the text stands in our own font, then the page is laid
 * out again. Files stay for the next pages of the same site.
 */
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "utils/errors.h"
#include "utils/nsurl.h"
#include "netsurf/misc.h"
#include "netsurf/content.h"
#include "content/llcache.h"
#include "desktop/gui_internal.h"
#include "html/private.h"

#include "myos/css_myos.h"
#include "myos/webfont_myos.h"
#include "myos/webfonts_myos.h"

#define FILES 48	/* as many are kept */
#define FACES 1500	/* of one page; Google Fonts writes about a hundred for one Chinese font */
#define BIGGEST (6 << 20)

struct file {
	struct file *next;
	nsurl *url, *page;
	enum { IDLE, WANTED, LOADING, READY, BROKEN } state;
	llcache_handle *handle;
	struct webfont *font;
	unsigned id, used;
};

struct face {
	char family[64];
	struct file *file[4];	/* the next one when one does not work */
	int files, low, high;	/* weights */
	bool italic;
	uint32_t (*ranges)[2];	/* NULL = every character */
	int range_count;
};

struct page { struct page *next; struct html_content *c; struct face *faces, *fresh; int count, fresh_count, room; };

static struct file *files;
static struct page *pages;
static unsigned generation = 1, clock_now, next_id = 1;

/* ---------- files ---------- */

static struct file *file_for(nsurl *url, nsurl *page)
{
	struct file *f;
	for (f = files; f != NULL; f = f->next)
		if (nsurl_compare(f->url, url, NSURL_COMPLETE))
			return f;
	f = calloc(1, sizeof(*f));
	if (f == NULL)
		return NULL;
	f->url = nsurl_ref(url);
	f->page = nsurl_ref(page);
	f->id = next_id++;
	f->next = files;
	files = f;
	return f;
}

static bool needed(const struct file *f)
{
	for (struct page *p = pages; p != NULL; p = p->next) {
		for (int i = 0; i < p->count; i++)
			for (int k = 0; k < p->faces[i].files; k++)
				if (p->faces[i].file[k] == f)
					return true;
		for (int i = 0; i < p->fresh_count; i++)
			for (int k = 0; k < p->fresh[i].files; k++)
				if (p->fresh[i].file[k] == f)
					return true;
	}
	return false;
}

static void tidy(void)
{
	for (struct file *f = files; f != NULL; f = f->next)
		f->used = needed(f) ? UINT32_MAX : f->used == UINT32_MAX ? ++clock_now : f->used;
	for (;;) {
		struct file **oldest = NULL;
		int kept = 0;
		for (struct file **at = &files; *at != NULL; at = &(*at)->next) {
			if ((*at)->used == UINT32_MAX)
				continue;
			if ((*at)->state != READY) { /* never used, or no use */
				oldest = at;
				kept = FILES + 1;
				break;
			}
			kept++;
			if (oldest == NULL || (*at)->used < (*oldest)->used)
				oldest = at;
		}
		if (kept <= FILES || oldest == NULL)
			return;
		struct file *f = *oldest;
		*oldest = f->next;
		if (f->handle != NULL)
			llcache_handle_release(f->handle);
		webfont_free(f->font);
		nsurl_unref(f->url);
		nsurl_unref(f->page);
		free(f);
	}
}

static void changed(const struct file *f)
{
	generation++;
	for (struct page *p = pages; p != NULL; p = p->next)
		for (int i = 0, told = 0; i < p->count && !told; i++)
			for (int k = 0; k < p->faces[i].files; k++)
				if (p->faces[i].file[k] == f && !told)
					told = 1, html_relayout_request(p->c);
}

static nserror arrived(llcache_handle *handle, const llcache_event *event, void *pw)
{
	struct file *f = pw;
	size_t size;
	const uint8_t *data;

	switch (event->type) {
	case LLCACHE_EVENT_DONE: {
		data = llcache_handle_get_source_data(handle, &size);
		if (data != NULL && size <= BIGGEST)
			f->font = webfont_open(data, size);
		if (f->font == NULL)
			fprintf(stderr, "font %.200s cannot be read\n", nsurl_access(f->url)); /* or an error page came */
		break;
	}
	case LLCACHE_EVENT_ERROR:
		break;
	case LLCACHE_EVENT_PROGRESS:
	case LLCACHE_EVENT_HAD_HEADERS:
	case LLCACHE_EVENT_HAD_DATA:
	case LLCACHE_EVENT_REDIRECT:
	default:
		return NSERROR_OK;
	}
	f->state = f->font != NULL ? READY : BROKEN;
	f->handle = NULL;
	llcache_handle_release(handle);
	changed(f);
	return NSERROR_OK;
}

static void start(void *unused)
{
	for (struct file *f = files; f != NULL; f = f->next) {
		if (f->state != WANTED)
			continue;
		f->state = LOADING;
		if (llcache_handle_retrieve(f->url, 0, f->page, NULL, arrived, f, &f->handle) != NSERROR_OK) {
			f->state = BROKEN;
			f->handle = NULL;
			generation++;
		}
	}
}

/* ---------- rules ---------- */

static struct page *page_of(struct html_content *c, bool make)
{
	struct page **at, *p;
	for (at = &pages; *at != NULL; at = &(*at)->next)
		if ((*at)->c == c)
			break;
	p = *at;
	if (p != NULL)
		*at = p->next;
	else if (!make || (p = calloc(1, sizeof(*p))) == NULL)
		return NULL;
	p->c = c;
	p->next = pages; /* the page that changed last is asked first */
	pages = p;
	return p;
}

static void free_faces(struct face *faces, int count)
{
	for (int i = 0; i < count; i++)
		free(faces[i].ranges);
	free(faces);
}

void webfonts_begin(struct html_content *c)
{
	struct page *p = page_of(c, true);
	if (p != NULL) {
		free_faces(p->fresh, p->fresh_count);
		p->fresh = NULL;
		p->fresh_count = p->room = 0;
	}
}

void webfonts_end(struct html_content *c)
{
	struct page *p = page_of(c, false);
	if (p == NULL)
		return;
	free_faces(p->faces, p->count);
	p->faces = p->fresh;
	p->count = p->fresh_count;
	p->fresh = NULL;
	p->fresh_count = p->room = 0;
	generation++;
	tidy();
}

void webfonts_forget(struct html_content *c)
{
	struct page *p = page_of(c, false);
	if (p == NULL)
		return;
	pages = p->next;
	free_faces(p->faces, p->count);
	free_faces(p->fresh, p->fresh_count);
	free(p);
	generation++;
	tidy();
}

static bool is_space(char c) { return c == ' ' || (c >= 9 && c <= 13); }

/* the text without space around it and without its quotes */
static void bare(const char **s, size_t *n)
{
	while (*n > 0 && is_space(**s)) ++*s, --*n;
	while (*n > 0 && is_space((*s)[*n - 1])) --*n;
	if (*n >= 2 && ((*s)[0] == '"' || (*s)[0] == '\'') && (*s)[*n - 1] == (*s)[0])
		++*s, *n -= 2;
}

static bool has(const char *s, size_t n, const char *word)
{
	size_t l = strlen(word);
	for (size_t i = 0; i + l <= n; i++)
		if (strncasecmp(s + i, word, l) == 0)
			return true;
	return false;
}

/* may this page load a font from there? A page of the web must not find out which files this computer has */
static bool allowed(nsurl *url, nsurl *page)
{
	const char *u = nsurl_access(url), *p = nsurl_access(page);
	return strncmp(u, "https://", 8) == 0 || strncmp(u, "http://", 7) == 0 || strncmp(u, "data:", 5) == 0 ||
		(strncmp(u, "file:", 5) == 0 && strncmp(p, "file:", 5) == 0);
}

static void read_source(struct face *f, const char *s, size_t n, nsurl *base, nsurl *page)
{
	const char *u = s;
	size_t i = 0, start;
	char *copy;
	nsurl *url;

	while (i + 4 <= n && strncasecmp(s + i, "url(", 4) != 0) i++;
	if (i + 4 > n || f->files == 4)
		return; /* local(): we have no other fonts */
	start = i += 4;
	while (i < n && is_space(s[i])) i++;
	if (i < n && (s[i] == '"' || s[i] == '\'')) {
		char q = s[i++];
		while (i < n && s[i] != q) i++;
	}
	while (i < n && s[i] != ')') i++;
	u = s + start;
	start = i - start;
	bare(&u, &start);
	s += i, n -= i;
	if (has(s, n, "svg") || has(s, n, "embedded-opentype") || (has(u, start < 300 ? start : 300, ".eot") && !has(s, n, "woff")))
		return;
	copy = malloc(start + 1);
	if (copy == NULL)
		return;
	memcpy(copy, u, start);
	copy[start] = 0;
	if (nsurl_join(base, copy, &url) == NSERROR_OK) {
		if (allowed(url, page) && (f->file[f->files] = file_for(url, page)) != NULL)
			f->files++;
		nsurl_unref(url);
	}
	free(copy);
}

static int weight_of(const char *s, size_t n)
{
	return n >= 4 && strncasecmp(s, "bold", 4) == 0 ? 700 : n > 0 && isdigit((unsigned char)*s) ? (int)strtol(s, NULL, 10) : 400;
}

static void read_ranges(struct face *f, const char *s, size_t n)
{
	int count = 1;
	for (size_t i = 0; i < n; i++)
		count += s[i] == ',';
	f->ranges = malloc(sizeof(*f->ranges) * count);
	if (f->ranges == NULL)
		return;
	for (size_t i = 0; i < n && f->range_count < count;) {
		uint32_t low = 0, high = 0;
		while (i < n && s[i] != '+') i++;
		i++;
		for (; i < n && (isxdigit((unsigned char)s[i]) || s[i] == '?'); i++) {
			int d = s[i] == '?' ? 0 : isdigit((unsigned char)s[i]) ? s[i] - '0' : (s[i] | 32) - 'a' + 10;
			low = low << 4 | d;
			high = high << 4 | (s[i] == '?' ? 15 : d);
		}
		if (i < n && s[i] == '-')
			for (high = 0, i++; i < n && isxdigit((unsigned char)s[i]); i++)
				high = high << 4 | (isdigit((unsigned char)s[i]) ? s[i] - '0' : (s[i] | 32) - 'a' + 10);
		f->ranges[f->range_count][0] = low;
		f->ranges[f->range_count++][1] = high;
		while (i < n && s[i] != ',') i++;
	}
}

void webfonts_add(void *page, const struct myos_face_rule *rule)
{
	struct html_content *c = page;
	struct page *p = pages; /* webfonts_begin() put it there */
	struct face f = { .low = 400, .high = 400 };
	const char *s = rule->text[0];
	size_t n = rule->length[0], i, from;
	nsurl *base;

	if (p == NULL || p->c != c || s == NULL || rule->text[1] == NULL || p->fresh_count >= FACES)
		return;
	bare(&s, &n);
	if (n == 0 || n >= sizeof(f.family) || nsurl_create(rule->base, &base) != NSERROR_OK)
		return;
	for (i = 0; i < n; i++)
		f.family[i] = tolower((unsigned char)s[i]);
	/* src: parts between commas that are not inside of quotes or ( ) */
	s = rule->text[1];
	n = rule->length[1];
	for (i = from = 0; i <= n; i++) {
		if (i == n || s[i] == ',') {
			read_source(&f, s + from, i - from, base, content_get_url(&c->base));
			from = i + 1;
		} else if (s[i] == '"' || s[i] == '\'') {
			char q = s[i];
			while (i + 1 < n && s[i + 1] != q) i++;
			i++;
		} else if (s[i] == '(') {
			char q = 0;
			while (i + 1 < n && (s[i + 1] != ')' || q != 0)) {
				i++;
				if (q == 0 && (s[i] == '"' || s[i] == '\'')) q = s[i];
				else if (s[i] == q) q = 0;
			}
		}
	}
	nsurl_unref(base);
	if (f.files == 0)
		return;
	s = rule->text[2], n = rule->length[2];
	if (s != NULL) {
		bare(&s, &n);
		f.low = f.high = weight_of(s, n);
		for (i = 0; i < n && !is_space(s[i]); i++) ;
		while (i < n && is_space(s[i])) i++;
		if (i < n)
			f.high = weight_of(s + i, n - i);
	}
	if (rule->text[3] != NULL)
		f.italic = has(rule->text[3], rule->length[3], "italic") || has(rule->text[3], rule->length[3], "oblique");
	if (rule->text[4] != NULL)
		read_ranges(&f, rule->text[4], rule->length[4]);
	if (p->fresh_count == p->room) {
		struct face *more = realloc(p->fresh, sizeof(f) * (p->room = p->room * 2 + 8));
		if (more == NULL) {
			p->room = p->fresh_count;
			free(f.ranges);
			return;
		}
		p->fresh = more;
	}
	p->fresh[p->fresh_count++] = f;
}

/* ---------- which face for which text ---------- */

#define NAMES 8
#define CHOICES 128
struct choice { unsigned generation; int weight; bool italic; int count; bool ready; struct face *list[CHOICES]; };
struct stack { lwc_string *names[NAMES]; int count; struct choice *choice[4]; unsigned turn; };
#define STACKS 1024
static struct stack stacks[STACKS]; /* 0 is not used */

int webfonts_stack(lwc_string *const *families)
{
	unsigned h = 0;
	int n = 0, count = 0;

	if (families == NULL || pages == NULL)
		return 0;
	for (struct page *p = pages; p != NULL; p = p->next)
		count += p->count;
	if (count == 0)
		return 0;
	while (n < NAMES && families[n] != NULL)
		h = (h + (unsigned)((uintptr_t)families[n++] >> 4)) * 2654435761u;
	if (n == 0)
		return 0;
	h >>= 22;
	for (int k = 0; k < 64; k++) {
		int at = (h + k) % STACKS;
		struct stack *s = &stacks[at];
		if (at == 0)
			continue;
		if (s->count == 0) {
			for (int i = 0; i < n; i++)
				s->names[i] = lwc_string_ref(families[i]);
			s->count = n;
			return at;
		}
		if (s->count == n && memcmp(s->names, families, n * sizeof(*families)) == 0)
			return at;
	}
	return 0;
}

static int distance(const struct face *f, int weight, bool italic)
{
	int d = 0;
	if (weight < f->low)
		d = f->low - weight + (weight < 400 || (weight <= 500 && f->low > 500) ? 1000 : 0);
	else if (weight > f->high)
		d = weight - f->high + (weight > 500 ? 1000 : 0);
	return d + (f->italic != italic ? 5000 : 0);
}

static struct file *current(struct face *f)
{
	for (int k = 0; k < f->files; k++)
		if (f->file[k]->state != BROKEN)
			return f->file[k];
	return NULL;
}

static struct choice *choose(int stack, int weight, bool italic)
{
	struct stack *s;
	struct choice *c = NULL;

	if (stack <= 0 || stack >= STACKS || stacks[stack].count == 0)
		return NULL;
	s = &stacks[stack];
	for (int i = 0; i < 4; i++)
		if (s->choice[i] != NULL && s->choice[i]->weight == weight && s->choice[i]->italic == italic) {
			c = s->choice[i];
			if (c->generation == generation)
				return c;
			break;
		}
	if (c == NULL) {
		struct choice **at = &s->choice[s->turn++ % 4];
		if (*at == NULL && (*at = malloc(sizeof(**at))) == NULL)
			return NULL;
		c = *at;
	}
	c->generation = generation;
	c->weight = weight;
	c->italic = italic;
	c->count = 0;
	c->ready = false;
	for (int i = 0; i < s->count; i++) {
		const char *name = lwc_string_data(s->names[i]);
		size_t n = lwc_string_length(s->names[i]);
		bare(&name, &n);
		for (struct page *p = pages; p != NULL; p = p->next) {
			int best = 1 << 30;
			for (int k = 0; k < p->count; k++) {
				struct face *f = &p->faces[k];
				if (strlen(f->family) == n && strncasecmp(f->family, name, n) == 0 && current(f) != NULL && distance(f, weight, italic) < best)
					best = distance(f, weight, italic);
			}
			if (best == 1 << 30)
				continue;
			for (int k = p->count - 1; k >= 0 && c->count < CHOICES; k--) { /* the later rule wins */
				struct face *f = &p->faces[k];
				if (strlen(f->family) == n && strncasecmp(f->family, name, n) == 0 && current(f) != NULL && distance(f, weight, italic) == best) {
					c->list[c->count++] = f;
					c->ready |= current(f)->state == READY;
				}
			}
			break;
		}
	}
	return c;
}

bool webfonts_ready(int stack, int weight, bool italic)
{
	struct webfonts_pick pick;
	struct choice *c = choose(stack, weight, italic);
	if (c != NULL && c->count > 0 && !c->ready)
		webfonts_pick(stack, weight, italic, 'a', &pick); /* starts loading */
	return c != NULL && c->ready;
}

bool webfonts_pick(int stack, int weight, bool italic, uint32_t character, struct webfonts_pick *pick)
{
	struct choice *c = choose(stack, weight, italic);

	for (int i = 0; c != NULL && i < c->count; i++) {
		struct face *f = c->list[i];
		struct file *file;
		bool in = f->ranges == NULL;
		int own;
		for (int k = 0; k < f->range_count && !in; k++)
			in = character >= f->ranges[k][0] && character <= f->ranges[k][1];
		if (!in || (file = current(f)) == NULL)
			continue;
		if (file->state == IDLE) {
			file->state = WANTED;
			guit->misc->schedule(0, start, NULL);
		}
		if (file->state != READY)
			continue;
		pick->letter = webfont_letter(file->font, character);
		if (pick->letter == 0)
			continue;
		own = webfont_weight(file->font);
		if (own > 0 && own < 300 && f->low != f->high && weight >= 350)
			continue; /* a variable font that starts very thin, and we cannot make it thicker well */
		pick->font = file->font;
		pick->id = file->id;
		pick->bold = weight >= 600 && (f->high < 600 || (f->low != f->high && own > 0 && own < 600));
		pick->slant = italic && !f->italic;
		return true;
	}
	return false;
}
