/* csstest: runs third_party/netsurf/myos/css_myos.c on the PC
 *   clang -O1 -g -fsanitize=address -I../../third_party/netsurf/myos csstest.c -o csstest.exe
 *   csstest            the cases below
 *   csstest FILE.css.. rewrites files (one page), prints the result and the time
 *   csstest fuzz N     damaged input must not crash */
#include <time.h>
#ifdef _WIN32
#define strncasecmp _strnicmp
#define strcasecmp _stricmp
#endif
#include "css_myos.c"

static bool attribute(void *pw, int which, const char *name, size_t n, char *out, size_t room)
{
	(void)pw;
	/* CSSTEST_HTML="class=a b;data-theme=dark" describes <html> */
	const char *e = getenv("CSSTEST_HTML");
	if (e != NULL && n > 0) {
		for (; which == 0 && e != NULL; e = strchr(e, ';'), e += e != NULL)
			if (strncmp(e, name, n) == 0 && e[n] == '=') {
				snprintf(out, room, "%.*s", (int)strcspn(e + n + 1, ";"), e + n + 1);
				return true;
			}
		return false;
	}
	const char *v = n == 0 ? (which ? "body" : "html") : which == 0 && n == 5 && !memcmp(name, "class", 5) ? "js light" : which == 0 && n == 10 && !memcmp(name, "data-theme", 10) ? "light" : NULL;
	if (v == NULL) return false;
	snprintf(out, room, "%s", v);
	return true;
}

static char *convert(const char **text, size_t *len, int count, size_t *out)
{
	struct myos_css *css[64];
	struct myos_vars *v = myos_vars_new(attribute, NULL, 1000, 800);
	struct buf all = { 0 };
	for (int i = 0; i < count; i++) myos_vars_add(v, css[i] = myos_css_parse(text[i], len[i]));
	for (int i = 0; i < count; i++) {
		size_t n;
		char *t = myos_css_write(css[i], v, &n);
		put(&all, t, n);
		free(t);
	}
	myos_vars_free(v);
	for (int i = 0; i < count; i++) myos_css_free(css[i]);
	*out = all.n;
	return all.p != NULL ? all.p : calloc(1, 1);
}

static const char *cases[][2] = {
	{ ":root{--a:red;--b:var(--a)}p{color:var(--b);margin:var(--x,3px) var(--none, var(--y, 4px))}", "p{color:red;margin:3px 4px;}" },
	{ "p{color:var(--none)}", "p{}" },
	{ "[data-theme=light]{--c:#fff}[data-theme=dark]{--c:#000}.light{--d:1px}p{color:var(--c);top:var(--d)}", "p{color:#fff;top:1px;}|p[data-theme=dark],[data-theme=dark] p{color:#000;top:1px;}" },
	{ ".btn{--bg:gray;background-color:var(--bg)}.blue{--bg:blue}", ".btn{background-color:gray;}|.btn.blue,.blue .btn{background-color:blue;}" },
	{ "p{width:calc(100% - 20px);height:calc(2 * (3px + 1em));top:calc(50vw / 2)}", "p{width:98%;height:38px;top:250px;}" },
	{ "p{width:min(100%,600px);height:clamp(10px,5vw,40px);font-size:max(12px,.5rem)}", "p{width:600px;height:40px;font-size:12px;}" },
	{ "p{color:rgb(255 0 0 / 50%);background-color:#0f08}", "p{color:rgba(255,0,0,0.500);background-color:rgba(0,255,0,0.533);}" },
	{ "p{color:hsl(120deg 100% 25%);border-color:oklch(1 0 0)}", "p{color:#008000;border-color:#ffffff;}" },
	{ "p{color:color-mix(in srgb, black 50%, white)}", "p{color:#808080;}" },
	{ ".a{color:red;&:hover{color:blue}.b &{top:0}> i{left:0}}", ".a{color:red;}|.a:hover{color:blue;}|.b .a{top:0;}|.a > i{left:0;}" },
	{ ".a{@media (width >= 600px){color:red}}", "@media ((min-width: 600px)){|.a{color:red;}|}" },
	{ "@media (prefers-color-scheme:dark){p{color:red}}@media screen{p{top:0}}@media print{p{top:1px}}", "p{top:0;}" },
	{ "@layer a{p{top:0}}@supports (display:grid){p{top:1px}}@supports not (display:grid){p{top:2px}}", "p{top:0;}|p{top:1px;}" },
	{ ":is(h1,h2) a:where(.x,.y){top:0}", "h1 a.x,h1 a.y,h2 a.x,h2 a.y{top:0;}" },
	{ "a:not(.b,.c):focus-visible,a:has(b),li:not(:last-child){top:0}", "a:not(.b):not(.c):focus,li:not(:last-child){top:0;}" },
	{ "p{margin-inline:1px 2px;padding-block:3px;inset:0;inline-size:5px}", "p{margin-left:1px;margin-right:2px;padding-top:3px;padding-bottom:3px;top:0;right:0;bottom:0;left:0;width:5px;}" },
	{ "p{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,200px),1fr));gap:1rem 2px}", "p{display:grid;-myos-grid-columns:\"repeat(auto-fit,minmax(200px,1fr))\";-myos-row-gap:\"1rem\";column-gap:2px;}" },
	{ "p{grid-area:head;border-radius:4px}", "p{-myos-grid-row:\"head / head\";-myos-grid-column:\"head / head\";-myos-corner-radius:\"4px\";}" },
	{ "p{background:linear-gradient(90deg,#fff,#000) no-repeat, red}", "p{background-color:red;background-image:none;-myos-gradient:\"90.0 ffffffff 0.00 000000ff 100.00\";}" },
	{ "p{background:url(a;b.png) center/cover no-repeat #eee}", "p{background-color:#eee;background-image:url(a;b.png);-myos-gradient:none;background-repeat:no-repeat;background-position:center;-myos-object-fit:\"cover\";}" },
	{ ".sr{position:absolute;width:1px;height:1px;overflow:hidden}", ".sr{position:absolute;width:1px;height:1px;overflow:hidden;display:none;}" },
	{ ".m{position:fixed;transform:translateX(-100%)}.m.open{transform:none}", ".m{position:fixed;visibility:hidden;}|.m.open{visibility:inherit;}" },
	{ "@import url(x.css) layer(a) screen;p{top:0}", "@import url(x.css) screen;|p{top:0;}" },
	{ "html{font-size:62.5%}p{top:calc(2rem + 1px)}", "html{font-size:62.5%;}|p{top:21px;}" },
	{ "@property --q{syntax:'*';initial-value:7px}p{top:var(--q)}", "p{top:7px;}" },
	{ "/* a */p{color:red!important;/* } */content:\"/* } */\"}", "p{color:red!important;content:\"/* } */\";}" },
	{ ":root{--a:var(--b);--b:var(--a)}p{color:var(--a,blue)}", "p{color:blue;}" },
};

int main(int argc, char **argv)
{
	size_t n;
	if (argc > 2 && !strcmp(argv[1], "fuzz")) {
		srand(7);
		for (long i = 0; i < atol(argv[2]); i++) {
			struct buf b = { 0 };
			for (int k = rand() % 4; k >= 0; k--) puts_(&b, cases[rand() % (sizeof(cases) / sizeof(cases[0]))][0]);
			for (int k = rand() % 8; k >= 0; k--) {
				int at = rand() % b.n;
				if (rand() % 3) b.p[at] = "(){}[]\"'\\:;,.#@-*/ &%19aevr\0\xe0"[rand() % 30];
				else { int m = rand() % 9; if (at + m < (int)b.n) memmove(b.p + at, b.p + at + m, b.n - at - m), b.n -= m; }
			}
			/* an exact copy, so that reading past the end is noticed */
			char *t = malloc(b.n);
			memcpy(t, b.p, b.n);
			const char *tt = t;
			free(convert(&tt, &b.n, 1, &n));
			struct myos_vars *v = myos_vars_new(attribute, NULL, 1000, 800);
			free(myos_css_inline(t, b.n, v, &n));
			myos_vars_free(v);
			free(t), free(b.p);
		}
		puts("fuzz done");
		return 0;
	}
	if (argc > 1) {
		const char *t[64];
		size_t len[64];
		int c = 0;
		for (int i = 1; i < argc && c < 64; i++) {
			FILE *f = fopen(argv[i], "rb");
			if (f == NULL) continue;
			fseek(f, 0, SEEK_END), len[c] = ftell(f), rewind(f);
			char *p = malloc(len[c] + 1);
			len[c] = fread(p, 1, len[c], f);
			t[c++] = p;
			fclose(f);
		}
		clock_t start = clock();
		char *r = convert(t, len, c, &n);
		fprintf(stderr, "%d files, %zu bytes out, %ld ms\n", c, n, (long)((clock() - start) * 1000 / CLOCKS_PER_SEC));
		fwrite(r, 1, n, stdout);
		return 0;
	}
	int bad = 0, count = sizeof(cases) / sizeof(cases[0]);
	for (int i = 0; i < count; i++) {
		const char *t = cases[i][0];
		size_t len = strlen(t);
		char *r = convert(&t, &len, 1, &n);
		while (n > 0 && r[n - 1] == '\n') r[--n] = 0;
		for (size_t k = 0; k < n; k++) if (r[k] == '\n') r[k] = '|';
		if (strcmp(r, cases[i][1])) bad++, printf("FAIL %s\n  want %s\n  got  %s\n", t, cases[i][1], r);
		free(r);
	}
	printf("%d of %d passed\n", count - bad, count);
	return bad != 0;
}
