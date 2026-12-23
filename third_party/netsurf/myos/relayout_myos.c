/*
 * My Rust OS: lay a page out again after a script changed it.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * NetSurf builds its box tree (what is drawn) from the DOM once, when a page has loaded, so
 * anything a script changes later never shows. Here every DOM change asks for a rebuild:
 * html_relayout_request() schedules one, several changes in a row share it, and the pause
 * between two rebuilds grows with their cost, so a busy page cannot eat the whole CPU.
 *
 * Kept over a rebuild: form controls (typed text, caret, focus) and fetched images.
 * Iframes keep their browser windows: each is given the new box of the same address. When there were none
 * yet, the ones a script added get theirs now; later there is room for 16 more.
 * Not handled: pages with frames or embedded HTML objects (they stay as loaded),
 * because browser windows point into their box trees.
 */
#include <nsutils/time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "utils/corestrings.h"
#include "utils/log.h"
#include "utils/talloc.h"
#include "utils/nsurl.h"
#include "netsurf/content.h"
#include "netsurf/browser_window.h"
#include "netsurf/mouse.h"
#include "netsurf/window.h"
#include "netsurf/misc.h"
#include "content/hlcache.h"
#include "content/textsearch.h"
#include "css/select.h"
#include "desktop/browser_private.h"
#include "desktop/frames.h"
#include "desktop/gui_internal.h"
#include "desktop/selection.h"
#include "desktop/textarea.h"
#include "html/html.h"
#include "html/private.h"
#include "html/box.h"
#include "html/box_construct.h"
#include "html/box_inspect.h"
#include "html/box_manipulate.h"
#include "html/css.h"
#include "myos/csspage_myos.h"
#include "html/form_internal.h"
#include "html/imagemap.h"
#include "html/interaction.h"
#include "html/object.h"

#define SOON_MS 30
#define BUSY_MS 100

static bool converted_ok;

static void converted(html_content *c, bool success)
{
	converted_ok = success;
}

static bool has_html_object(html_content *c)
{
	struct content_html_object *o;
	for (o = c->object_list; o != NULL; o = o->next) {
		if (o->content != NULL && o->box != NULL && content_get_type(o->content) == CONTENT_HTML)
			return true;
	}
	return false;
}

/* Forget what the old layout stored on the nodes; collect controls that belong to no form. */
static void prepare_nodes(dom_node *root)
{
	dom_node *n = dom_node_ref(root), *next;

	while (n != NULL) {
		dom_node_type type = 0;
		void *old;

		dom_node_get_node_type(n, &type);
		if (type == DOM_ELEMENT_NODE) {
			struct box *box = box_for_node(n);
			if (box != NULL) {
				struct form_control *g = box->gadget;
				if (g != NULL && g->form == NULL && g->node == n) {
					g->next = html_forms_loose;
					html_forms_loose = g;
				}
				dom_node_set_user_data(n, corestring_dom___ns_key_box_node_data, NULL, NULL, &old);
			}
			nscss_forget_node(n);
		}

		/* next node in document order */
		next = NULL;
		dom_node_get_first_child(n, &next);
		while (next == NULL && n != root) {
			dom_node *parent = NULL;
			dom_node_get_next_sibling(n, &next);
			if (next != NULL)
				break;
			dom_node_get_parent_node(n, &parent);
			dom_node_unref(n);
			n = parent;
			if (n == NULL)
				return;
		}
		dom_node_unref(n);
		n = next;
	}
}

static void free_object(html_content *c, struct content_html_object *o)
{
	if (o->content != NULL) {
		if (o->box != NULL && content_get_status(o->content) != CONTENT_STATUS_DONE)
			c->base.active--;
		hlcache_handle_release(o->content);
	}
	if (o->url != NULL)
		nsurl_unref(o->url);
	free(o);
	c->num_objects--;
}

/* the windows of the iframes point at boxes: show them the new ones. old = the list they were made from */
static void move_iframes(html_content *c, struct content_html_iframe *old)
{
	struct browser_window *bw = c->bw;
	struct content_html_iframe *cur;

	if (bw == NULL || bw->iframes == NULL)
		return;
	for (int i = 0; i < bw->iframe_count; i++) {
		struct browser_window *w = &bw->iframes[i];
		struct box *box = NULL;
		nsurl *want = NULL;

		for (cur = old; cur != NULL; cur = cur->next)
			if (cur->box == w->box)
				want = cur->url;
		for (cur = c->iframe; cur != NULL && want != NULL; cur = cur->next) {
			if (cur->box->iframe == NULL && cur->url != NULL &&
			    nsurl_compare(cur->url, want, NSURL_COMPLETE)) {
				box = cur->box;
				break;
			}
		}
		if (box == NULL) { /* taken out of the page: a box that is nowhere */
			box = box_create(NULL, NULL, false, NULL, NULL, NULL, NULL, c->bctx);
			if (box == NULL)
				abort();
			box->type = BOX_NONE;
			box->width = box->height = 0;
			box->parent = c->layout;
		}
		w->box = box;
		box->iframe = w;
	}
}

/* after the layout: where the iframes are now */
static void place_iframes(html_content *c)
{
	struct browser_window *bw = c->bw;
	struct rect r;

	if (bw == NULL || bw->current_content == NULL ||
	    hlcache_handle_get_content(bw->current_content) != &c->base)
		return;
	if (bw->iframes == NULL) {
		if (c->iframe != NULL && c->base.status == CONTENT_STATUS_DONE)
			browser_window_create_iframes(bw);
		return;
	}
	for (int i = 0; i < bw->iframe_count; i++) {
		box_bounds(bw->iframes[i].box, &r);
		browser_window_set_position(&bw->iframes[i], r.x0, r.y0);
		browser_window_set_dimensions(&bw->iframes[i], r.x1 - r.x0, r.y1 - r.y0);
	}
	browser_window_recalculate_iframes(bw);
	for (struct content_html_iframe *cur = c->iframe; cur != NULL; cur = cur->next)
		if (cur->box->iframe == NULL && !browser_window_add_iframe(bw, cur))
			break;
}

static void relayout(void *p)
{
	html_content *c = p;
	uint64_t start, end, sheets, boxes;
	dom_node *root = NULL;
	css_select_ctx *new_ctx = NULL, *old_ctx;
	int *old_bctx;
	struct content_html_iframe *old_iframe;
	struct box *old_layout;
	struct content_html_object *o, *next, *keep = NULL;
	struct form *f;
	struct form_control *g, *focus = NULL, *selected = NULL;
	int caret = 0;

	c->relayout_pending = false;
	if (c->aborted || c->frameset != NULL || has_html_object(c))
		return;
	/* not now: still loading, or the user is in the middle of something that points at boxes */
	if ((c->base.status != CONTENT_STATUS_READY && c->base.status != CONTENT_STATUS_DONE) ||
	    c->base.locked || c->box_conversion_context != NULL || !c->had_initial_layout ||
	    c->reflowing || c->layout == NULL ||
	    c->drag_type != HTML_DRAG_NONE || c->visible_select_menu != NULL) {
		c->relayout_pending = true;
		guit->misc->schedule(BUSY_MS, relayout, c);
		return;
	}
	if (dom_document_get_document_element(c->document, (void *)&root) != DOM_NO_ERR || root == NULL)
		return;
	nsu_getmonotonic_ms(&start);
	/* style sheets may have changed too */
	if (html_css_new_selection_context(c, &new_ctx) != NSERROR_OK) {
		dom_node_unref(root);
		return;
	}
	nsu_getmonotonic_ms(&sheets);
	c->relayout_running = true;

	if (c->base.textsearch.context != NULL) { /* its matches point at boxes */
		content_textsearch_destroy(c->base.textsearch.context);
		c->base.textsearch.context = NULL;
	}
	if (c->focus_type == HTML_FOCUS_TEXTAREA && c->focus_owner.textarea != NULL)
		focus = c->focus_owner.textarea->gadget;
	if (c->selection_type == HTML_SELECTION_TEXTAREA && c->selection_owner.textarea != NULL)
		selected = c->selection_owner.textarea->gadget;
	if (focus != NULL && focus->data.text.ta != NULL)
		caret = textarea_caret_index(focus->data.text.ta);

	html_forms_loose = NULL;
	prepare_nodes(root);
	for (f = c->forms; f != NULL; f = f->prev)
		for (g = f->controls; g != NULL; g = g->next)
			g->box = NULL;
	for (g = html_forms_loose; g != NULL; g = g->next)
		g->box = NULL;
	if (focus != NULL)
		focus->box = NULL;
	if (selected != NULL)
		selected->box = NULL;

	old_ctx = c->select_ctx;
	old_bctx = c->bctx;
	old_layout = c->layout;
	old_iframe = c->iframe;
	c->iframe = NULL;
	c->select_ctx = new_ctx;
	c->bctx = NULL;
	for (o = c->object_list, c->object_list = NULL; o != NULL; o = next) {
		next = o->next;
		if (o->box == NULL) { /* prefetched, belongs to no box */
			o->next = keep;
			keep = o;
		} else { /* html_fetch_object() takes from here first */
			o->next = c->relayout_objects;
			c->relayout_objects = o;
		}
	}
	c->object_list = keep;

	converted_ok = false;
	if (dom_to_box_now(root, c, converted) != NSERROR_OK)
		converted_ok = false;
	nsu_getmonotonic_ms(&boxes);
	dom_node_unref(root);
	css_select_ctx_destroy(old_ctx);

	/* controls whose element is no longer shown */
	while ((g = html_forms_loose) != NULL) {
		html_forms_loose = g->next;
		g->next = NULL;
		if (g == focus)
			focus = NULL;
		if (g == selected)
			selected = NULL;
		/* the old box still points at it, but that box is freed below without looking */
		if (converted_ok)
			form_free_control(g);
	}

	if (!converted_ok) {
		/* out of memory: keep showing the old page, and keep both trees alive */
		if (c->bctx != NULL)
			talloc_steal(old_bctx, c->bctx);
		c->iframe = old_iframe;
		c->bctx = old_bctx;
		c->layout = old_layout;
		while ((o = c->relayout_objects) != NULL) {
			c->relayout_objects = o->next;
			o->next = c->object_list;
			c->object_list = o;
		}
		c->relayout_running = false;
		c->relayout_pending = true; /* never again for this page */
		return;
	}

	while ((o = c->relayout_objects) != NULL) {
		c->relayout_objects = o->next;
		free_object(c, o);
	}
	imagemap_destroy(c);
	c->imagemaps = NULL;
	imagemap_extract(c);
	move_iframes(c, old_iframe);
	if (old_iframe != NULL)
		html_destroy_iframe(old_iframe);

	/* move focus and selection to the new boxes */
	if (c->focus_type == HTML_FOCUS_TEXTAREA) {
		if (focus != NULL && focus->box != NULL) {
			c->focus_owner.textarea = focus->box;
		} else {
			focus = NULL;
			c->focus_type = HTML_FOCUS_SELF;
			c->focus_owner.self = true;
		}
	}
	if (c->selection_type == HTML_SELECTION_TEXTAREA) {
		if (selected != NULL && selected->box != NULL) {
			c->selection_owner.textarea = selected->box;
		} else {
			c->selection_type = HTML_SELECTION_NONE;
			c->selection_owner.none = true;
		}
	} else if (c->selection_type == HTML_SELECTION_SELF) {
		selection_clear(c->sel, false);
		c->selection_type = HTML_SELECTION_NONE;
		c->selection_owner.none = true;
	}

	talloc_free(old_bctx);

	content__reformat(&c->base, false, c->base.available_width, c->base.available_height);
	place_iframes(c);
	if (focus != NULL && focus->data.text.ta != NULL)
		textarea_set_caret(focus->data.text.ta, caret);
	if (c->base.status == CONTENT_STATUS_READY && c->base.active == 0)
		content_set_done(&c->base);

	c->relayout_running = false;
	nsu_getmonotonic_ms(&end);
	c->relayout_cost = (unsigned int)(end - start);
	if (c->relayout_cost > 300) /* see main_myos.c */
		fprintf(stderr, "layout took %u ms (%u for the sheets, %u for the boxes)\n", c->relayout_cost, (unsigned int)(sheets - start), (unsigned int)(boxes - sheets));
}

/* does one of the elements that changed matter to a rule? */
static void live(html_content *c, dom_node *node, int kind, bool *any, bool *shows)
{
	dom_node_type type = 0;
	if (!*shows && node != NULL && dom_node_get_node_type(node, &type) == DOM_NO_ERR && type == DOM_ELEMENT_NODE)
		myos_page_live(c, node, kind, any, shows);
}

static void live_changed(html_content *c, bool any, bool shows)
{
	/* a page that takes long is not laid out again for a colour, but a menu must open */
	if (shows || (any && c->relayout_cost < 150))
		html_relayout_request(c);
}

void html_hover(html_content *c, dom_node *node)
{
	void *before[64];
	int count = c->hover_count;
	bool any = false, shows = false;

	if ((count > 0 ? c->hover_chain[0] : NULL) == node)
		return;
	memcpy(before, c->hover_chain, sizeof(before));
	c->hover_count = 0;
	if (node != NULL)
		dom_node_ref(node);
	while (node != NULL) {
		dom_node *up = NULL;
		if (c->hover_count == 64) {
			dom_node_unref(node);
			break;
		}
		c->hover_chain[c->hover_count++] = node;
		dom_node_get_parent_node(node, &up);
		node = up;
	}
	for (int i = 0; i < count; i++) {
		bool still = false;
		for (int k = 0; k < c->hover_count && !still; k++)
			still = c->hover_chain[k] == before[i];
		if (!still && c->hover_count > 0)
			live(c, before[i], 0, &any, &shows);
	}
	for (int k = 0; k < c->hover_count; k++) {
		bool was = false;
		for (int i = 0; i < count && !was; i++)
			was = c->hover_chain[k] == before[i];
		if (!was)
			live(c, c->hover_chain[k], 0, &any, &shows);
	}
	for (int i = 0; i < count; i++)
		dom_node_unref((dom_node *)before[i]);
	live_changed(c, any, shows);
}

void html_focus(html_content *c, dom_node *node)
{
	dom_node *before = c->focus_node;
	bool any = false, shows = false;

	if (before == node)
		return;
	c->focus_node = node != NULL ? dom_node_ref(node) : NULL;
	live(c, before, 1, &any, &shows);
	live(c, node, 1, &any, &shows);
	if (before != NULL)
		dom_node_unref(before);
	live_changed(c, any, shows);
}

void html_relayout_request(html_content *c)
{
	if (c->relayout_pending || c->relayout_running)
		return;
	/* before the first box tree is started, the change is simply part of the page */
	if (c->box_conversion_context == NULL && c->layout == NULL)
		return;
	c->relayout_pending = true;
	guit->misc->schedule(SOON_MS + 3 * c->relayout_cost, relayout, c);
}

void html_relayout_cancel(html_content *c)
{
	guit->misc->schedule(-1, relayout, c);
	c->relayout_pending = true; /* no new requests while the page is torn down */
}
