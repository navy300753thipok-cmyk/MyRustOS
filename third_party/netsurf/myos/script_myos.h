/* script_myos.h - what modern.js needs from the browser: loading, modules, boxes, events (see script_myos.c) */
#ifndef SCRIPT_MYOS_H
#define SCRIPT_MYOS_H

#include <stdbool.h>
#include <stddef.h>

struct myos_js;
struct myos_js_engine;
struct html_content;
struct dom_node;
struct dom_event;
struct nsurl;

/* dukky.c */
void myos_script_setup(struct myos_js_engine *engine);
void myos_script_page(struct myos_js *ctx, void *window, void *document);	/* before modern.js runs */
void myos_script_leave(struct myos_js *ctx);		/* the user goes away: last events, loading stops */
void myos_script_page_end(struct myos_js *ctx);
void myos_script_load(struct myos_js *ctx);		/* the page is read */
void myos_script_error(struct myos_js *ctx, const char *text, const char *file);
/* import(...) of a classic script or module -> a call of ours. NULL = nothing to change, else free() it */
char *myos_script_rewrite(struct myos_js *ctx, const char *text, size_t length, const char *url, size_t *out);
/* a new object for a node is on the stack: give it the prototype modern.js made for this tag */
void myos_script_node(struct myos_js *ctx, struct dom_node *node);

/* script.c */
void myos_script_current(struct html_content *c, struct dom_node *script);
void myos_script_import_map(struct html_content *c, const char *text, size_t length);
/* <script type="module">: url = its address, or text (then url is NULL) */
void myos_script_module(struct html_content *c, struct dom_node *script, struct nsurl *url, const char *text, size_t length);
void myos_script_run_modules(struct html_content *c);	/* the page is read: those that are there */

/* events, all of them do nothing when the page has no scripts */
void myos_script_fire(struct html_content *c, struct dom_node *node, const char *type);	/* "load", "error" ... at once */
void myos_script_later(struct html_content *c, struct dom_node *node, const char *type);	/* the same, from the main loop */
/* returns false when a script prevented what usually follows */
bool myos_script_mouse(struct html_content *c, struct dom_node *node, const char *type, int x, int y, unsigned modifiers);
bool myos_script_submit(struct html_content *c, struct dom_node *form, struct dom_node *button);
/* a click that means nothing to NetSurf: labels, summaries, buttons of forms made by scripts */
void myos_script_clicked(struct html_content *c, struct dom_node *node);
/* a link was clicked; true = a script side address (only #... changes), nothing to load */
bool myos_script_hash(struct html_content *c, struct nsurl *url);

#endif
