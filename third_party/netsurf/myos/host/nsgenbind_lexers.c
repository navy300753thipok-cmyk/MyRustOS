/* Hand-written scanners for nsgenbind (binding files and WebIDL files).
 * They replace nsgenbind-lexer.l and webidl-lexer.l so that the build does not need flex. */
#include <ctype.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "utils.h"

struct input { /* one open file, read completely into memory */
	char *text, *p;
	int line;
	bool line_start;
	char *filename;
	struct input *outer; /* the file that included this one */
};

static struct input *open_input(FILE *f, struct input *outer, const char *name)
{
	struct input *in = calloc(1, sizeof *in);
	size_t len = 0, cap = 65536, n;
	in->text = malloc(cap + 1);
	while ((n = fread(in->text + len, 1, cap - len, f)) > 0) {
		len += n;
		if (len == cap)
			in->text = realloc(in->text, (cap *= 2) + 1);
	}
	fclose(f);
	in->text[len] = 0;
	in->p = in->text;
	in->line = 1;
	in->line_start = true;
	in->outer = outer;
	in->filename = name ? strdup(name) : NULL;
	return in;
}

static char *dup(const char *from, const char *to)
{
	char *s = malloc(to - from + 1);
	memcpy(s, from, to - from);
	s[to - from] = 0;
	return s;
}

/* skip n characters, counting lines */
static void advance(struct input *in, size_t n)
{
	while (n--) {
		in->line_start = *in->p == '\n' || (in->line_start && isspace((unsigned char)*in->p));
		if (*in->p++ == '\n')
			in->line++;
	}
}

/* length of a comment at p, 0 if there is none. Same rule as the .l files: "*" + any character but "/" is a pair */
static size_t comment(const char *p)
{
	const char *s = p + 2;
	if (p[0] != '/' || p[1] != '*')
		return 0;
	while (*s) {
		if (*s != '*')
			s++;
		else if (s[1] == '/')
			return s + 2 - p;
		else if (s[1] == 0)
			break;
		else
			s += 2;
	}
	return 0;
}

/* #include "NAME" at the start of a line: returns NAME (malloc) and moves past the closing quote */
static char *include_name(struct input *in)
{
	const char *s = in->p + 8, *end;
	char *name;
	if (!in->line_start || strncmp(in->p, "#include", 8) != 0)
		return NULL;
	s += strspn(s, " \t");
	if (*s++ != '"' || (end = strpbrk(s, "\"\n")) == NULL || *end != '"')
		return NULL;
	name = dup(s, end);
	advance(in, end + 1 - in->p);
	return name;
}

struct keyword { const char *name; int token; };

static int keyword(const struct keyword *k, const char *name)
{
	for (; k->name; k++)
		if (strcmp(k->name, name) == 0)
			return k->token;
	return 0;
}

#ifdef LEX_WEBIDL
#include "webidl-parser.h"
int webidl__flex_debug;
static struct input *in;

static const struct keyword words[] = {
	{"boolean", TOK_BOOLEAN}, {"byte", TOK_BYTE}, {"octet", TOK_OCTET}, {"attribute", TOK_ATTRIBUTE},
	{"callback", TOK_CALLBACK}, {"const", TOK_CONST}, {"creator", TOK_CREATOR}, {"deleter", TOK_DELETER},
	{"dictionary", TOK_DICTIONARY}, {"enum", TOK_ENUM}, {"exception", TOK_EXCEPTION}, {"getter", TOK_GETTER},
	{"implements", TOK_IMPLEMENTS}, {"inherit", TOK_INHERIT}, {"interface", TOK_INTERFACE},
	{"legacycaller", TOK_LEGACYCALLER}, {"partial", TOK_PARTIAL}, {"setter", TOK_SETTER}, {"static", TOK_STATIC},
	{"stringifier", TOK_STRINGIFIER}, {"typedef", TOK_TYPEDEF}, {"unrestricted", TOK_UNRESTRICTED},
	{"Date", TOK_DATE}, {"DOMString", TOK_STRING}, {"Infinity", TOK_INFINITY}, {"NaN", TOK_NAN}, {"any", TOK_ANY},
	{"double", TOK_DOUBLE}, {"false", TOK_FALSE}, {"float", TOK_FLOAT}, {"long", TOK_LONG},
	{"null", TOK_NULL_LITERAL}, {"or", TOK_OR}, {"optional", TOK_OPTIONAL}, {"sequence", TOK_SEQUENCE},
	{"short", TOK_SHORT}, {"true", TOK_TRUE}, {"unsigned", TOK_UNSIGNED}, {"void", TOK_VOID},
	{"readonly", TOK_READONLY}, {"Promise", TOK_PROMISE}, {"iterable", TOK_ITERABLE},
	{"legacyiterable", TOK_LEGACYITERABLE}, {"required", TOK_REQUIRED}, {"Constructor", TOK_CONSTRUCTOR},
	{"NamedConstructor", TOK_NAMEDCONSTRUCTOR}, {NULL, 0}
};

void webidl_restart(FILE *f) { in = open_input(f, NULL, NULL); }

int webidl_lex(WEBIDL_STYPE *val, WEBIDL_LTYPE *loc)
{
	for (;;) {
		char *p = in->p, *s;
		size_t n;
		loc->first_line = loc->last_line = in->line;
		if (*p == 0) {
			if (in->outer == NULL)
				return 0;
			in = in->outer;
			continue;
		}
		if (strchr(" \t\v\f\r\n", *p)) { advance(in, 1); continue; }
		if (strncmp(p, "\xc2\xa0", 2) == 0) { advance(in, 2); continue; } /* non breaking space */
		if (p[0] == '/' && p[1] == '/') { advance(in, strcspn(p, "\n")); continue; }
		if ((n = comment(p)) > 0) {
			advance(in, n);
			if (strncmp(p, "/**", 3) != 0)
				continue;
			val->text = dup(p, p + n);
			return TOK_JAVADOC;
		}
		char *name = include_name(in);
		if (name) {
			FILE *f = fopen(name, "r");
			if (f == NULL) { fprintf(stderr, "Unable to open include %s\n", name); exit(3); }
			in = open_input(f, in, name);
			continue;
		}
		if (isalpha((unsigned char)*p) || *p == '_') {
			for (s = p; isalnum((unsigned char)*s) || *s == '_'; s++);
			char *word = dup(p, s);
			advance(in, s - p);
			int token = keyword(words, word);
			if (token)
				return token;
			val->text = word + (*word == '_');
			return TOK_IDENTIFIER;
		}
		if (strncmp(p, "...", 3) == 0) { advance(in, 3); return TOK_ELLIPSIS; }
		s = p + ((*p == '-' || *p == '+') && isdigit((unsigned char)p[1]));
		if (isdigit((unsigned char)*s) || (*s == '.' && isdigit((unsigned char)s[1]))) {
			char *int_end, *float_end;
			val->value = strtol(p, &int_end, 0); /* 0: decimal, 0x hexadecimal, 0 octal */
			strtod(p, &float_end);
			if (float_end > int_end) {
				val->text = dup(p, float_end);
				advance(in, float_end - p);
				return TOK_FLOAT_LITERAL;
			}
			advance(in, int_end - p);
			return TOK_INT_LITERAL;
		}
		if (*p == '"') {
			for (s = p + 1; *s && *s != '"' && *s != '\n'; s++)
				if (*s == '\\' && s[1])
					s++;
			if (*s == '"') {
				val->text = dup(p + 1, s);
				advance(in, s + 1 - p);
				return TOK_STRING_LITERAL;
			}
		}
		advance(in, 1);
		return (unsigned char)*p;
	}
}

#else
#include "nsgenbind-parser.h"
#include "nsgenbind-ast.h"
int nsgenbind__flex_debug;
static struct input *in;
static bool in_code; /* between %{ and %} */

static const struct keyword words[] = {
	{"binding", TOK_BINDING}, {"webidl", TOK_WEBIDL}, {"preface", TOK_PREFACE}, {"prologue", TOK_PROLOGUE},
	{"epilogue", TOK_EPILOGUE}, {"postface", TOK_POSTFACE}, {"class", TOK_CLASS}, {"private", TOK_PRIVATE},
	{"internal", TOK_INTERNAL}, {"flags", TOK_FLAGS}, {"type", TOK_TYPE}, {"unshared", TOK_UNSHARED},
	{"shared", TOK_SHARED}, {"property", TOK_PROPERTY}, {"init", TOK_INIT}, {"fini", TOK_FINI},
	{"method", TOK_METHOD}, {"getter", TOK_GETTER}, {"setter", TOK_SETTER}, {"prototype", TOK_PROTOTYPE},
	{"struct", TOK_STRUCT}, {"union", TOK_UNION}, {"unsigned", TOK_UNSIGNED}, {NULL, 0}
};

void nsgenbind_restart(FILE *f) { in = open_input(f, NULL, NULL); }

static int token(NSGENBIND_LTYPE *loc, size_t n, int tok)
{
	advance(in, n);
	loc->first_line = loc->last_line = in->line; /* like flex: the line where the token ends */
	return tok;
}

int nsgenbind_lex(NSGENBIND_STYPE *val, NSGENBIND_LTYPE *loc)
{
	if (in->filename == NULL)
		in->filename = loc->filename; /* the main file: the parser knows its name */
	for (;;) {
		char *p = in->p, *s;
		size_t n;
		if (*p == 0) {
			if (in->outer == NULL)
				return token(loc, 0, 0);
			in = in->outer;
			loc->filename = in->filename;
			continue;
		}
		if (in_code) {
			if (p[0] == '%' && p[1] == '}') { in_code = false; token(loc, 2, 0); continue; }
			n = *p == '%' ? 1 : strcspn(p, "%");
			val->text = dup(p, p + n);
			return token(loc, n, TOK_CCODE_LITERAL);
		}
		if (strchr(" \t\v\f\r\n", *p)) { advance(in, 1); continue; }
		if ((n = comment(p)) > 0) { advance(in, n); continue; }
		if (p[0] == '%' && p[1] == '{') { in_code = true; token(loc, 2, 0); continue; }
		if (p[0] == ':' && p[1] == ':') return token(loc, 2, TOK_DBLCOLON);
		char *name = include_name(in);
		if (name) {
			FILE *f = genbindopen(name);
			if (f == NULL) { fprintf(stderr, "Unable to open include %s\n", name); exit(3); }
			in = open_input(f, in, name);
			loc->filename = in->filename;
			continue;
		}
		if (isalpha((unsigned char)*p) || *p == '_') {
			for (s = p; isalnum((unsigned char)*s) || *s == '_'; s++);
			char *word = dup(p, s);
			int tok = keyword(words, word);
			if (tok == 0) {
				val->text = word + (*word == '_');
				tok = TOK_IDENTIFIER;
			}
			return token(loc, s - p, tok);
		}
		if (*p == '"' && *(s = p + 1 + strcspn(p + 1, "\"\\\n")) == '"') {
			val->text = dup(p + 1, s);
			return token(loc, s + 1 - p, TOK_STRING_LITERAL);
		}
		return token(loc, 1, (unsigned char)*p);
	}
}
#endif
