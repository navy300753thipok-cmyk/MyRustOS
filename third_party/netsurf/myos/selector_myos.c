/*
 * My Rust OS: CSS selectors for scripts.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself.
 *
 * LibCSS matches selectors only while it styles a page, so this is a small matcher of its own:
 *   list     a, b, c                    any of them
 *   complex  div > p.big + a            read from right to left, going up and back in the page
 *   compound p.big[lang]:not(.x)        everything must be true for one element
 */
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <ctype.h>

#include "utils/corestrings.h"
#include "myos/selector_myos.h"

enum kind { ANY, TAG, ID, CLASS, ATTRIBUTE, FIRST, LAST, NTH, NTH_LAST, EMPTY, ROOT, SCOPE, IS, NOT, HAS, CHECKED, DISABLED, ENABLED,
	REQUIRED, OPTIONAL, LINK, NEVER };

struct simple {
	struct simple *next;
	enum kind kind;
	bool of_type, no_case;
	char op;		/* 0 there, = ~ | ^ $ * */
	int a, b;		/* every a-th, starting at b */
	dom_string *name;
	lwc_string *word;
	char *value;
	struct myos_selector *inner;
};

struct compound { struct compound *before; char relation; struct simple *first; };	/* relation to "before" */

struct myos_selector { struct myos_selector *next; struct compound *last; char first_relation; };

struct reader { const char *p, *end; int depth; bool bad; };

/* ---------- reading ---------- */

static void free_selector(struct myos_selector *s)
{
	while (s != NULL) {
		struct myos_selector *next = s->next;
		while (s->last != NULL) {
			struct compound *c = s->last;
			s->last = c->before;
			while (c->first != NULL) {
				struct simple *q = c->first;
				c->first = q->next;
				if (q->name != NULL) dom_string_unref(q->name);
				if (q->word != NULL) lwc_string_unref(q->word);
				free(q->value);
				free_selector(q->inner);
				free(q);
			}
			free(c);
		}
		free(s);
		s = next;
	}
}

static bool space(char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f'; }
static void skip_space(struct reader *r) { while (r->p < r->end && space(*r->p)) r->p++; }
static char peek(struct reader *r) { return r->p < r->end ? *r->p : 0; }

static size_t put_utf8(char *out, unsigned c)
{
	if (c == 0 || c > 0x10FFFF || (c >= 0xD800 && c < 0xE000)) c = 0xFFFD;
	if (c < 0x80) { out[0] = c; return 1; }
	if (c < 0x800) { out[0] = 0xC0 | c >> 6; out[1] = 0x80 | (c & 63); return 2; }
	if (c < 0x10000) { out[0] = 0xE0 | c >> 12; out[1] = 0x80 | (c >> 6 & 63); out[2] = 0x80 | (c & 63); return 3; }
	out[0] = 0xF0 | c >> 18; out[1] = 0x80 | (c >> 12 & 63); out[2] = 0x80 | (c >> 6 & 63); out[3] = 0x80 | (c & 63);
	return 4;
}

/* a name (quote = 0) or the rest of a string. Escapes never get longer than what they came from, except \0 -> 3 bytes */
static char *word(struct reader *r, char quote)
{
	char *out = malloc((size_t)(r->end - r->p) * 2 + 4);
	size_t n = 0;
	const char *start = r->p;
	if (out == NULL) { r->bad = true; return NULL; }
	while (r->p < r->end) {
		unsigned char c = *r->p;
		if (c == '\\' && r->p + 1 < r->end) {
			r->p++;
			if (isxdigit((unsigned char)*r->p)) {
				unsigned v = 0;
				for (int i = 0; i < 6 && r->p < r->end && isxdigit((unsigned char)*r->p); i++, r->p++)
					v = v * 16 + (isdigit((unsigned char)*r->p) ? *r->p - '0' : (*r->p | 32) - 'a' + 10);
				if (r->p < r->end && space(*r->p)) r->p++;
				n += put_utf8(out + n, v);
			} else if (*r->p == '\n') {
				r->p++;
			} else {
				out[n++] = *r->p++;
			}
			continue;
		}
		if (quote ? c == quote : !(isalnum(c) || c == '-' || c == '_' || c >= 0x80)) break;
		out[n++] = c;
		r->p++;
	}
	if (quote) {
		if (peek(r) == quote) r->p++;
		else r->bad = true;
	} else if (n == 0 || (isdigit((unsigned char)start[0]))) {
		r->bad = true;
	}
	out[n] = 0;
	return out;
}

static struct myos_selector *read_list(struct reader *r, bool relative);

static struct simple *add(struct simple ***end, enum kind kind)
{
	struct simple *q = calloc(1, sizeof(*q));
	if (q == NULL) return NULL;
	q->kind = kind;
	**end = q;
	*end = &q->next;
	return q;
}

static void to_name(struct simple *q, char *text, bool lower)
{
	if (text == NULL) return;
	if (lower) for (char *p = text; *p != 0; p++) *p = tolower((unsigned char)*p);
	if (dom_string_create_interned((const uint8_t *)text, strlen(text), &q->name) != DOM_NO_ERR) q->name = NULL;
	free(text);
}

/* 2n+1, odd, -n+3, 5 */
static bool read_nth(struct reader *r, struct simple *q)
{
	int sign = 1, v = 0;
	bool digits = false;
	skip_space(r);
	size_t left = r->end - r->p;
	if (left >= 3 && strncasecmp(r->p, "odd", 3) == 0) { r->p += 3; q->a = 2; q->b = 1; return true; }
	if (left >= 4 && strncasecmp(r->p, "even", 4) == 0) { r->p += 4; q->a = 2; q->b = 0; return true; }
	if (peek(r) == '+' || peek(r) == '-') sign = *r->p++ == '-' ? -1 : 1;
	while (isdigit((unsigned char)peek(r))) { if (v < 100000000) v = v * 10 + *r->p - '0'; r->p++; digits = true; }
	if ((peek(r) | 32) != 'n') { q->a = 0; q->b = sign * v; return digits; }
	r->p++;
	q->a = sign * (digits ? v : 1);
	q->b = 0;
	skip_space(r);
	if (peek(r) == '+' || peek(r) == '-') {
		sign = *r->p++ == '-' ? -1 : 1;
		skip_space(r);
		if (!isdigit((unsigned char)peek(r))) return false;
		for (v = 0; isdigit((unsigned char)peek(r)); r->p++) if (v < 100000000) v = v * 10 + *r->p - '0';
		q->b = sign * v;
	}
	return true;
}

static void read_pseudo(struct reader *r, struct simple ***end)
{
	static const struct { const char *name; enum kind kind; bool of_type; } plain[] = {
		{ "first-child", FIRST, false }, { "last-child", LAST, false }, { "first-of-type", FIRST, true }, { "last-of-type", LAST, true },
		{ "empty", EMPTY }, { "root", ROOT }, { "scope", SCOPE }, { "checked", CHECKED }, { "disabled", DISABLED }, { "enabled", ENABLED },
		{ "required", REQUIRED }, { "optional", OPTIONAL }, { "link", LINK }, { "any-link", LINK }, { "defined", ANY },
		{ "hover", NEVER }, { "active", NEVER }, { "focus", NEVER }, { "focus-within", NEVER }, { "focus-visible", NEVER }, { "visited", NEVER },
		{ "target", NEVER }, { "indeterminate", NEVER }, { "placeholder-shown", NEVER }, { "autofill", NEVER }, { "-webkit-autofill", NEVER },
		{ "fullscreen", NEVER }, { "modal", NEVER }, { "popover-open", NEVER }, { "invalid", NEVER }, { "user-invalid", NEVER }, { "host", NEVER },
		{ "before", NEVER }, { "after", NEVER }, { "read-write", NEVER }, { "read-only", ANY }, { "valid", ANY },
	};
	if (peek(r) == ':') { /* ::before is no element */
		r->p++;
		free(word(r, 0));
		if (peek(r) == '(') r->bad = true;
		add(end, NEVER);
		return;
	}
	char *name = word(r, 0);
	if (name == NULL) return;
	if (peek(r) != '(') {
		bool found = false;
		if (strcasecmp(name, "only-child") == 0 || strcasecmp(name, "only-of-type") == 0) {
			struct simple *a = add(end, FIRST), *b = add(end, LAST);
			if (a != NULL && b != NULL) a->of_type = b->of_type = strlen(name) > 10;
			found = true;
		}
		for (size_t i = 0; !found && i < sizeof(plain) / sizeof(plain[0]); i++)
			if (strcasecmp(name, plain[i].name) == 0) {
				struct simple *q = add(end, plain[i].kind);
				if (q != NULL) q->of_type = plain[i].of_type;
				found = true;
			}
		if (!found) r->bad = true;
		free(name);
		return;
	}
	r->p++;
	bool last = strncasecmp(name, "nth-last-", 9) == 0;
	if (last || strncasecmp(name, "nth-", 4) == 0) {
		const char *rest = name + (last ? 9 : 4);
		struct simple *q = add(end, last ? NTH_LAST : NTH);
		if (q == NULL || (strcasecmp(rest, "child") != 0 && strcasecmp(rest, "of-type") != 0) || !read_nth(r, q)) r->bad = true;
		else {
			q->of_type = strcasecmp(rest, "of-type") == 0;
			skip_space(r);
			if (r->end - r->p > 3 && strncasecmp(r->p, "of", 2) == 0 && space(r->p[2])) { r->p += 3; q->inner = read_list(r, false); }
		}
	} else if (strcasecmp(name, "not") == 0 || strcasecmp(name, "is") == 0 || strcasecmp(name, "where") == 0 || strcasecmp(name, "matches") == 0 ||
			strcasecmp(name, "-webkit-any") == 0 || strcasecmp(name, "has") == 0) {
		struct simple *q = add(end, strcasecmp(name, "not") == 0 ? NOT : strcasecmp(name, "has") == 0 ? HAS : IS);
		if (q != NULL && r->depth < 8) {
			r->depth++;
			q->inner = read_list(r, q->kind == HAS);
			r->depth--;
		} else {
			r->bad = true;
		}
	} else {
		r->bad = true;
	}
	skip_space(r);
	if (peek(r) == ')') r->p++;
	else r->bad = true;
	free(name);
}

static struct simple *read_compound(struct reader *r)
{
	struct simple *first = NULL, **end = &first, *q;
	while (r->p < r->end && !r->bad) {
		char c = *r->p;
		if (c == '*') {
			r->p++;
			if (peek(r) == '|') { r->p++; continue; } /* any namespace */
			add(&end, ANY);
		} else if (c == '#') {
			r->p++;
			char *w = NULL; /* ids may start with a digit here, pages do that */
			if (isdigit((unsigned char)peek(r))) r->bad = true;
			else w = word(r, 0);
			if ((q = add(&end, ID)) != NULL) to_name(q, w, false); else free(w);
		} else if (c == '.') {
			r->p++;
			char *w = word(r, 0);
			if (w != NULL && (q = add(&end, CLASS)) != NULL && lwc_intern_string(w, strlen(w), &q->word) != lwc_error_ok) q->word = NULL;
			free(w);
		} else if (c == '[') {
			r->p++;
			skip_space(r);
			if (peek(r) == '*' && r->p + 1 < r->end && r->p[1] == '|') r->p += 2;
			char *w = word(r, 0);
			if ((q = add(&end, ATTRIBUTE)) == NULL) { free(w); r->bad = true; break; }
			to_name(q, w, true);
			skip_space(r);
			if (peek(r) != ']' && peek(r) != 0) {
				q->op = *r->p++;
				if (q->op != '=') {
					if (strchr("~|^$*", q->op) == NULL || peek(r) != '=') { r->bad = true; break; }
					r->p++;
				}
				skip_space(r);
				c = peek(r);
				if (c == '"' || c == '\'') { r->p++; q->value = word(r, c); }
				else q->value = word(r, 0);
				skip_space(r);
				if ((peek(r) | 32) == 'i') { q->no_case = true; r->p++; }
				else if ((peek(r) | 32) == 's') r->p++;
				skip_space(r);
			}
			if (peek(r) == ']') r->p++;
			else r->bad = true;
		} else if (c == ':') {
			r->p++;
			read_pseudo(r, &end);
		} else if (first == NULL && (isalpha((unsigned char)c) || c == '\\' || c == '_' || c == '-' || (c & 0x80))) {
			char *w = word(r, 0);
			if (peek(r) == '|') { free(w); r->p++; continue; }
			if ((q = add(&end, TAG)) != NULL) to_name(q, w, true); else free(w);
		} else {
			break;
		}
	}
	if (first == NULL) r->bad = true;
	return first;
}

static struct myos_selector *read_list(struct reader *r, bool relative)
{
	struct myos_selector *list = NULL, **end = &list;
	do {
		struct myos_selector *s = calloc(1, sizeof(*s));
		if (s == NULL) { r->bad = true; break; }
		*end = s;
		end = &s->next;
		skip_space(r);
		char relation = ' ';
		if (relative && peek(r) != 0 && strchr(">+~", peek(r)) != NULL) { relation = *r->p++; skip_space(r); }
		s->first_relation = relation;
		for (;;) {
			struct compound *c = calloc(1, sizeof(*c));
			if (c == NULL) { r->bad = true; break; }
			c->before = s->last;
			c->relation = relation;
			s->last = c;
			c->first = read_compound(r);
			if (r->bad) break;
			bool gap = space(peek(r));
			skip_space(r);
			char n = peek(r);
			if (n == 0 || n == ',' || n == ')') break;
			if (n == '>' || n == '+' || n == '~') { relation = n; r->p++; skip_space(r); }
			else if (gap) relation = ' ';
			else { r->bad = true; break; }
		}
	} while (!r->bad && peek(r) == ',' && r->p++);
	return list;
}

#define KEPT 64
static struct { char *text; size_t length; struct myos_selector *s; } kept[KEPT];

const struct myos_selector *myos_selector(const char *text, size_t length)
{
	unsigned h = 5381;
	for (size_t i = 0; i < length; i++) h = h * 33 + (unsigned char)text[i];
	h %= KEPT;
	if (kept[h].text != NULL && kept[h].length == length && memcmp(kept[h].text, text, length) == 0)
		return kept[h].s;
	struct reader r = { text, text + length, 0, memchr(text, 0, length) != NULL };
	struct myos_selector *s = r.bad ? NULL : read_list(&r, false);
	skip_space(&r);
	if (r.bad || r.p != r.end) {
		free_selector(s);
		return NULL;
	}
	free(kept[h].text);
	free_selector(kept[h].s);
	kept[h].text = malloc(length + 1);
	if (kept[h].text != NULL) memcpy(kept[h].text, text, length);
	kept[h].length = length;
	kept[h].s = s;
	return s;
}

struct myos_selector *myos_selector_make(const char *text, size_t length)
{
	struct reader r = { text, text + length, 0, memchr(text, 0, length) != NULL };
	struct myos_selector *s = r.bad ? NULL : read_list(&r, false);
	skip_space(&r);
	if (r.bad || r.p != r.end) {
		free_selector(s);
		return NULL;
	}
	return s;
}

void myos_selector_free(struct myos_selector *s) { free_selector(s); }

/* ---------- matching ---------- */

static dom_node *element_from(dom_node *n, bool forward) /* n counts already, takes over the reference */
{
	while (n != NULL) {
		dom_node_type type = 0;
		dom_node *next = NULL;
		dom_node_get_node_type(n, &type);
		if (type == DOM_ELEMENT_NODE) return n;
		if (forward) dom_node_get_next_sibling(n, &next);
		else dom_node_get_previous_sibling(n, &next);
		dom_node_unref(n);
		n = next;
	}
	return NULL;
}

static dom_node *sibling(dom_node *n, bool forward)
{
	dom_node *next = NULL;
	if (forward) dom_node_get_next_sibling(n, &next);
	else dom_node_get_previous_sibling(n, &next);
	return element_from(next, forward);
}

static dom_node *parent(dom_node *n)
{
	dom_node *p = NULL;
	dom_node_type type = 0;
	dom_node_get_parent_node(n, &p);
	if (p == NULL) return NULL;
	dom_node_get_node_type(p, &type);
	if (type == DOM_ELEMENT_NODE) return p;
	dom_node_unref(p);
	return NULL;
}

static bool same_tag(dom_node *a, dom_node *b)
{
	dom_string *x = NULL, *y = NULL;
	dom_node_get_node_name(a, &x);
	dom_node_get_node_name(b, &y);
	bool r = x != NULL && y != NULL && dom_string_caseless_isequal(x, y);
	if (x != NULL) dom_string_unref(x);
	if (y != NULL) dom_string_unref(y);
	return r;
}

static bool is_tag(dom_node *n, const char *names) /* " INPUT SELECT " */
{
	dom_string *s = NULL;
	char name[24];
	bool r = false;
	dom_node_get_node_name(n, &s);
	if (s == NULL) return false;
	if (dom_string_byte_length(s) < sizeof(name) - 2) {
		size_t k = dom_string_byte_length(s);
		name[0] = ' ';
		for (size_t i = 0; i < k; i++) name[i + 1] = toupper((unsigned char)dom_string_data(s)[i]);
		name[k + 1] = ' ', name[k + 2] = 0;
		r = strstr(names, name) != NULL;
	}
	dom_string_unref(s);
	return r;
}

static bool has(dom_node *n, dom_string *name)
{
	bool r = false;
	dom_element_has_attribute(n, name, &r);
	return r;
}

static bool has_named(dom_node *n, const char *name)
{
	dom_string *s = NULL;
	if (dom_string_create((const uint8_t *)name, strlen(name), &s) != DOM_NO_ERR) return false;
	bool r = has(n, s);
	dom_string_unref(s);
	return r;
}

/* how many siblings that count stand before (after) this one, + 1 */
static int position(const struct simple *q, dom_node *n, bool forward, dom_node *scope)
{
	int place = 1;
	dom_node *s = sibling(n, forward);
	while (s != NULL) {
		if ((!q->of_type || same_tag(s, n)) && (q->inner == NULL || myos_selector_matches(q->inner, s, scope))) place++;
		dom_node *next = sibling(s, forward);
		dom_node_unref(s);
		s = next;
	}
	return place;
}

static bool text_matches(const struct simple *q, const char *have, size_t n)
{
	const char *want = q->value != NULL ? q->value : "";
	size_t w = strlen(want);
#define SAME(at) (q->no_case ? strncasecmp((at), want, w) == 0 : memcmp((at), want, w) == 0)
	switch (q->op) {
	case 0: return true;
	case '=': return n == w && SAME(have);
	case '^': return w > 0 && n >= w && SAME(have);
	case '$': return w > 0 && n >= w && SAME(have + n - w);
	case '|': return n >= w && SAME(have) && (n == w || have[w] == '-');
	case '*':
		for (size_t i = 0; w > 0 && i + w <= n; i++) if (SAME(have + i)) return true;
		return false;
	case '~':
		if (w == 0) return false;
		for (size_t i = 0; i < n;) {
			while (i < n && space(have[i])) i++;
			size_t s = i;
			while (i < n && !space(have[i])) i++;
			if (i - s == w && SAME(have + s)) return true;
		}
		return false;
	}
	return false;
}

/* the inside of :has(): some element below (or after) that matches */
static bool any_below(const struct myos_selector *s, dom_node *n)
{
	for (; s != NULL; s = s->next) {
		struct myos_selector one = *s;
		one.next = NULL;
		bool after = s->first_relation == '+' || s->first_relation == '~';
		dom_node *top = after ? sibling(n, true) : NULL, *c = NULL, *at;
		if (!after) {
			dom_node_get_first_child(n, &c);
			top = element_from(c, true);
		}
		while (top != NULL) { /* all elements in this tree */
			at = dom_node_ref(top);
			while (at != NULL) {
				if (myos_selector_matches(&one, at, n)) {
					dom_node_unref(at), dom_node_unref(top);
					return true;
				}
				c = NULL;
				dom_node_get_first_child(at, &c);
				dom_node *next = element_from(c, true);
				while (next == NULL && at != top) {
					next = sibling(at, true);
					if (next == NULL) {
						dom_node *up = parent(at);
						dom_node_unref(at);
						at = up;
						if (at == NULL) break;
					}
				}
				if (at != NULL) dom_node_unref(at);
				at = next;
			}
			dom_node *next = sibling(top, true);
			dom_node_unref(top);
			top = next;
		}
	}
	return false;
}

static bool simple_matches(const struct simple *q, dom_node *n, dom_node *scope)
{
	dom_string *s = NULL;
	dom_node *x = NULL;
	bool r = false;
	int d;

	switch (q->kind) {
	case ANY: return true;
	case NEVER: return false;
	case TAG:
		dom_node_get_node_name(n, &s);
		r = s != NULL && q->name != NULL && dom_string_caseless_isequal(s, q->name);
		break;
	case ID:
		dom_element_get_attribute(n, corestring_dom_id, &s);
		r = s != NULL && q->name != NULL && dom_string_isequal(s, q->name);
		break;
	case CLASS:
		if (q->word != NULL) dom_element_has_class(n, q->word, &r);
		return r;
	case ATTRIBUTE:
		if (q->name == NULL) return false;
		dom_element_get_attribute(n, q->name, &s);
		r = s != NULL && text_matches(q, dom_string_data(s), dom_string_byte_length(s));
		break;
	case FIRST: case LAST:
		if (q->of_type) return position(q, n, q->kind == LAST, scope) == 1;
		x = sibling(n, q->kind == LAST);
		if (x != NULL) dom_node_unref(x);
		return x == NULL;
	case NTH: case NTH_LAST:
		if (q->inner != NULL && !myos_selector_matches(q->inner, n, scope)) return false;
		d = position(q, n, q->kind == NTH_LAST, scope) - q->b;
		return q->a == 0 ? d == 0 : d % q->a == 0 && d / q->a >= 0;
	case EMPTY:
		dom_node_get_first_child(n, &x);
		r = true;
		while (x != NULL) {
			dom_node_type type = 0;
			dom_node *next = NULL;
			dom_node_get_node_type(x, &type);
			if (type != DOM_COMMENT_NODE) r = false;
			dom_node_get_next_sibling(x, &next);
			dom_node_unref(x);
			x = next;
		}
		return r;
	case ROOT:
		return is_tag(n, " HTML ");
	case SCOPE:
		return n == scope;
	case IS: return myos_selector_matches(q->inner, n, scope);
	case NOT: return !myos_selector_matches(q->inner, n, scope);
	case HAS: return any_below(q->inner, n);
	case CHECKED:
		if (is_tag(n, " INPUT ")) dom_html_input_element_get_checked((dom_html_input_element *)n, &r);
		else if (is_tag(n, " OPTION ")) dom_html_option_element_get_selected((dom_html_option_element *)n, &r);
		return r;
	case DISABLED: case ENABLED:
		return is_tag(n, " INPUT BUTTON SELECT TEXTAREA OPTION FIELDSET OPTGROUP ") && has_named(n, "disabled") == (q->kind == DISABLED);
	case REQUIRED: case OPTIONAL:
		if (!is_tag(n, " INPUT SELECT TEXTAREA ")) return false;
		return has_named(n, "required") == (q->kind == REQUIRED);
	case LINK:
		return is_tag(n, " A AREA ") && has(n, corestring_dom_href);
	}
	if (s != NULL) dom_string_unref(s);
	return r;
}

static bool compound_matches(const struct compound *c, dom_node *n, dom_node *scope)
{
	for (const struct simple *q = c->first; q != NULL; q = q->next)
		if (!simple_matches(q, n, scope)) return false;
	return true;
}

static bool complex_matches(const struct compound *c, dom_node *n, dom_node *scope, char first)
{
	if (!compound_matches(c, n, scope)) return false;
	if (c->before == NULL) {
		if (first == ' ') return true;
		/* :has(> x): how it stands to the element of :has() */
		dom_node *x = first == '>' ? parent(n) : sibling(n, false);
		bool r = false;
		while (x != NULL && !r) {
			r = x == scope;
			dom_node *next = first == '~' ? sibling(x, false) : NULL;
			dom_node_unref(x);
			x = next;
		}
		if (x != NULL) dom_node_unref(x);
		return r;
	}
	bool up = c->relation == ' ' || c->relation == '>', once = c->relation == '>' || c->relation == '+';
	dom_node *x = up ? parent(n) : sibling(n, false);
	while (x != NULL) {
		if (complex_matches(c->before, x, scope, first)) {
			dom_node_unref(x);
			return true;
		}
		dom_node *next = once ? NULL : up ? parent(x) : sibling(x, false);
		dom_node_unref(x);
		x = next;
	}
	return false;
}

bool myos_selector_matches(const struct myos_selector *s, dom_node *n, dom_node *scope)
{
	for (; s != NULL; s = s->next)
		if (s->last != NULL && complex_matches(s->last, n, scope, s->first_relation)) return true;
	return false;
}
