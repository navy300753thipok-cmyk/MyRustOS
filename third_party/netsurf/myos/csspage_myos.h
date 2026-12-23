/* csspage_myos.h - modern CSS for one page (see csspage_myos.c) */
#ifndef CSSPAGE_MYOS_H
#define CSSPAGE_MYOS_H

#include <stddef.h>
#include <libcss/libcss.h>

struct html_content;
struct hlcache_handle;

/* call before a selection context is made: collects the custom properties of all sheets of the page */
void myos_page_prepare(struct html_content *c);
/* the page's own version of a sheet, NULL = the shared one is fine */
css_stylesheet *myos_page_sheet(struct html_content *c, struct hlcache_handle *sheet);
/* the text of a style="" attribute for LibCSS, free() it */
char *myos_page_inline(struct html_content *c, const char *text, size_t length, size_t *size);
struct html_stylesheet;
struct dom_node;
/* does a rule with :hover (kind 0) or :focus (1) care about this element? shows = it may make something appear */
void myos_page_live(struct html_content *c, struct dom_node *node, int kind, bool *any, bool *shows);
/* free() it */
unsigned int *myos_sheet_order(struct html_content *c);
bool myos_sheet_in_page(const struct html_stylesheet *s);
char *myos_page_variable(struct html_content *c, const char *name, size_t length);
void myos_page_free(struct html_content *c);

#endif
