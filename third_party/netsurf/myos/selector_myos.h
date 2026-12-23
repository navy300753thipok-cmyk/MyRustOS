/* selector_myos.h - CSS selectors for scripts: querySelector(), matches() (see selector_myos.c) */
#ifndef SELECTOR_MYOS_H
#define SELECTOR_MYOS_H

#include <stdbool.h>
#include <stddef.h>
#include <dom/dom.h>

struct myos_selector;
/* NULL = not a selector we know. The result stays ours: it is kept for the next time and may go at the next call */
const struct myos_selector *myos_selector(const char *text, size_t length);
/* the same, but the caller frees it */
struct myos_selector *myos_selector_make(const char *text, size_t length);
void myos_selector_free(struct myos_selector *s);
/* scope = what :scope means, the element or document the search started from */
bool myos_selector_matches(const struct myos_selector *s, dom_node *element, dom_node *scope);

#endif
