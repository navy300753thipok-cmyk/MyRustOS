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

struct version { struct hlcache_handle *shared; css_stylesheet *mine; };

struct myos_page {
	struct myos_page *old;	/* still used by the selection context before this one */
	uint64_t key;
	struct myos_vars *vars;
	struct version *versions;
	unsigned int version_count;
	css_stylesheet **sheets;
	unsigned int sheet_count;
};

static void drop(struct myos_page *p)
{
	if (p == NULL)
		return;
	drop(p->old);
	for (unsigned int i = 0; i < p->sheet_count; i++)
		css_stylesheet_destroy(p->sheets[i]);
	free(p->sheets);
	free(p->versions);
	myos_vars_free(p->vars);
	free(p);
}

void myos_page_free(struct html_content *c)
{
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

static bool usable(const struct html_stylesheet *s)
{
	return myos_sheet_in_page(s) && !s->unused && s->sheet != NULL && content_get_status(s->sheet) == CONTENT_STATUS_DONE;
}

void myos_page_prepare(struct html_content *c)
{
	struct roots roots = { { NULL, NULL } };
	int width = FIXTOINT(c->media.width), height = FIXTOINT(c->media.height);
	uint64_t key = 14695981039346656037u;
	struct myos_page *p;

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
	for (unsigned int i = STYLESHEET_START; i < c->stylesheet_count; i++)
		if (usable(&c->stylesheets[i]))
			nscss_collect_vars(c->stylesheets[i].sheet, p->vars);
	for (unsigned int i = STYLESHEET_START; i < c->stylesheet_count; i++)
		if (usable(&c->stylesheets[i]) && nscss_uses_vars(c->stylesheets[i].sheet)) {
			css_stylesheet *mine = nscss_page_sheet(c->stylesheets[i].sheet, p->vars, &p->sheets, &p->sheet_count);
			if (mine != NULL)
				p->versions[p->version_count++] = (struct version){ c->stylesheets[i].sheet, mine };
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
			return c->myos_page->versions[i].mine;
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
