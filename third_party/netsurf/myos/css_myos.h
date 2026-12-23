/* css_myos.h - rewrites modern CSS into what LibCSS understands (see css_myos.c) */
#ifndef CSS_MYOS_H
#define CSS_MYOS_H

#include <stdbool.h>
#include <stddef.h>

struct myos_css;	/* one style sheet, taken apart */
struct myos_vars;	/* the custom properties (--name) of one page */

/* the value of an attribute of <html> (which = 0) or <body> (1): "" as name asks for the tag name.
 * Returns false when there is no such attribute. */
typedef bool (*myos_attribute_fn)(void *pw, int which, const char *name, size_t name_len, char *out, size_t room);

struct myos_css *myos_css_parse(const char *text, size_t length);
void myos_css_free(struct myos_css *css);
bool myos_css_uses_vars(const struct myos_css *css);
/* how much of the text of myos_css_write() are the @import lines at its start */
size_t myos_css_imports_size(const struct myos_css *css);

struct myos_vars *myos_vars_new(myos_attribute_fn attribute, void *pw, int width, int height);
void myos_vars_free(struct myos_vars *vars);
/* sheets are added in the order of the cascade and must stay alive as long as vars */
void myos_vars_add(struct myos_vars *vars, const struct myos_css *css);
/* all sheets are written: from now on only myos_css_inline() uses vars, and the sheets may go */
void myos_vars_settle(struct myos_vars *vars);

/* text for LibCSS, free() it. vars may be NULL (a sheet without var()) */
char *myos_css_write(const struct myos_css *css, const struct myos_vars *vars, size_t *length);
/* the same for the text of a style="" attribute */
char *myos_css_inline(const char *text, size_t length, const struct myos_vars *vars, size_t *out_length);

/* the rewritten text of a sheet needs the viewport for calc(100vw - ...) */
void myos_css_viewport(int width, int height);

unsigned long long myos_vars_hash(const struct myos_vars *vars);
struct myos_face_rule { const char *base; const char *text[5]; size_t length[5]; }; /* font-family, src, font-weight, font-style, unicode-range */
void myos_css_faces(const struct myos_css *css, const char *base, void (*found)(void *pw, const struct myos_face_rule *rule), void *pw);
void myos_css_live(const struct myos_css *css, void (*found)(void *pw, const char *text, size_t length, bool shows, int kind), void *pw);
char *myos_css_variable(const char *name, size_t length, const struct myos_vars *vars);
/* matchMedia() and CSS.supports() */
bool myos_css_media(const char *query, size_t length);
bool myos_css_supports(const char *text, size_t length);

/* any CSS colour -> 0xAARRGGBB */
bool myos_css_color(const char *text, size_t length, unsigned *argb);

#endif
