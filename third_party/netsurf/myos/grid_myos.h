/* grid_myos.h - display: grid, and what else NetSurf's layout has no property for (see grid_myos.c) */
#ifndef GRID_MYOS_H
#define GRID_MYOS_H

#include <stdbool.h>
#include <libcss/libcss.h>

struct box;
struct html_content;

/* the next length in *text ("4px", "1.5em", "50%"), in device pixels; percent = what 100% is.
 * Moves *text past it. false = there is none (nothing is moved) */
bool myos_length(const char **text, const css_computed_style *style, const css_unit_ctx *ctx, int percent, int *px);
/* the text of a -myos-* property, NULL = not set */
const char *myos_text(const css_computed_style *style, enum css_properties_e property);
/* the four corner radii in px (top left, top right, bottom right, bottom left); false = all 0 */
bool myos_radii(const css_computed_style *style, const css_unit_ctx *ctx, int width, int height, int radius[4]);
/* row-gap and column-gap */
void myos_gaps(const css_computed_style *style, const css_unit_ctx *ctx, int width, int *row, int *column);
/* aspect-ratio as width / height, 0 = none */
float myos_ratio(const css_computed_style *style);

bool myos_is_grid(const struct box *box);
bool myos_layout_grid(struct box *grid, int available_width, struct html_content *content);
/* the narrowest and widest a grid wants to be (without its own padding); its children are measured already */
void myos_minmax_grid(struct box *grid, struct html_content *content, int *min, int *max);

/* layout_flex.c: lays out one item whose width is set */
bool myos_layout_item(struct box *b, int available_width, struct html_content *content);

#endif
