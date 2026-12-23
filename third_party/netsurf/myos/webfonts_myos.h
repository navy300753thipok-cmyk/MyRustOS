/* webfonts_myos.h - @font-face: which font file a text wants (My Rust OS port of NetSurf; GPL v2 like NetSurf) */
#ifndef MYOS_WEBFONTS_H
#define MYOS_WEBFONTS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <libwapcaplet/libwapcaplet.h>

struct html_content;
struct webfont;

/* the @font-face rules of a page: begin, one add for each rule, end. They replace the ones it had */
struct myos_face_rule; /* css_myos.h */
void webfonts_begin(struct html_content *c);
void webfonts_add(void *page, const struct myos_face_rule *rule);
void webfonts_end(struct html_content *c);
void webfonts_forget(struct html_content *c);

/* a number for a list of font names that stays right when the style it came from is gone. 0 = no web font can match */
int webfonts_stack(lwc_string *const *families);

struct webfonts_pick { const struct webfont *font; unsigned id; int letter; bool bold, slant; }; /* bold, slant: to be made by us */
/* the font for this character; false = use our own. Starts loading a font the first time it is needed */
bool webfonts_pick(int stack, int weight, bool italic, uint32_t character, struct webfonts_pick *pick);
bool webfonts_ready(int stack, int weight, bool italic);

#endif
