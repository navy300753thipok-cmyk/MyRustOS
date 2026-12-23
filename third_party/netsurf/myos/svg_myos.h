/* svg_myos.h - SVG pictures in pages (see svg_myos.c) */
#ifndef SVG_MYOS_H
#define SVG_MYOS_H

#include <stdbool.h>
#include <dom/dom.h>

struct nsurl;
struct box;

/* is this an <svg> element of the page? */
bool myos_svg_is(struct dom_node *n);
/* the element as a data: address that can be loaded like any picture; NULL = not possible */
struct nsurl *myos_svg_url(struct dom_node *n, const struct box *box);
nserror myos_svg_init(void);

#endif
