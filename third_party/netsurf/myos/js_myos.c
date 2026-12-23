/*
 * My Rust OS: Duktape's API on top of QuickJS-ng, see duktape.h.
 * Part of our NetSurf port, GPL version 2 like NetSurf itself; QuickJS-ng is MIT.
 *
 * How it fits together:
 *  - every page has its own JSContext; its global object is the Window
 *  - a C function called by a script gets a "frame" on our value stack: index 0 is the first argument
 *  - objects of the page (nodes, events ...) are of a class of our own that carries a C pointer and the function
 *    that frees it. Scripts can neither read nor forge that pointer
 *
 * QuickJS is included as one file, so that private symbols and proxies can be reached.
 */
#ifndef NDEBUG
#define NDEBUG
#endif
#define alloca __builtin_alloca
#define NO_TM_GMTOFF /* our clock knows no time zones */
#include "quickjs-amalgam.c"

#include <stdio.h>
#include "javascript/duktape/duktape.h"

#define PRIVATE_NAME "\xFF\xFFNETSURF_DUKTAPE_PRIVATE"
#define FINAL_NAME "\xFF\xFFMYOS_FINALIZER"

struct hidden { struct hidden *next; char *name; JSValue symbol; JSAtom atom; };
#define BUCKETS 1024

struct myos_js_engine {
	JSRuntime *rt;
	JSClassID host_class, names_class;
	void *udata;
	bool (*too_long)(void *udata);
	struct hidden *names[BUCKETS];
	myos_js_resolver resolve;
	myos_js_loader load;
};

struct myos_js {
	JSContext *js;
	struct myos_js_engine *engine;
	JSValue *stack;
	int top, base, room;
	JSValue this_value;
	int depth;		/* scripts running at the moment */
	void *window;		/* private data of the global object */
	duk_c_function window_end;
	void *dying;		/* private data of the object that is being freed */
	const char **strings;	/* C copies of strings, freed when the frame that asked for them ends */
	int string_count, string_room, string_base;
	bool (*find_name)(duk_context *ctx, const char *name);
	struct kind *kinds;
	int kind_count, window_kind;
};

struct host { duk_context *ctx; void *priv; duk_c_function end; int kind; };

/* The prototypes as they were before any script of the page ran. A page may change prototypes as it likes, but which
   browser function may touch which object is decided with this table: otherwise a page could hand an event to a
   function that expects a node, and that function would read memory that means something else */
struct kind { JSObject *proto; const char *name; int parent; };

/* ---------- engine and pages ---------- */

static void host_finalizer(JSRuntime *rt, JSValueConst v)
{
	struct myos_js_engine *e = JS_GetRuntimeOpaque(rt);
	struct host *h = JS_GetOpaque(v, e->host_class);
	(void)rt;
	if (h == NULL)
		return;
	if (h->priv != NULL && h->end != NULL) {
		/* the C function expects the object as its first argument; it is half gone, so undefined stands for it */
		duk_context *ctx = h->ctx;
		int base = ctx->base, top = ctx->top;
		void *before = ctx->dying;
		ctx->base = ctx->top;
		ctx->dying = h->priv;
		duk_push_undefined(ctx);
		h->end(ctx);
		duk_set_top(ctx, 0);
		ctx->dying = before;
		ctx->base = base, ctx->top = top;
	}
	free(h);
}

static int interrupt(JSContext *js, void *opaque)
{
	struct myos_js_engine *e = opaque;
	(void)js;
	return e->too_long != NULL && e->too_long(e->udata);
}

/* promises that failed and that nobody asks about, told when the page has had its turn */
#define MANY 16
static struct { JSContext *js; JSValue promise, reason; } failed[MANY];
static int failed_count;

static void forget_failed(int i)
{
	JS_FreeValue(failed[i].js, failed[i].promise);
	JS_FreeValue(failed[i].js, failed[i].reason);
	failed[i] = failed[--failed_count];
}

static void rejection(JSContext *js, JSValueConst promise, JSValueConst reason, bool handled, void *opaque)
{
	(void)opaque;
	if (!handled && failed_count < MANY) {
		failed[failed_count].js = js;
		failed[failed_count].promise = JS_DupValue(js, promise);
		failed[failed_count++].reason = JS_DupValue(js, reason);
	} else if (handled) {
		for (int i = 0; i < failed_count; i++)
			if (JS_VALUE_GET_PTR(failed[i].promise) == JS_VALUE_GET_PTR(promise)) { forget_failed(i); break; }
	}
}

/* <p id="total"> can be called "total" in a script. An object in the prototype chain of the window that has these */
static int names_get(JSContext *js, JSPropertyDescriptor *d, JSValueConst obj, JSAtom prop)
{
	duk_context *ctx = JS_GetContextOpaque(js);
	(void)obj;
	if (ctx == NULL || ctx->find_name == NULL || JS_AtomGetKind(js, prop) != JS_ATOM_KIND_STRING || __JS_AtomIsTaggedInt(prop))
		return 0;
	const char *name = JS_AtomToCString(js, prop);
	if (name == NULL)
		return -1;
	bool found = ctx->find_name(ctx, name);
	JS_FreeCString(js, name);
	if (!found)
		return 0;
	JSValue v = ctx->stack[--ctx->top];
	if (d != NULL) {
		d->flags = JS_PROP_CONFIGURABLE | JS_PROP_WRITABLE;
		d->value = v;
		d->getter = d->setter = JS_UNDEFINED;
	} else {
		JS_FreeValue(js, v);
	}
	return 1;
}
static JSClassExoticMethods names_methods = { .get_own_property = names_get };
static const JSClassDef names_def = { "WindowProperties", .exotic = &names_methods };

struct myos_js_engine *myos_js_engine_new(void *udata, bool (*too_long)(void *udata))
{
	struct myos_js_engine *e = calloc(1, sizeof(*e));
	JSClassDef def = { "Host", .finalizer = host_finalizer };

	if (e == NULL)
		return NULL;
	e->rt = JS_NewRuntime();
	if (e->rt == NULL) {
		free(e);
		return NULL;
	}
	e->udata = udata;
	e->too_long = too_long;
	JS_SetRuntimeOpaque(e->rt, e);
	JS_NewClassID(e->rt, &e->host_class);
	JS_NewClass(e->rt, e->host_class, &def);
	JS_NewClassID(e->rt, &e->names_class);
	JS_NewClass(e->rt, e->names_class, &names_def);
	JS_SetMaxStackSize(e->rt, 3 << 20); /* our programs have 8 MB */
	JS_SetInterruptHandler(e->rt, interrupt, e);
	JS_SetCanBlock(e->rt, false);
	JS_SetHostPromiseRejectionTracker(e->rt, rejection, e);
	return e;
}

void myos_js_engine_free(struct myos_js_engine *e)
{
	JS_RunGC(e->rt);
	for (int i = 0; i < BUCKETS; i++)
		while (e->names[i] != NULL) {
			struct hidden *h = e->names[i];
			e->names[i] = h->next;
			JS_FreeAtomRT(e->rt, h->atom);
			JS_FreeValueRT(e->rt, h->symbol);
			free(h->name);
			free(h);
		}
	JS_FreeRuntime(e->rt);
	free(e);
}

void *myos_js_udata(duk_context *ctx) { return ctx->engine->udata; }

duk_context *myos_js_new(struct myos_js_engine *e)
{
	duk_context *ctx = calloc(1, sizeof(*ctx));
	if (ctx == NULL)
		return NULL;
	ctx->engine = e;
	ctx->this_value = JS_UNDEFINED;
	ctx->window_kind = -1;
	ctx->js = JS_NewContext(e->rt);
	if (ctx->js == NULL) {
		free(ctx);
		return NULL;
	}
	JS_SetContextOpaque(ctx->js, ctx);
	/* objects without a prototype of their own never appear, but the class needs one */
	JS_SetClassProto(ctx->js, e->host_class, JS_NewObject(ctx->js));
	return ctx;
}

static void free_strings(duk_context *ctx, int from)
{
	while (ctx->string_count > from) JS_FreeCString(ctx->js, ctx->strings[--ctx->string_count]);
}

void myos_js_free(duk_context *ctx)
{
	JSRuntime *rt = ctx->engine->rt;

	ctx->base = 0;
	duk_set_top(ctx, 0);
	if (ctx->window != NULL && ctx->window_end != NULL) {
		duk_push_global_object(ctx);
		ctx->window_end(ctx);
		duk_set_top(ctx, 0);
	}
	free_strings(ctx, 0);
	/* jobs of this page would run in a dead context */
	JSContext *js;
	int left = 1000;
	while (left-- > 0 && JS_ExecutePendingJob(rt, &js) != 0) ;
	if (JS_HasException(ctx->js)) JS_FreeValue(ctx->js, JS_GetException(ctx->js));
	for (int i = failed_count - 1; i >= 0; i--) if (failed[i].js == ctx->js) forget_failed(i);
	JS_FreeContext(ctx->js);
	JS_RunGC(rt); /* frees the objects of the page, their finalizers still use ctx */
	free(ctx->stack);
	free(ctx->strings);
	free(ctx->kinds);
	free(ctx);
}

/* ---------- stack ---------- */

static void grow(duk_context *ctx)
{
	int room = ctx->room * 2 + 256;
	JSValue *more = realloc(ctx->stack, sizeof(JSValue) * room);
	if (more == NULL)
		abort();
	ctx->stack = more;
	ctx->room = room;
}

static inline void push(duk_context *ctx, JSValue v)
{
	if (ctx->top == ctx->room)
		grow(ctx);
	if (JS_IsException(v)) /* stays pending, the C function raises it when it returns */
		v = JS_UNDEFINED;
	ctx->stack[ctx->top++] = v;
}

static inline int at(duk_context *ctx, int idx) { return idx < 0 ? ctx->top + idx : ctx->base + idx; }

static JSValueConst get(duk_context *ctx, int idx)
{
	int i = at(ctx, idx);
	return i < ctx->base || i >= ctx->top ? JS_UNDEFINED : ctx->stack[i];
}

duk_idx_t duk_get_top(duk_context *ctx) { return ctx->top - ctx->base; }

void duk_set_top(duk_context *ctx, duk_idx_t idx)
{
	int want = idx < 0 ? ctx->top + idx + 1 : ctx->base + idx;
	if (want < ctx->base) want = ctx->base;
	while (ctx->top > want) {
		JSValue v = ctx->stack[--ctx->top];
		JS_FreeValue(ctx->js, v);
	}
	while (ctx->top < want) push(ctx, JS_UNDEFINED);
}

duk_idx_t duk_normalize_index(duk_context *ctx, duk_idx_t idx) { return at(ctx, idx) - ctx->base; }

void duk_pop_n(duk_context *ctx, duk_idx_t n)
{
	while (n-- > 0 && ctx->top > ctx->base) {
		JSValue v = ctx->stack[--ctx->top];
		JS_FreeValue(ctx->js, v);
	}
}

void duk_pop(duk_context *ctx) { duk_pop_n(ctx, 1); }
void duk_pop_2(duk_context *ctx) { duk_pop_n(ctx, 2); }
void duk_pop_3(duk_context *ctx) { duk_pop_n(ctx, 3); }
void duk_dup(duk_context *ctx, duk_idx_t idx) { push(ctx, JS_DupValue(ctx->js, get(ctx, idx))); }
void duk_dup_top(duk_context *ctx) { duk_dup(ctx, -1); }

void duk_insert(duk_context *ctx, duk_idx_t to)
{
	int i = at(ctx, to);
	if (i < ctx->base || i >= ctx->top)
		return;
	JSValue v = ctx->stack[ctx->top - 1];
	memmove(&ctx->stack[i + 1], &ctx->stack[i], sizeof(JSValue) * (ctx->top - 1 - i));
	ctx->stack[i] = v;
}

void duk_replace(duk_context *ctx, duk_idx_t to)
{
	int i = at(ctx, to);
	if (i < ctx->base || i >= ctx->top)
		return;
	JSValue v = ctx->stack[--ctx->top];
	if (i == ctx->top) { /* onto itself */
		ctx->top++;
		return;
	}
	JSValue old = ctx->stack[i];
	ctx->stack[i] = v;
	JS_FreeValue(ctx->js, old);
}

void duk_remove(duk_context *ctx, duk_idx_t idx)
{
	int i = at(ctx, idx);
	if (i < ctx->base || i >= ctx->top)
		return;
	JSValue old = ctx->stack[i];
	memmove(&ctx->stack[i], &ctx->stack[i + 1], sizeof(JSValue) * (ctx->top - 1 - i));
	ctx->top--;
	JS_FreeValue(ctx->js, old);
}

/* ---------- hidden names ---------- */

static struct hidden *hidden(duk_context *ctx, const char *name)
{
	struct myos_js_engine *e = ctx->engine;
	unsigned h = 5381;
	for (const char *p = name; *p != 0; p++) h = h * 33 + (unsigned char)*p;
	for (struct hidden *k = e->names[h % BUCKETS]; k != NULL; k = k->next)
		if (strcmp(k->name, name) == 0)
			return k;
	struct hidden *k = calloc(1, sizeof(*k));
	k->name = strdup(name);
	k->symbol = js_new_symbol(ctx->js, name + strspn(name, "\xFF"), JS_ATOM_TYPE_PRIVATE);
	k->atom = JS_ValueToAtom(ctx->js, k->symbol);
	k->next = e->names[h % BUCKETS];
	e->names[h % BUCKETS] = k;
	return k;
}

/* Hidden names are only ever written in our own C files. Text that comes from the network may start with the same bytes
   and must stay text (a page that got hold of a hidden name could forge pointers), so: only constants of the program */
extern const char __init_array_start[]; /* user.ld: the end of the constants */
static inline bool is_hidden(const char *name) { return (unsigned char)name[0] == 0xFF && name < __init_array_start; }

/* what a chain of proxies stands for; scripts must not be asked about hidden names */
static JSValueConst bare(JSValueConst v)
{
	while (JS_VALUE_GET_TAG(v) == JS_TAG_OBJECT && JS_VALUE_GET_OBJ(v)->class_id == JS_CLASS_PROXY) {
		JSProxyData *d = JS_VALUE_GET_OBJ(v)->u.proxy_data;
		if (d == NULL || d->is_revoked)
			return JS_UNDEFINED;
		v = d->target;
	}
	return v;
}

static JSValue hidden_get(duk_context *ctx, JSValueConst v, JSAtom atom)
{
	v = bare(v);
	if (JS_VALUE_GET_TAG(v) != JS_TAG_OBJECT)
		return JS_UNDEFINED;
	for (JSObject *p = JS_VALUE_GET_OBJ(v); p != NULL && p->class_id != JS_CLASS_PROXY; p = p->shape->proto) {
		JSProperty *pr;
		JSShapeProperty *prs = find_own_property(&pr, p, atom);
		if (prs != NULL)
			return (prs->flags & JS_PROP_TMASK) == JS_PROP_NORMAL ? JS_DupValue(ctx->js, pr->u.value) : JS_UNDEFINED;
	}
	return JS_UNDEFINED;
}

static void hidden_put(duk_context *ctx, JSValueConst v, JSAtom atom, JSValue value)
{
	v = bare(v);
	if (JS_VALUE_GET_TAG(v) != JS_TAG_OBJECT) {
		JS_FreeValue(ctx->js, value);
		return;
	}
	JS_DefinePropertyValue(ctx->js, v, atom, value, JS_PROP_CONFIGURABLE | JS_PROP_WRITABLE);
}

static struct host *host_of(duk_context *ctx, JSValueConst v)
{
	v = bare(v);
	return JS_VALUE_GET_TAG(v) == JS_TAG_OBJECT ? JS_GetOpaque(v, ctx->engine->host_class) : NULL;
}

static bool is_window(duk_context *ctx, JSValueConst v)
{
	v = bare(v);
	return JS_VALUE_GET_TAG(v) == JS_TAG_OBJECT && JS_VALUE_GET_PTR(v) == JS_VALUE_GET_PTR(ctx->js->global_obj);
}

static JSValue private_get(duk_context *ctx, JSValueConst v)
{
	struct host *h = host_of(ctx, v);
	void *p = h != NULL ? h->priv : is_window(ctx, v) ? ctx->window : JS_IsUndefined(v) ? ctx->dying : NULL;
	return p != NULL ? JS_NewFloat64(ctx->js, (double)(uintptr_t)p) : JS_UNDEFINED;
}

static void private_put(duk_context *ctx, JSValueConst v, void *p)
{
	struct host *h = host_of(ctx, v);
	if (h != NULL) h->priv = p;
	else if (is_window(ctx, v)) ctx->window = p;
}

/* ---------- kinds of objects ---------- */

static int kind_of(duk_context *ctx, JSValueConst v)
{
	struct host *h = host_of(ctx, v);
	return h != NULL ? h->kind : is_window(ctx, v) || JS_IsUndefined(v) || JS_IsNull(v) ? ctx->window_kind : -1;
}

static bool is_kind(duk_context *ctx, int kind, int wanted)
{
	while (kind >= 0 && kind != wanted) kind = ctx->kinds[kind].parent;
	return kind >= 0;
}

static int kind_index(duk_context *ctx, JSObject *proto)
{
	for (int i = 0; i < ctx->kind_count; i++) if (ctx->kinds[i].proto == proto) return i;
	return -1;
}

static void own_function(JSContext *js, JSValueConst f, int kind)
{
	if (JS_IsObject(f) && JS_VALUE_GET_OBJ(f)->class_id == JS_CLASS_C_FUNCTION_DATA)
		JS_VALUE_GET_OBJ(f)->u.c_function_data_record->data[1] = JS_NewInt32(js, kind);
}

void myos_js_seal(duk_context *ctx)
{
	static const char prefix[] = "\xFF\xFFNETSURF_DUKTAPE_PROTOTYPE_";
	JSContext *js = ctx->js;
	JSValue table = hidden_get(ctx, js->global_obj, hidden(ctx, "\xFF\xFFNETSURF_DUKTAPE_PROTOTYPES")->atom);
	int room = 0;
	for (int b = 0; b < BUCKETS; b++)
		for (struct hidden *k = ctx->engine->names[b]; k != NULL; k = k->next) {
			if (strncmp(k->name, prefix, sizeof(prefix) - 1) != 0) continue;
			JSValue p = hidden_get(ctx, table, k->atom);
			if (JS_IsObject(p)) {
				if (ctx->kind_count == room) {
					room += 128;
					struct kind *more = realloc(ctx->kinds, sizeof(*more) * room);
					if (more == NULL) abort();
					ctx->kinds = more;
				}
				if (strcmp(k->name + sizeof(prefix) - 1, "WINDOW") == 0) ctx->window_kind = ctx->kind_count;
				ctx->kinds[ctx->kind_count++] = (struct kind){ JS_VALUE_GET_OBJ(p), k->name, -1 };
			}
			JS_FreeValue(js, p); /* the table keeps it alive */
		}
	JS_FreeValue(js, table);
	for (int i = 0; i < ctx->kind_count; i++) {
		JSObject *p = ctx->kinds[i].proto;
		if (p->shape->proto != NULL) ctx->kinds[i].parent = kind_index(ctx, p->shape->proto);
		JSPropertyEnum *names = NULL;
		uint32_t n = 0;
		if (JS_GetOwnPropertyNames(js, &names, &n, JS_MKPTR(JS_TAG_OBJECT, p), JS_GPN_STRING_MASK) < 0) continue;
		for (uint32_t k = 0; k < n; k++) {
			JSPropertyDescriptor d;
			if (JS_GetOwnProperty(js, &d, JS_MKPTR(JS_TAG_OBJECT, p), names[k].atom) == 1) {
				own_function(js, d.value, i), own_function(js, d.getter, i), own_function(js, d.setter, i);
				JS_FreeValue(js, d.value), JS_FreeValue(js, d.getter), JS_FreeValue(js, d.setter);
			}
		}
		JS_FreePropertyEnum(js, names, n);
	}
}

void myos_js_names(duk_context *ctx, bool (*find)(duk_context *ctx, const char *name))
{
	if (ctx->window_kind < 0)
		return;
	JSObject *window = ctx->kinds[ctx->window_kind].proto;
	JSValue names = JS_NewObjectProtoClass(ctx->js, window->shape->proto != NULL ? JS_MKPTR(JS_TAG_OBJECT, window->shape->proto) : JS_NULL, ctx->engine->names_class);
	JS_SetPrototype(ctx->js, JS_MKPTR(JS_TAG_OBJECT, window), names);
	JS_FreeValue(ctx->js, names);
	ctx->find_name = find;
}

void *myos_js_private(duk_context *ctx, duk_idx_t idx, const char *proto_name)
{
	struct host *h = host_of(ctx, get(ctx, idx));
	if (h == NULL) return NULL;
	for (int k = h->kind; k >= 0; k = ctx->kinds[k].parent)
		if (strcmp(ctx->kinds[k].name, proto_name) == 0) return h->priv;
	return NULL;
}

void myos_js_push_prototype(duk_context *ctx, int i)
{
	push(ctx, i < ctx->kind_count ? JS_DupValue(ctx->js, JS_MKPTR(JS_TAG_OBJECT, ctx->kinds[i].proto)) : JS_UNDEFINED);
}

void myos_js_wear(duk_context *ctx, duk_idx_t idx)
{
	JS_SetPrototype(ctx->js, bare(get(ctx, idx)), get(ctx, -1));
	duk_pop(ctx);
}

void *myos_js_bytes(duk_context *ctx, duk_idx_t idx, size_t *n)
{
	JSValueConst v = get(ctx, idx);
	*n = 0;
	return JS_IsObject(v) && JS_VALUE_GET_OBJ(v)->class_id == JS_CLASS_ARRAY_BUFFER ? JS_GetArrayBuffer(ctx->js, n, v) : NULL;
}

void myos_js_import(duk_context *ctx, const char *url) { push(ctx, JS_LoadModule(ctx->js, url, url, JS_UNDEFINED)); }

/* ---------- pushing ---------- */

void duk_push_undefined(duk_context *ctx) { push(ctx, JS_UNDEFINED); }
void duk_push_null(duk_context *ctx) { push(ctx, JS_NULL); }
void duk_push_boolean(duk_context *ctx, duk_bool_t v) { push(ctx, JS_NewBool(ctx->js, v)); }
void duk_push_int(duk_context *ctx, duk_int_t v) { push(ctx, JS_NewInt32(ctx->js, v)); }
void duk_push_uint(duk_context *ctx, duk_uint_t v) { push(ctx, JS_NewUint32(ctx->js, v)); }
void duk_push_number(duk_context *ctx, duk_double_t v) { push(ctx, JS_NewFloat64(ctx->js, v)); }
/* addresses of programs have 47 bits, a number holds 53 exactly */
void duk_push_pointer(duk_context *ctx, void *p) { push(ctx, p == NULL ? JS_NULL : JS_NewFloat64(ctx->js, (double)(uintptr_t)p)); }

const char *duk_push_lstring(duk_context *ctx, const char *s, duk_size_t n)
{
	char name[96];
	if (s != NULL && n > 0 && n < sizeof(name) && is_hidden(s)) { /* names of classes come with their length */
		memcpy(name, s, n);
		name[n] = 0;
		push(ctx, JS_DupValue(ctx->js, hidden(ctx, name)->symbol));
		return s;
	}
	push(ctx, JS_NewStringLen(ctx->js, s != NULL ? s : "", s != NULL ? n : 0));
	return s;
}

const char *duk_push_string(duk_context *ctx, const char *s)
{
	if (s == NULL) push(ctx, JS_NULL);
	else if (is_hidden(s)) push(ctx, JS_DupValue(ctx->js, hidden(ctx, s)->symbol));
	else duk_push_lstring(ctx, s, strlen(s));
	return s;
}

const char *duk_push_sprintf(duk_context *ctx, const char *format, ...)
{
	char text[512];
	va_list ap;
	va_start(ap, format);
	vsnprintf(text, sizeof(text), format, ap);
	va_end(ap);
	duk_push_lstring(ctx, text, strlen(text));
	return duk_get_string(ctx, -1);
}

duk_idx_t duk_push_object(duk_context *ctx) { push(ctx, JS_NewObject(ctx->js)); return ctx->top - ctx->base - 1; }
duk_idx_t duk_push_array(duk_context *ctx) { push(ctx, JS_NewArray(ctx->js)); return ctx->top - ctx->base - 1; }

void myos_js_push_host(duk_context *ctx)
{
	struct host *h = calloc(1, sizeof(*h));
	JSValue v = JS_NewObjectClass(ctx->js, ctx->engine->host_class);
	if (h != NULL && !JS_IsException(v)) {
		h->ctx = ctx;
		h->kind = -1;
		JS_SetOpaque(v, h);
	} else {
		free(h);
	}
	push(ctx, v);
}

void duk_push_this(duk_context *ctx)
{
	/* setTimeout(...) without "window." */
	if (JS_IsUndefined(ctx->this_value) || JS_IsNull(ctx->this_value)) duk_push_global_object(ctx);
	else push(ctx, JS_DupValue(ctx->js, ctx->this_value));
}

void duk_push_global_object(duk_context *ctx) { push(ctx, JS_GetGlobalObject(ctx->js)); }

void *duk_push_buffer(duk_context *ctx, duk_size_t size, duk_bool_t dynamic)
{
	uint8_t *p = js_mallocz(ctx->js, size > 0 ? size : 1);
	size_t n;
	(void)dynamic;
	if (p == NULL) {
		push(ctx, JS_UNDEFINED);
		return NULL;
	}
	push(ctx, JS_NewArrayBufferCopy(ctx->js, p, size));
	js_free(ctx->js, p);
	return JS_GetArrayBuffer(ctx->js, &n, get(ctx, -1));
}

void duk_push_buffer_object(duk_context *ctx, duk_idx_t buffer, duk_size_t offset, duk_size_t length, duk_uint_t flags)
{
	JSValueConst args[3] = { get(ctx, buffer), JS_NewInt64(ctx->js, offset), JS_NewInt64(ctx->js, length) };
	(void)flags;
	push(ctx, JS_NewTypedArray(ctx->js, 3, args, JS_TYPED_ARRAY_UINT8C));
}

static JSValue make_error(duk_context *ctx, int code, const char *text)
{
	JSValue global = JS_GetGlobalObject(ctx->js), make = JS_GetPropertyStr(ctx->js, global, code == DUK_ERR_TYPE_ERROR || code == DUK_RET_TYPE_ERROR ? "TypeError" : "Error"), s = JS_NewString(ctx->js, text);
	JSValue e = JS_CallConstructor(ctx->js, make, 1, (JSValueConst *)&s);
	JS_FreeValue(ctx->js, s), JS_FreeValue(ctx->js, make), JS_FreeValue(ctx->js, global);
	return e;
}

duk_idx_t duk_push_error_object(duk_context *ctx, duk_int_t code, const char *format, ...)
{
	char text[512];
	va_list ap;
	va_start(ap, format);
	vsnprintf(text, sizeof(text), format, ap);
	va_end(ap);
	push(ctx, make_error(ctx, code, text));
	return ctx->top - ctx->base - 1;
}

void duk_push_context_dump(duk_context *ctx) { duk_push_string(ctx, "(stack)"); }

/* ---------- functions ---------- */

static JSValue call_c(JSContext *js, JSValueConst this_value, int argc, JSValueConst *argv, int magic, JSValueConst *data)
{
	duk_context *ctx = JS_GetContextOpaque(js);
	double address;
	int owner = JS_VALUE_GET_TAG(data[1]) == JS_TAG_INT ? JS_VALUE_GET_INT(data[1]) : -1;
	if (owner >= 0 && !is_kind(ctx, kind_of(ctx, this_value), owner))
		return JS_ThrowTypeError(js, "Illegal invocation");
	int base = ctx->base, string_base = ctx->string_base, count = (int16_t)magic < 0 ? argc : magic; /* QuickJS keeps 16 bits */
	JSValue before = ctx->this_value, result = JS_UNDEFINED;
	duk_ret_t r;

	JS_ToFloat64(js, &address, data[0]);
	if (js_check_stack_overflow(js->rt, 4096))
		return JS_ThrowStackOverflow(js);
	ctx->base = ctx->top;
	ctx->string_base = ctx->string_count;
	ctx->this_value = JS_DupValue(js, this_value);
	for (int i = 0; i < count; i++) push(ctx, i < argc ? JS_DupValue(js, argv[i]) : JS_UNDEFINED);
	r = ((duk_c_function)(uintptr_t)address)(ctx);
	if (r > 0 && ctx->top > ctx->base)
		result = ctx->stack[--ctx->top];
	else if (r < 0 && !JS_HasException(js))
		JS_ThrowTypeError(js, "error in a browser function");
	duk_set_top(ctx, 0);
	free_strings(ctx, ctx->string_base);
	JS_FreeValue(js, ctx->this_value);
	ctx->this_value = before;
	ctx->base = base;
	ctx->string_base = string_base;
	if (JS_HasException(js)) {
		JS_FreeValue(js, result);
		return JS_EXCEPTION;
	}
	return result;
}

duk_idx_t duk_push_c_function(duk_context *ctx, duk_c_function f, duk_idx_t nargs)
{
	JSValue data[2] = { JS_NewFloat64(ctx->js, (double)(uintptr_t)f), JS_NewInt32(ctx->js, -1) };
	push(ctx, JS_NewCFunctionData(ctx->js, call_c, nargs < 0 ? 0 : nargs, nargs, 2, (JSValueConst *)data));
	return ctx->top - ctx->base - 1;
}

/* ---------- looking at values ---------- */

duk_int_t duk_get_type(duk_context *ctx, duk_idx_t idx)
{
	JSValueConst v = get(ctx, idx);
	return JS_IsObject(v) ? DUK_TYPE_OBJECT : JS_IsUndefined(v) ? 1 : JS_IsNull(v) ? 2 : JS_IsBool(v) ? 3 : JS_IsNumber(v) ? 4 : JS_IsString(v) ? 5 : 0;
}

duk_bool_t duk_check_type(duk_context *ctx, duk_idx_t idx, duk_int_t type) { return duk_get_type(ctx, idx) == type; }
duk_bool_t duk_is_undefined(duk_context *ctx, duk_idx_t idx) { return JS_IsUndefined(get(ctx, idx)); }
duk_bool_t duk_is_null(duk_context *ctx, duk_idx_t idx) { return JS_IsNull(get(ctx, idx)); }
duk_bool_t duk_is_boolean(duk_context *ctx, duk_idx_t idx) { return JS_IsBool(get(ctx, idx)); }
duk_bool_t duk_is_number(duk_context *ctx, duk_idx_t idx) { return JS_IsNumber(get(ctx, idx)); }
duk_bool_t duk_is_string(duk_context *ctx, duk_idx_t idx) { return JS_IsString(get(ctx, idx)); }
duk_bool_t duk_strict_equals(duk_context *ctx, duk_idx_t a, duk_idx_t b) { return JS_IsStrictEqual(ctx->js, get(ctx, a), get(ctx, b)); }

static double number_of(duk_context *ctx, duk_idx_t idx)
{
	double d = 0;
	JSValueConst v = get(ctx, idx);
	if (JS_IsNumber(v)) JS_ToFloat64(ctx->js, &d, v);
	return d;
}

duk_bool_t duk_get_boolean(duk_context *ctx, duk_idx_t idx) { JSValueConst v = get(ctx, idx); return JS_IsBool(v) && JS_VALUE_GET_BOOL(v); }

static int clamp(double d) { return d != d ? 0 : d > 2147483647.0 ? 2147483647 : d < -2147483648.0 ? -2147483647 - 1 : (int)d; }

duk_int_t duk_get_int(duk_context *ctx, duk_idx_t idx) { return clamp(number_of(ctx, idx)); }
duk_uint_t duk_get_uint(duk_context *ctx, duk_idx_t idx) { double d = number_of(ctx, idx); return !(d > 0) ? 0 : d > 4294967295.0 ? 4294967295u : (duk_uint_t)d; }
void *duk_get_pointer(duk_context *ctx, duk_idx_t idx) { double d = number_of(ctx, idx); return d > 0 && d < 1.5e14 ? (void *)(uintptr_t)d : NULL; }
void *duk_get_heapptr(duk_context *ctx, duk_idx_t idx) { JSValueConst v = get(ctx, idx); return JS_IsObject(v) ? JS_VALUE_GET_PTR(v) : NULL; }

static const char *c_string(duk_context *ctx, JSValueConst v, size_t *n)
{
	size_t length = 0;
	const char *s = JS_ToCStringLen(ctx->js, &length, v);
	if (n != NULL) *n = s != NULL ? length : 0;
	if (s == NULL)
		return "";
	if (ctx->string_count == ctx->string_room) {
		int room = ctx->string_room * 2 + 32;
		const char **more = realloc(ctx->strings, sizeof(char *) * room);
		if (more == NULL)
			return s; /* leaks one string */
		ctx->strings = more;
		ctx->string_room = room;
	}
	if (ctx->base == 0 && ctx->string_count >= 64) { /* outside of any function: nobody frees them, so keep the newest */
		JS_FreeCString(ctx->js, ctx->strings[0]);
		memmove(ctx->strings, ctx->strings + 1, sizeof(char *) * --ctx->string_count);
	}
	ctx->strings[ctx->string_count++] = s;
	return s;
}

const char *duk_get_string(duk_context *ctx, duk_idx_t idx)
{
	JSValueConst v = get(ctx, idx);
	return JS_IsString(v) ? c_string(ctx, v, NULL) : JS_IsSymbol(v) ? "  (hidden)" : NULL;
}

duk_size_t duk_get_length(duk_context *ctx, duk_idx_t idx)
{
	int64_t n = 0;
	JSValueConst v = get(ctx, idx);
	if (JS_IsObject(v)) JS_GetLength(ctx->js, v, &n);
	return n > 0 ? n : 0;
}

duk_bool_t duk_opt_boolean(duk_context *ctx, duk_idx_t idx, duk_bool_t def) { return duk_is_undefined(ctx, idx) ? def : duk_to_boolean(ctx, idx); }

static void wrong(duk_context *ctx, const char *what) { if (!JS_HasException(ctx->js)) JS_ThrowTypeError(ctx->js, "%s required", what); }

duk_bool_t duk_require_boolean(duk_context *ctx, duk_idx_t idx) { if (!duk_is_boolean(ctx, idx)) wrong(ctx, "boolean"); return duk_get_boolean(ctx, idx); }
duk_int_t duk_require_int(duk_context *ctx, duk_idx_t idx) { if (!duk_is_number(ctx, idx)) wrong(ctx, "number"); return duk_get_int(ctx, idx); }
duk_double_t duk_require_number(duk_context *ctx, duk_idx_t idx) { if (!duk_is_number(ctx, idx)) wrong(ctx, "number"); return number_of(ctx, idx); }

const char *duk_require_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n)
{
	if (!duk_is_string(ctx, idx)) {
		wrong(ctx, "string");
		if (n != NULL) *n = 0;
		return "";
	}
	return c_string(ctx, get(ctx, idx), n);
}

const char *duk_require_string(duk_context *ctx, duk_idx_t idx) { return duk_require_lstring(ctx, idx, NULL); }

/* ---------- converting ---------- */

static void set(duk_context *ctx, duk_idx_t idx, JSValue v)
{
	int i = at(ctx, idx);
	if (JS_IsException(v)) v = JS_UNDEFINED;
	if (i < ctx->base || i >= ctx->top) {
		JS_FreeValue(ctx->js, v);
		return;
	}
	JSValue old = ctx->stack[i];
	ctx->stack[i] = v;
	JS_FreeValue(ctx->js, old);
}

duk_bool_t duk_to_boolean(duk_context *ctx, duk_idx_t idx)
{
	bool b = JS_ToBool(ctx->js, get(ctx, idx)) > 0;
	set(ctx, idx, JS_NewBool(ctx->js, b));
	return b;
}

static double to_number(duk_context *ctx, duk_idx_t idx)
{
	double d = 0;
	JS_ToFloat64(ctx->js, &d, get(ctx, idx));
	return d;
}

duk_int_t duk_to_int(duk_context *ctx, duk_idx_t idx) { int v = clamp(to_number(ctx, idx)); set(ctx, idx, JS_NewInt32(ctx->js, v)); return v; }
duk_uint_t duk_to_uint(duk_context *ctx, duk_idx_t idx) { double d = to_number(ctx, idx); duk_uint_t v = !(d > 0) ? 0 : d > 4294967295.0 ? 4294967295u : (duk_uint_t)d; set(ctx, idx, JS_NewUint32(ctx->js, v)); return v; }
uint32_t duk_to_uint32(duk_context *ctx, duk_idx_t idx) { uint32_t v = 0; JS_ToUint32(ctx->js, &v, get(ctx, idx)); set(ctx, idx, JS_NewUint32(ctx->js, v)); return v; }

const char *duk_to_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n)
{
	if (!duk_is_string(ctx, idx)) set(ctx, idx, JS_ToString(ctx->js, get(ctx, idx)));
	return c_string(ctx, get(ctx, idx), n);
}

const char *duk_to_string(duk_context *ctx, duk_idx_t idx) { return duk_to_lstring(ctx, idx, NULL); }

const char *duk_safe_to_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n)
{
	bool before = JS_HasException(ctx->js);
	if (!duk_is_string(ctx, idx)) {
		JSValue s = JS_ToString(ctx->js, get(ctx, idx));
		if (JS_IsException(s)) {
			if (!before) JS_FreeValue(ctx->js, JS_GetException(ctx->js));
			s = JS_NewString(ctx->js, "(no text)");
		}
		set(ctx, idx, s);
	}
	return c_string(ctx, get(ctx, idx), n);
}

const char *duk_safe_to_stacktrace(duk_context *ctx, duk_idx_t idx)
{
	JSValueConst e = get(ctx, idx);
	if (JS_IsObject(e)) {
		JSValue stack = JS_GetPropertyStr(ctx->js, e, "stack"), text = JS_ToString(ctx->js, e);
		if (JS_IsException(stack) || JS_IsException(text)) JS_FreeValue(ctx->js, JS_GetException(ctx->js));
		if (JS_IsString(text)) {
			const char *a = JS_ToCString(ctx->js, text), *b = JS_IsString(stack) ? JS_ToCString(ctx->js, stack) : NULL;
			size_t room = strlen(a != NULL ? a : "") + strlen(b != NULL ? b : "") + 4;
			char *both = malloc(room);
			if (both != NULL) {
				snprintf(both, room, "%s\n%s", a != NULL ? a : "", b != NULL ? b : "");
				set(ctx, idx, JS_NewString(ctx->js, both));
				free(both);
			}
			if (a != NULL) JS_FreeCString(ctx->js, a);
			if (b != NULL) JS_FreeCString(ctx->js, b);
		}
		JS_FreeValue(ctx->js, stack), JS_FreeValue(ctx->js, text);
	}
	return duk_safe_to_lstring(ctx, idx, NULL);
}

/* ---------- properties ---------- */

/* a key from the stack. hidden = a private symbol, special = NetSurf's private pointer */
static JSAtom key_of(duk_context *ctx, JSValueConst key, bool *secret)
{
	*secret = JS_VALUE_GET_TAG(key) == JS_TAG_SYMBOL && JS_AtomGetKind(ctx->js, js_symbol_to_atom(ctx->js, key)) == JS_ATOM_KIND_PRIVATE;
	return JS_ValueToAtom(ctx->js, key);
}

static JSValue read_atom(duk_context *ctx, JSValueConst obj, JSAtom atom, bool secret)
{
	return secret ? hidden_get(ctx, obj, atom) : JS_GetProperty(ctx->js, obj, atom);
}

duk_bool_t duk_get_prop(duk_context *ctx, duk_idx_t obj)
{
	bool secret;
	int o = duk_normalize_index(ctx, obj);
	JSAtom atom = key_of(ctx, get(ctx, -1), &secret);
	JSValue v = read_atom(ctx, get(ctx, o), atom, secret);
	JS_FreeAtom(ctx->js, atom);
	duk_pop(ctx);
	push(ctx, v);
	return !JS_IsUndefined(get(ctx, -1));
}

duk_bool_t duk_get_prop_string(duk_context *ctx, duk_idx_t obj, const char *key)
{
	JSValueConst o = get(ctx, obj);
	JSValue v;
	if (!is_hidden(key)) v = JS_GetPropertyStr(ctx->js, o, key);
	else if (strcmp(key, PRIVATE_NAME) == 0) v = private_get(ctx, o);
	else v = hidden_get(ctx, o, hidden(ctx, key)->atom);
	push(ctx, v);
	return !JS_IsUndefined(get(ctx, -1));
}

duk_bool_t duk_get_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i)
{
	push(ctx, JS_GetPropertyUint32(ctx->js, get(ctx, obj), i));
	return !JS_IsUndefined(get(ctx, -1));
}

duk_bool_t duk_put_prop(duk_context *ctx, duk_idx_t obj)
{
	bool secret;
	int o = duk_normalize_index(ctx, obj);
	JSAtom atom = key_of(ctx, get(ctx, -2), &secret);
	JSValue v = JS_DupValue(ctx->js, get(ctx, -1));
	if (secret) hidden_put(ctx, get(ctx, o), atom, v);
	else JS_SetProperty(ctx->js, get(ctx, o), atom, v);
	JS_FreeAtom(ctx->js, atom);
	duk_pop_2(ctx);
	return true;
}

duk_bool_t duk_put_prop_string(duk_context *ctx, duk_idx_t obj, const char *key)
{
	int o = duk_normalize_index(ctx, obj);
	JSValue v = JS_DupValue(ctx->js, get(ctx, -1));
	if (!is_hidden(key)) JS_SetPropertyStr(ctx->js, get(ctx, o), key, v);
	else if (strcmp(key, PRIVATE_NAME) == 0) {
		private_put(ctx, get(ctx, o), duk_get_pointer(ctx, -1));
		JS_FreeValue(ctx->js, v);
	} else hidden_put(ctx, get(ctx, o), hidden(ctx, key)->atom, v);
	duk_pop(ctx);
	return true;
}

duk_bool_t duk_put_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i)
{
	int o = duk_normalize_index(ctx, obj);
	JS_SetPropertyUint32(ctx->js, get(ctx, o), i, JS_DupValue(ctx->js, get(ctx, -1)));
	duk_pop(ctx);
	return true;
}

duk_bool_t duk_del_prop(duk_context *ctx, duk_idx_t obj)
{
	bool secret;
	int o = duk_normalize_index(ctx, obj);
	JSAtom atom = key_of(ctx, get(ctx, -1), &secret);
	JS_DeleteProperty(ctx->js, secret ? bare(get(ctx, o)) : get(ctx, o), atom, 0);
	JS_FreeAtom(ctx->js, atom);
	duk_pop(ctx);
	return true;
}

duk_bool_t duk_del_prop_string(duk_context *ctx, duk_idx_t obj, const char *key)
{
	int o = duk_normalize_index(ctx, obj);
	duk_push_string(ctx, key);
	return duk_del_prop(ctx, o);
}

duk_bool_t duk_del_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i)
{
	JSValueConst o = get(ctx, obj);
	if (JS_IsArray(o)) { /* a hole at the end would keep the old length */
		int64_t n = 0;
		JS_GetLength(ctx->js, o, &n);
		if (i + 1 == n) return JS_SetLength(ctx->js, o, i) >= 0;
	}
	JSAtom atom = JS_NewAtomUInt32(ctx->js, i);
	JS_DeleteProperty(ctx->js, o, atom, 0);
	JS_FreeAtom(ctx->js, atom);
	return true;
}

duk_bool_t duk_has_prop(duk_context *ctx, duk_idx_t obj)
{
	bool secret, r;
	int o = duk_normalize_index(ctx, obj);
	JSAtom atom = key_of(ctx, get(ctx, -1), &secret);
	if (secret) {
		JSValue v = hidden_get(ctx, get(ctx, o), atom);
		r = !JS_IsUndefined(v);
		JS_FreeValue(ctx->js, v);
	} else {
		r = JS_HasProperty(ctx->js, get(ctx, o), atom) > 0;
	}
	JS_FreeAtom(ctx->js, atom);
	duk_pop(ctx);
	return r;
}

void duk_def_prop(duk_context *ctx, duk_idx_t obj, duk_uint_t f)
{
	int extra = !!(f & DUK_DEFPROP_HAVE_VALUE) + !!(f & DUK_DEFPROP_HAVE_GETTER) + !!(f & DUK_DEFPROP_HAVE_SETTER);
	int o = duk_normalize_index(ctx, obj), flags = 0, next = -extra;
	bool secret;
	JSAtom atom = key_of(ctx, get(ctx, -extra - 1), &secret);
	JSValueConst value = JS_UNDEFINED, getter = JS_UNDEFINED, setter = JS_UNDEFINED;

	if (f & DUK_DEFPROP_HAVE_VALUE) value = get(ctx, next++), flags |= JS_PROP_HAS_VALUE;
	if (f & DUK_DEFPROP_HAVE_GETTER) getter = get(ctx, next++), flags |= JS_PROP_HAS_GET;
	if (f & DUK_DEFPROP_HAVE_SETTER) setter = get(ctx, next++), flags |= JS_PROP_HAS_SET;
	if (f & DUK_DEFPROP_HAVE_WRITABLE) flags |= JS_PROP_HAS_WRITABLE | (f & DUK_DEFPROP_WRITABLE ? JS_PROP_WRITABLE : 0);
	if (f & DUK_DEFPROP_HAVE_ENUMERABLE) flags |= JS_PROP_HAS_ENUMERABLE | (f & DUK_DEFPROP_ENUMERABLE ? JS_PROP_ENUMERABLE : 0);
	/* the generated code locks everything; pages replace and wrap browser functions, as they may in every browser */
	flags |= JS_PROP_HAS_CONFIGURABLE | JS_PROP_CONFIGURABLE;
	if (f & DUK_DEFPROP_HAVE_VALUE) flags |= JS_PROP_HAS_WRITABLE | JS_PROP_WRITABLE;
	JS_DefineProperty(ctx->js, get(ctx, o), atom, value, getter, setter, flags);
	JS_FreeAtom(ctx->js, atom);
	duk_pop_n(ctx, extra + 1);
}

duk_bool_t duk_get_global_string(duk_context *ctx, const char *key)
{
	duk_push_global_object(ctx);
	bool r = duk_get_prop_string(ctx, -1, key);
	duk_remove(ctx, -2);
	return r;
}

duk_bool_t duk_put_global_string(duk_context *ctx, const char *key)
{
	duk_push_global_object(ctx);
	duk_insert(ctx, -2);
	duk_put_prop_string(ctx, -2, key);
	duk_pop(ctx);
	return true;
}

void duk_get_prototype(duk_context *ctx, duk_idx_t idx)
{
	JSValueConst v = bare(get(ctx, idx));
	/* only asked by dukky_instanceof() and toString: what the object is, not what a script made it look like */
	struct host *h = host_of(ctx, v);
	int kind = h != NULL ? h->kind : JS_IsObject(v) ? kind_index(ctx, JS_VALUE_GET_OBJ(v)) : -1;
	if (h == NULL && kind >= 0) kind = ctx->kinds[kind].parent;
	if (h != NULL || kind >= 0) {
		push(ctx, kind >= 0 ? JS_DupValue(ctx->js, JS_MKPTR(JS_TAG_OBJECT, ctx->kinds[kind].proto)) : JS_UNDEFINED);
		return;
	}
	JSValue p = JS_IsObject(v) ? JS_GetPrototype(ctx->js, v) : JS_UNDEFINED;
	if (JS_IsNull(p)) p = JS_UNDEFINED;
	push(ctx, p);
}

void duk_set_prototype(duk_context *ctx, duk_idx_t idx)
{
	int o = duk_normalize_index(ctx, idx);
	JSValueConst obj = get(ctx, o), proto = get(ctx, -1);
	struct host *h = host_of(ctx, obj);
	JS_SetPrototype(ctx->js, obj, JS_IsUndefined(proto) ? JS_NULL : proto);
	/* the prototype knows which function frees the private data */
	if (h != NULL || is_window(ctx, obj)) {
		JSValue f = hidden_get(ctx, proto, hidden(ctx, FINAL_NAME)->atom);
		double address = 0;
		if (JS_IsNumber(f)) JS_ToFloat64(ctx->js, &address, f);
		if (h != NULL) h->end = (duk_c_function)(uintptr_t)address, h->kind = JS_IsObject(proto) ? kind_index(ctx, JS_VALUE_GET_OBJ(proto)) : -1;
		else ctx->window_end = (duk_c_function)(uintptr_t)address;
	}
	duk_pop(ctx);
}

/* only ever called with a C function for a prototype */
void duk_set_finalizer(duk_context *ctx, duk_idx_t idx)
{
	int o = duk_normalize_index(ctx, idx);
	JSValueConst f = get(ctx, -1);
	if (JS_IsObject(f) && JS_VALUE_GET_OBJ(f)->class_id == JS_CLASS_C_FUNCTION_DATA)
		hidden_put(ctx, get(ctx, o), hidden(ctx, FINAL_NAME)->atom, JS_DupValue(ctx->js, JS_VALUE_GET_OBJ(f)->u.c_function_data_record->data[0]));
	duk_pop(ctx);
}

void duk_concat(duk_context *ctx, duk_idx_t n)
{
	size_t total = 0, length;
	char *all = NULL;
	for (int i = -n; i < 0; i++) {
		const char *s = duk_safe_to_lstring(ctx, i, &length);
		char *more = realloc(all, total + length + 1);
		if (more == NULL) break;
		all = more;
		memcpy(all + total, s, length);
		total += length;
	}
	duk_pop_n(ctx, n);
	duk_push_lstring(ctx, all, total);
	free(all);
}

/* ---------- running scripts ---------- */

void myos_js_run_jobs(duk_context *ctx)
{
	JSContext *js;
	int r, left = 100000;
	ctx->depth++;
	while (left-- > 0 && (r = JS_ExecutePendingJob(ctx->engine->rt, &js)) != 0)
		if (r < 0) {
			JS_FreeValue(js, JS_GetException(js));
			if (interrupt(js, ctx->engine)) break;
		}
	ctx->depth--;
	while (failed_count > 0) {
		int i = failed_count - 1;
		JSContext *owner = failed[i].js;
		JSValue reason = JS_DupValue(owner, failed[i].reason);
		forget_failed(i);
		duk_context *page = JS_GetContextOpaque(owner);
		push(page, reason);
		fprintf(stderr, "Uncaught (in promise) %s\n", duk_safe_to_stacktrace(page, -1));
		duk_pop(page);
	}
}

/* the error that is pending goes on the stack */
static void push_exception(duk_context *ctx)
{
	JSValue e = JS_GetException(ctx->js);
	push(ctx, JS_IsUninitialized(e) ? JS_UNDEFINED : e);
}

static duk_int_t call(duk_context *ctx, int nargs, bool method, bool protect)
{
	int func = ctx->top - nargs - 1 - method, n = nargs;
	JSValue f, self, args_kept[8], *args = nargs <= 8 ? args_kept : malloc(sizeof(JSValue) * nargs), r;

	if (func < ctx->base || args == NULL)
		return DUK_EXEC_ERROR;
	/* off the stack first: the stack may move while the script runs */
	memcpy(args, &ctx->stack[ctx->top - nargs], sizeof(JSValue) * nargs);
	self = method ? ctx->stack[func + 1] : JS_UNDEFINED;
	f = ctx->stack[func];
	ctx->top = func;
	ctx->depth++;
	if (JS_VALUE_GET_TAG(f) == JS_TAG_FUNCTION_BYTECODE) r = JS_EvalFunction(ctx->js, f), f = JS_UNDEFINED;
	else r = JS_Call(ctx->js, f, self, nargs, (JSValueConst *)args);
	ctx->depth--;
	JS_FreeValue(ctx->js, f);
	JS_FreeValue(ctx->js, self);
	while (n-- > 0) JS_FreeValue(ctx->js, args[n]);
	if (args != args_kept) free(args);
	duk_int_t result = DUK_EXEC_SUCCESS;
	if (JS_IsException(r)) {
		result = DUK_EXEC_ERROR;
		if (protect) push_exception(ctx);
		else push(ctx, JS_UNDEFINED);
	} else {
		push(ctx, r);
	}
	if (ctx->depth == 0)
		myos_js_run_jobs(ctx);
	return result;
}

void duk_call(duk_context *ctx, duk_idx_t nargs) { call(ctx, nargs, false, false); }
duk_int_t duk_pcall(duk_context *ctx, duk_idx_t nargs) { return call(ctx, nargs, false, true); }
duk_int_t duk_pcall_method(duk_context *ctx, duk_idx_t nargs) { return call(ctx, nargs, true, true); }

duk_int_t duk_safe_call(duk_context *ctx, duk_safe_call_function f, void *udata, duk_idx_t nargs, duk_idx_t nrets)
{
	int start = ctx->top - nargs, base = ctx->base;
	ctx->base = start; /* index 0 = the first argument */
	duk_ret_t r = f(ctx, udata);
	if (JS_HasException(ctx->js) || r < 0) {
		duk_set_top(ctx, 0);
		ctx->base = base;
		push_exception(ctx);
		for (int i = 1; i < nrets; i++) duk_push_undefined(ctx);
		return DUK_EXEC_ERROR;
	}
	/* keep the last nrets values */
	JSValue kept[4];
	int n = nrets > 4 ? 4 : nrets;
	for (int i = n - 1; i >= 0; i--) kept[i] = i < r && ctx->top > start ? ctx->stack[--ctx->top] : JS_UNDEFINED;
	duk_set_top(ctx, 0);
	ctx->base = base;
	for (int i = 0; i < n; i++) push(ctx, kept[i]);
	return DUK_EXEC_SUCCESS;
}

static duk_int_t compile(duk_context *ctx, duk_uint_t flags, const char *source, size_t length, const char *file)
{
	JSValue v;
	/* QuickJS wants a 0 behind the text */
	size_t extra = flags & DUK_COMPILE_FUNCTION ? 2 : 0;
	char *text = malloc(length + extra + 1);
	if (text == NULL)
		return DUK_EXEC_ERROR;
	if (extra) text[0] = '(';
	memcpy(text + (extra ? 1 : 0), source, length);
	if (extra) text[length + 1] = ')';
	text[length + extra] = 0;
	ctx->depth++;
	v = JS_Eval(ctx->js, text, length + extra, file, JS_EVAL_TYPE_GLOBAL | (extra ? 0 : JS_EVAL_FLAG_COMPILE_ONLY));
	ctx->depth--;
	if (JS_IsException(v)) {
		push_exception(ctx);
		/* show the place: scripts of today are one line of a million characters */
		JSValue stack = JS_GetPropertyStr(ctx->js, get(ctx, -1), "stack");
		const char *s = JS_ToCString(ctx->js, stack), *colon;
		if (s != NULL && (colon = strrchr(s, ':')) != NULL && colon > s) {
			int column = atoi(colon + 1), line;
			const char *p = text, *before = colon - 1;
			while (before > s && *before >= '0' && *before <= '9') before--;
			line = atoi(before + 1);
			while (--line > 0 && (p = strchr(p, '\n')) != NULL) p++;
			if (p != NULL && column > 0 && (size_t)(p - text) + column <= length + extra)
				fprintf(stderr, "near: %.*s<<HERE>>%.60s\n", column > 60 ? 60 : column - 1, p + (column > 61 ? column - 61 : 0), p + column - 1);
		}
		if (s != NULL) JS_FreeCString(ctx->js, s);
		JS_FreeValue(ctx->js, stack);
		free(text);
		return DUK_EXEC_ERROR;
	}
	free(text);
	push(ctx, v);
	return DUK_EXEC_SUCCESS;
}

duk_int_t duk_pcompile_lstring_filename(duk_context *ctx, duk_uint_t flags, const char *source, duk_size_t length)
{
	char file[256];
	snprintf(file, sizeof(file), "%s", duk_safe_to_string(ctx, -1));
	duk_pop(ctx);
	return compile(ctx, flags, source, length, file);
}

duk_int_t duk_pcompile(duk_context *ctx, duk_uint_t flags)
{
	size_t n;
	char file[256];
	snprintf(file, sizeof(file), "%s", duk_safe_to_string(ctx, -1));
	const char *s = duk_safe_to_lstring(ctx, -2, &n);
	char *copy = malloc(n + 1);
	if (copy == NULL)
		return DUK_EXEC_ERROR;
	memcpy(copy, s, n);
	duk_pop_2(ctx);
	duk_int_t r = compile(ctx, flags, copy, n, file);
	free(copy);
	return r;
}

duk_ret_t duk_error(duk_context *ctx, duk_int_t code, const char *format, ...)
{
	char text[512];
	va_list ap;
	va_start(ap, format);
	vsnprintf(text, sizeof(text), format, ap);
	va_end(ap);
	JS_Throw(ctx->js, make_error(ctx, code, text));
	return -1;
}

void duk_gc(duk_context *ctx, duk_uint_t flags) { (void)flags; JS_RunGC(ctx->engine->rt); }

/* ---------- modules ---------- */

static char *module_name(JSContext *js, const char *base, const char *name, void *opaque)
{
	struct myos_js_engine *e = opaque;
	char *url = e->resolve != NULL ? e->resolve(JS_GetContextOpaque(js), base, name) : NULL, *copy;
	if (url == NULL) {
		JS_ThrowTypeError(js, "cannot find module %s", name);
		return NULL;
	}
	copy = js_strdup(js, url);
	free(url);
	return copy;
}

static int module_meta(JSContext *js, JSValueConst compiled, const char *url)
{
	JSModuleDef *m = JS_VALUE_GET_PTR(compiled);
	JSValue meta = JS_GetImportMeta(js, m);
	if (JS_IsException(meta))
		return -1;
	JS_DefinePropertyValueStr(js, meta, "url", JS_NewString(js, url), JS_PROP_C_W_E);
	JS_FreeValue(js, meta);
	return 0;
}

static JSModuleDef *module_load(JSContext *js, const char *name, void *opaque)
{
	struct myos_js_engine *e = opaque;
	size_t n = 0;
	char *text = e->load != NULL ? e->load(JS_GetContextOpaque(js), name, &n) : NULL;
	if (text == NULL) {
		JS_ThrowReferenceError(js, "cannot load module %s", name);
		return NULL;
	}
	JSValue v = JS_Eval(js, text, n, name, JS_EVAL_TYPE_MODULE | JS_EVAL_FLAG_COMPILE_ONLY);
	free(text);
	if (JS_IsException(v))
		return NULL;
	module_meta(js, v, name);
	JSModuleDef *m = JS_VALUE_GET_PTR(v);
	JS_FreeValue(js, v);
	return m;
}

void myos_js_modules(struct myos_js_engine *e, myos_js_resolver resolve, myos_js_loader load)
{
	e->resolve = resolve;
	e->load = load;
	JS_SetModuleLoaderFunc(e->rt, module_name, module_load, e);
}

bool myos_js_module(duk_context *ctx, const char *text, size_t length, const char *url)
{
	char *copy = malloc(length + 1);
	bool ok = false;
	if (copy == NULL)
		return false;
	memcpy(copy, text, length);
	copy[length] = 0;
	ctx->depth++;
	JSValue v = JS_Eval(ctx->js, copy, length, url, JS_EVAL_TYPE_MODULE | JS_EVAL_FLAG_COMPILE_ONLY);
	free(copy);
	if (!JS_IsException(v)) {
		module_meta(ctx->js, v, url);
		v = JS_EvalFunction(ctx->js, v);
	}
	ctx->depth--;
	if (JS_IsException(v)) {
		push_exception(ctx);
	} else {
		ok = true;
		if (JS_PromiseState(ctx->js, v) == JS_PROMISE_REJECTED) {
			push(ctx, JS_PromiseResult(ctx->js, v));
			ok = false;
		}
		JS_FreeValue(ctx->js, v);
	}
	if (ctx->depth == 0)
		myos_js_run_jobs(ctx);
	return ok;
}
