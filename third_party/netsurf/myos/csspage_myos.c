/*
 * My Rust OS: custom properties (--name, var()) of one page.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * A style sheet is shared by all pages that use it, but var() means something else on every page: the values
 * may come from another sheet, or depend on <html data-theme="dark">. So sheets that use var() are written
 * and read again for each page. That costs time, so it is kept until something it depends on changes:
 * the sheets, the size of the window, or the attributes of <html> and <body>.
 */
#include <stdlib.h>
#include <string.h>

#include "utils/corestrings.h"
#include "netsurf/content.h"
#include "content/hlcache.h"
#include "css/css.h"
#include "html/html.h"
#include "html/private.h"

#include "myos/css_myos.h"
#include "myos/csspage_myos.h"
#include "myos/selector_myos.h"
#include "myos/webfonts_myos.h"

/* a sheet written for this page, with the ones it imports. Used by the next version of the page too when the custom
   properties are still the same: writing the four megabytes of YouTube takes half a second */
struct made { int users; css_stylesheet *sheet; css_stylesheet **all; unsigned int count; };
struct version { struct hlcache_handle *shared; struct content *content; struct made *mine; };

/* a rule with :hover or :focus is about these elements */
struct live { struct live *next; struct myos_selector *selector; unsigned int hash; bool shows; int kind; };

struct myos_page {
	struct myos_page *old;	/* still used by the selection context before this one */
	uint64_t key;
	struct myos_vars *vars;
	struct version *versions;
	unsigned int version_count;
	unsigned long long vars_hash;
	struct live *live[256];
};

static void drop(struct myos_page *p)
{
	if (p == NULL)
		return;
	drop(p->old);
	for (unsigned int i = 0; i < p->version_count; i++) {
		struct made *m = p->versions[i].mine;
		if (--m->users > 0)
			continue;
		for (unsigned int k = 0; k < m->count; k++)
			css_stylesheet_destroy(m->all[k]);
		free(m->all);
		free(m);
	}
	for (int i = 0; i < 256; i++)
		while (p->live[i] != NULL) {
			struct live *l = p->live[i];
			p->live[i] = l->next;
			myos_selector_free(l->selector);
			free(l);
		}
	free(p->versions);
	myos_vars_free(p->vars);
	free(p);
}

void myos_page_free(struct html_content *c)
{
	webfonts_forget(c);
	drop(c->myos_page);
	c->myos_page = NULL;
}

struct roots { dom_element *element[2]; };

static bool attribute(void *pw, int which, const char *name, size_t length, char *out, size_t room)
{
	struct roots *r = pw;
	dom_string *key = NULL, *value = NULL;
	size_t n;

	if (r->element[which] == NULL)
		return false;
	if (length == 0) {
		strcpy(out, which == 0 ? "html" : "body");
		return true;
	}
	if (dom_string_create((const uint8_t *)name, length, &key) != DOM_NO_ERR)
		return false;
	dom_element_get_attribute(r->element[which], key, &value);
	dom_string_unref(key);
	if (value == NULL)
		return false;
	n = dom_string_byte_length(value);
	if (n >= room)
		n = room - 1;
	memcpy(out, dom_string_data(value), n);
	out[n] = 0;
	dom_string_unref(value);
	return true;
}

static uint64_t mix(uint64_t h, const void *data, size_t n)
{
	const unsigned char *p = data;
	while (n-- > 0)
		h = (h ^ *p++) * 1099511628211u;
	return h;
}

static uint64_t mix_attributes(uint64_t h, dom_element *e)
{
	dom_namednodemap *map = NULL;
	dom_ulong count = 0;

	if (e == NULL || dom_node_get_attributes(e, &map) != DOM_NO_ERR || map == NULL)
		return h;
	dom_namednodemap_get_length(map, &count);
	for (dom_ulong i = 0; i < count; i++) {
		dom_attr *a = NULL;
		dom_string *s = NULL;
		if (dom_namednodemap_item(map, i, (void *)&a) != DOM_NO_ERR || a == NULL)
			continue;
		if (dom_attr_get_name(a, &s) == DOM_NO_ERR && s != NULL) {
			h = mix(h, dom_string_data(s), dom_string_byte_length(s));
			dom_string_unref(s);
		}
		s = NULL;
		if (dom_attr_get_value(a, &s) == DOM_NO_ERR && s != NULL) {
			h = mix(h, dom_string_data(s), dom_string_byte_length(s));
			dom_string_unref(s);
		}
		dom_node_unref(a);
	}
	dom_namednodemap_unref(map);
	return h;
}

/* a <style> that was taken out of the page, or is in a <template> or a piece of page a script is still building */
bool myos_sheet_in_page(const struct html_stylesheet *s)
{
	dom_node *n, *up;
	bool in = s->node == NULL; /* our own sheets */

	for (n = s->node != NULL ? dom_node_ref(s->node) : NULL; n != NULL; n = up) {
		dom_string *name = NULL;
		dom_node_type type = 0;
		bool template = false;

		up = NULL;
		dom_node_get_node_type(n, &type);
		if (type == DOM_DOCUMENT_NODE)
			in = true;
		else if (type == DOM_ELEMENT_NODE && dom_node_get_node_name(n, &name) == DOM_NO_ERR && name != NULL) {
			template = dom_string_byte_length(name) == 8 && strcasecmp(dom_string_data(name), "template") == 0;
			dom_string_unref(name);
		}
		if (!in && !template)
			dom_node_get_parent_node(n, &up);
		dom_node_unref(n);
	}
	return in;
}

/* The later sheet wins, and "later" means its place in the page, not when it was added: a script may put a <style>
   in front of the others. out[i] = the number of the i-th sheet; first STYLESHEET_START ones are ours */
unsigned int *myos_sheet_order(struct html_content *c)
{
	unsigned int *out = malloc(sizeof(*out) * (c->stylesheet_count + 1));
	unsigned int n = 0;
	bool *done = calloc(c->stylesheet_count + 1, sizeof(*done));
	dom_node *at = NULL, *next;

	if (out == NULL || done == NULL) {
		free(out), free(done);
		return NULL;
	}
	for (; n < STYLESHEET_START && n < c->stylesheet_count; n++)
		out[n] = n, done[n] = true;
	dom_node_get_first_child((dom_node *)c->document, &at);
	while (at != NULL && n < c->stylesheet_count) {
		dom_string *name = NULL;
		if (dom_node_get_node_name(at, &name) == DOM_NO_ERR && name != NULL) {
			size_t l = dom_string_byte_length(name);
			if ((l == 4 && strcasecmp(dom_string_data(name), "link") == 0) || (l == 5 && strcasecmp(dom_string_data(name), "style") == 0))
				for (unsigned int i = STYLESHEET_START; i < c->stylesheet_count; i++)
					if (!done[i] && c->stylesheets[i].node == at)
						out[n++] = i, done[i] = true;
			dom_string_unref(name);
		}
		next = NULL;
		dom_node_get_first_child(at, &next);
		while (next == NULL) {
			dom_node *up = NULL;
			dom_node_get_next_sibling(at, &next);
			if (next != NULL)
				break;
			dom_node_get_parent_node(at, &up);
			dom_node_unref(at);
			at = up;
			if (at == NULL)
				break;
		}
		if (at != NULL)
			dom_node_unref(at);
		at = next;
	}
	if (at != NULL)
		dom_node_unref(at);
	for (unsigned int i = 0; i < c->stylesheet_count; i++) /* not in the page: nobody will use them */
		if (!done[i])
			out[n++] = i;
	free(done);
	return out;
}

static bool usable(const struct html_stylesheet *s)
{
	return myos_sheet_in_page(s) && !s->unused && s->sheet != NULL && content_get_status(s->sheet) == CONTENT_STATUS_DONE;
}

static void add_live(void *pw, const char *text, size_t length, bool shows, int kind)
{
	struct myos_page *p = pw;
	unsigned int h = 5381 + shows * 2 + kind;
	struct live *l;

	for (size_t i = 0; i < length; i++)
		h = h * 33 + (unsigned char)text[i];
	for (l = p->live[h % 256]; l != NULL; l = l->next)
		if (l->hash == h)
			return; /* the same again (or, once in a blue moon, one we miss) */
	l = calloc(1, sizeof(*l));
	if (l == NULL)
		return;
	l->selector = myos_selector_make(text, length);
	l->hash = h;
	l->shows = shows;
	l->kind = kind;
	l->next = p->live[h % 256];
	p->live[h % 256] = l;
}

void myos_page_live(struct html_content *c, dom_node *node, int kind, bool *any, bool *shows)
{
	for (int i = 0; c->myos_page != NULL && i < 256 && !*shows; i++)
		for (struct live *l = c->myos_page->live[i]; l != NULL; l = l->next)
			if (l->kind == kind && l->selector != NULL && !(l->shows ? *shows : *any) && myos_selector_matches(l->selector, node, node))
				*(l->shows ? shows : any) = true;
}

void myos_page_prepare(struct html_content *c)
{
	struct roots roots = { { NULL, NULL } };
	int width = FIXTOINT(c->media.width), height = FIXTOINT(c->media.height);
	uint64_t key = 14695981039346656037u;
	struct myos_page *p;
	unsigned int *order;

	if (c->myos_page != NULL) { /* the selection context that used it is gone by now */
		drop(c->myos_page->old);
		c->myos_page->old = NULL;
	}

	dom_document_get_document_element(c->document, (void *)&roots.element[0]);
	dom_html_document_get_body((dom_html_document *)c->document, (void *)&roots.element[1]);
	key = mix(key, &width, sizeof(width));
	key = mix(key, &height, sizeof(height));
	for (unsigned int i = 0; i < c->stylesheet_count; i++)
		if (usable(&c->stylesheets[i])) {
			struct content *sheet = hlcache_handle_get_content(c->stylesheets[i].sheet);
			key = mix(key, &c->stylesheets[i].sheet, sizeof(void *));
			key = mix(key, &sheet, sizeof(void *));
		}
	for (int i = 0; i < 2; i++)
		key = mix_attributes(key, roots.element[i]);

	if (c->myos_page != NULL && c->myos_page->key == key)
		goto out;
	p = calloc(1, sizeof(*p));
	if (p == NULL)
		goto out;
	p->old = c->myos_page;
	p->key = key;
	p->vars = myos_vars_new(attribute, &roots, width, height);
	p->versions = calloc(c->stylesheet_count + 1, sizeof(*p->versions));
	c->myos_page = p;
	if (p->vars == NULL || p->versions == NULL)
		goto out;
	order = myos_sheet_order(c);
	for (unsigned int k = STYLESHEET_START; k < c->stylesheet_count; k++) {
		unsigned int i = order != NULL ? order[k] : k;
		if (usable(&c->stylesheets[i]))
			nscss_collect_vars(c->stylesheets[i].sheet, p->vars);
	}
	free(order);
	webfonts_begin(c);
	for (unsigned int i = STYLESHEET_START; i < c->stylesheet_count; i++)
		if (usable(&c->stylesheets[i]))
			nscss_faces(c->stylesheets[i].sheet, webfonts_add, c);
	webfonts_end(c);
	p->vars_hash = myos_vars_hash(p->vars);
	for (unsigned int i = STYLESHEET_START; i < c->stylesheet_count; i++) {
		struct content *content;
		struct made *m = NULL;
		if (!usable(&c->stylesheets[i]))
			continue;
		nscss_live(c->stylesheets[i].sheet, add_live, p);
		if (!nscss_uses_vars(c->stylesheets[i].sheet))
			continue;
		content = hlcache_handle_get_content(c->stylesheets[i].sheet);
		for (unsigned int k = 0; p->old != NULL && p->old->vars_hash == p->vars_hash && k < p->old->version_count; k++)
			if (p->old->versions[k].content == content && p->old->versions[k].shared == c->stylesheets[i].sheet)
				m = p->old->versions[k].mine;
		if (m == NULL) {
			m = calloc(1, sizeof(*m));
			if (m == NULL)
				continue;
			m->sheet = nscss_page_sheet(c->stylesheets[i].sheet, p->vars, &m->all, &m->count);
		}
		m->users++;
		p->versions[p->version_count++] = (struct version){ c->stylesheets[i].sheet, content, m };
	}
	myos_vars_settle(p->vars);
out:
	for (int i = 0; i < 2; i++)
		if (roots.element[i] != NULL)
			dom_node_unref(roots.element[i]);
}

css_stylesheet *myos_page_sheet(struct html_content *c, struct hlcache_handle *sheet)
{
	for (unsigned int i = 0; c->myos_page != NULL && i < c->myos_page->version_count; i++)
		if (c->myos_page->versions[i].shared == sheet)
			return c->myos_page->versions[i].mine->sheet;
	return NULL;
}

char *myos_page_inline(struct html_content *c, const char *text, size_t length, size_t *size)
{
	return myos_css_inline(text, length, c->myos_page != NULL ? c->myos_page->vars : NULL, size);
}

char *myos_page_variable(struct html_content *c, const char *name, size_t length)
{
	return c->myos_page != NULL ? myos_css_variable(name, length, c->myos_page->vars) : NULL;
}
