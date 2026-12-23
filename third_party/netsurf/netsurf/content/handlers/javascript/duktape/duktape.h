/* duktape.h - NOT Duktape: the part of its API that NetSurf uses, on top of QuickJS (myos/js_myos.c)
 *
 * NetSurf 3.11 talks to its JavaScript engine through Duktape's value stack, in thousands of generated lines.
 * Duktape knows the JavaScript of 2009. These functions keep the same names and the same stack, but the values
 * belong to QuickJS-ng (third_party/quickjs), which knows the language of today.
 *
 * Differences a caller may notice:
 *  - an error inside duk_to_string() and the like does not jump out; it is raised when the C function returns
 *  - names that start with \xFF are private symbols: scripts never see them, not even through a Proxy
 */
#ifndef MYOS_DUKTAPE_H
#define MYOS_DUKTAPE_H

#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <limits.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct myos_js duk_context;
typedef int duk_ret_t;
typedef int duk_idx_t;
typedef int duk_int_t;
typedef unsigned int duk_uint_t;
typedef bool duk_bool_t;
typedef size_t duk_size_t;
typedef double duk_double_t;
typedef uint32_t duk_uarridx_t;
typedef duk_ret_t (*duk_c_function)(duk_context *ctx);
typedef duk_ret_t (*duk_safe_call_function)(duk_context *ctx, void *udata);

#define DUK_VARARGS (-1)
#define DUK_EXEC_SUCCESS 0
#define DUK_EXEC_ERROR 1
#define DUK_ERR_NONE 0
#define DUK_ERR_ERROR 1
#define DUK_ERR_TYPE_ERROR 6
#define DUK_RET_TYPE_ERROR (-6)
#define DUK_TYPE_OBJECT 6
#define DUK_COMPILE_EVAL 1
#define DUK_COMPILE_FUNCTION 2
#define DUK_BUFOBJ_UINT8CLAMPEDARRAY 1
#define DUK_GC_COMPACT 1
#define DUK_DEFPROP_WRITABLE (1 << 0)
#define DUK_DEFPROP_ENUMERABLE (1 << 1)
#define DUK_DEFPROP_CONFIGURABLE (1 << 2)
#define DUK_DEFPROP_HAVE_WRITABLE (1 << 3)
#define DUK_DEFPROP_HAVE_ENUMERABLE (1 << 4)
#define DUK_DEFPROP_HAVE_CONFIGURABLE (1 << 5)
#define DUK_DEFPROP_HAVE_VALUE (1 << 6)
#define DUK_DEFPROP_HAVE_GETTER (1 << 7)
#define DUK_DEFPROP_HAVE_SETTER (1 << 8)

/* ---------- not in Duktape: engines and pages ---------- */

struct myos_js_engine;	/* one per browser window */
struct myos_js_engine *myos_js_engine_new(void *udata, bool (*too_long)(void *udata));
void myos_js_engine_free(struct myos_js_engine *e);
void *myos_js_udata(duk_context *ctx);
duk_context *myos_js_new(struct myos_js_engine *e);	/* one per page: its own global object */
void myos_js_free(duk_context *ctx);
/* an object that can carry NetSurf's private data (a page object) */
void myos_js_push_host(duk_context *ctx);
/* promise callbacks that are due. Runs by itself after every call from outside */
void myos_js_run_jobs(duk_context *ctx);
/* source of a module, "import" loads the others through load(). false = an error is on the stack */
typedef char *(*myos_js_loader)(duk_context *ctx, const char *url, size_t *length);
typedef char *(*myos_js_resolver)(duk_context *ctx, const char *base, const char *name);
void myos_js_modules(struct myos_js_engine *e, myos_js_resolver resolve, myos_js_loader load);
bool myos_js_module(duk_context *ctx, const char *text, size_t length, const char *url);
/* a promise of the module; all of it must be there already */
void myos_js_import(duk_context *ctx, const char *url);
/* call when the prototypes are made and before any script runs */
void myos_js_seal(duk_context *ctx);
/* find() pushes the element with this name and returns true */
void myos_js_names(duk_context *ctx, bool (*find)(duk_context *ctx, const char *name));
/* the private data if the object really is one of these (PROTO_NAME(...)), else NULL */
void *myos_js_private(duk_context *ctx, duk_idx_t idx, const char *proto_name);
void myos_js_push_prototype(duk_context *ctx, int i);	/* undefined after the last one */
void myos_js_wear(duk_context *ctx, duk_idx_t idx);	/* takes a prototype off the stack; for the browser functions nothing changes */
void *myos_js_bytes(duk_context *ctx, duk_idx_t idx, size_t *n);	/* of an ArrayBuffer */

/* ---------- the value stack ---------- */

duk_idx_t duk_get_top(duk_context *ctx);
void duk_set_top(duk_context *ctx, duk_idx_t idx);
duk_idx_t duk_normalize_index(duk_context *ctx, duk_idx_t idx);
void duk_pop(duk_context *ctx);
void duk_pop_2(duk_context *ctx);
void duk_pop_3(duk_context *ctx);
void duk_pop_n(duk_context *ctx, duk_idx_t n);
void duk_dup(duk_context *ctx, duk_idx_t idx);
void duk_dup_top(duk_context *ctx);
void duk_insert(duk_context *ctx, duk_idx_t to);
void duk_replace(duk_context *ctx, duk_idx_t to);
void duk_remove(duk_context *ctx, duk_idx_t idx);

void duk_push_undefined(duk_context *ctx);
void duk_push_null(duk_context *ctx);
void duk_push_boolean(duk_context *ctx, duk_bool_t v);
#define duk_push_bool duk_push_boolean
void duk_push_int(duk_context *ctx, duk_int_t v);
void duk_push_uint(duk_context *ctx, duk_uint_t v);
void duk_push_number(duk_context *ctx, duk_double_t v);
void duk_push_pointer(duk_context *ctx, void *p);
const char *duk_push_string(duk_context *ctx, const char *s);
const char *duk_push_lstring(duk_context *ctx, const char *s, duk_size_t n);
const char *duk_push_sprintf(duk_context *ctx, const char *format, ...);
duk_idx_t duk_push_object(duk_context *ctx);
duk_idx_t duk_push_array(duk_context *ctx);
void duk_push_this(duk_context *ctx);
void duk_push_global_object(duk_context *ctx);
duk_idx_t duk_push_c_function(duk_context *ctx, duk_c_function f, duk_idx_t nargs);
void *duk_push_buffer(duk_context *ctx, duk_size_t size, duk_bool_t dynamic);
void duk_push_buffer_object(duk_context *ctx, duk_idx_t buffer, duk_size_t offset, duk_size_t length, duk_uint_t flags);
duk_idx_t duk_push_error_object(duk_context *ctx, duk_int_t code, const char *format, ...);
void duk_push_context_dump(duk_context *ctx);

duk_int_t duk_get_type(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_check_type(duk_context *ctx, duk_idx_t idx, duk_int_t type);
duk_bool_t duk_is_undefined(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_is_null(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_is_boolean(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_is_number(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_is_string(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_strict_equals(duk_context *ctx, duk_idx_t a, duk_idx_t b);

duk_bool_t duk_get_boolean(duk_context *ctx, duk_idx_t idx);
#define duk_get_bool duk_get_boolean
duk_int_t duk_get_int(duk_context *ctx, duk_idx_t idx);
duk_uint_t duk_get_uint(duk_context *ctx, duk_idx_t idx);
void *duk_get_pointer(duk_context *ctx, duk_idx_t idx);
void *duk_get_heapptr(duk_context *ctx, duk_idx_t idx);
const char *duk_get_string(duk_context *ctx, duk_idx_t idx);
duk_size_t duk_get_length(duk_context *ctx, duk_idx_t idx);
duk_bool_t duk_opt_boolean(duk_context *ctx, duk_idx_t idx, duk_bool_t def);
duk_bool_t duk_require_boolean(duk_context *ctx, duk_idx_t idx);
duk_int_t duk_require_int(duk_context *ctx, duk_idx_t idx);
duk_double_t duk_require_number(duk_context *ctx, duk_idx_t idx);
const char *duk_require_string(duk_context *ctx, duk_idx_t idx);
const char *duk_require_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n);

duk_bool_t duk_to_boolean(duk_context *ctx, duk_idx_t idx);
duk_int_t duk_to_int(duk_context *ctx, duk_idx_t idx);
duk_uint_t duk_to_uint(duk_context *ctx, duk_idx_t idx);
uint32_t duk_to_uint32(duk_context *ctx, duk_idx_t idx);
const char *duk_to_string(duk_context *ctx, duk_idx_t idx);
const char *duk_to_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n);
const char *duk_safe_to_lstring(duk_context *ctx, duk_idx_t idx, duk_size_t *n);
#define duk_safe_to_string(ctx, idx) duk_safe_to_lstring((ctx), (idx), NULL)
const char *duk_safe_to_stacktrace(duk_context *ctx, duk_idx_t idx);

/* ---------- objects ---------- */

duk_bool_t duk_get_prop(duk_context *ctx, duk_idx_t obj);
duk_bool_t duk_get_prop_string(duk_context *ctx, duk_idx_t obj, const char *key);
duk_bool_t duk_get_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i);
duk_bool_t duk_put_prop(duk_context *ctx, duk_idx_t obj);
duk_bool_t duk_put_prop_string(duk_context *ctx, duk_idx_t obj, const char *key);
duk_bool_t duk_put_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i);
duk_bool_t duk_del_prop(duk_context *ctx, duk_idx_t obj);
duk_bool_t duk_del_prop_string(duk_context *ctx, duk_idx_t obj, const char *key);
duk_bool_t duk_del_prop_index(duk_context *ctx, duk_idx_t obj, duk_uarridx_t i);
duk_bool_t duk_has_prop(duk_context *ctx, duk_idx_t obj);
void duk_def_prop(duk_context *ctx, duk_idx_t obj, duk_uint_t flags);
duk_bool_t duk_get_global_string(duk_context *ctx, const char *key);
duk_bool_t duk_put_global_string(duk_context *ctx, const char *key);
void duk_get_prototype(duk_context *ctx, duk_idx_t idx);
void duk_set_prototype(duk_context *ctx, duk_idx_t idx);
void duk_set_finalizer(duk_context *ctx, duk_idx_t idx);
void duk_concat(duk_context *ctx, duk_idx_t n);

/* ---------- calls ---------- */

void duk_call(duk_context *ctx, duk_idx_t nargs);
duk_int_t duk_pcall(duk_context *ctx, duk_idx_t nargs);
duk_int_t duk_pcall_method(duk_context *ctx, duk_idx_t nargs);
duk_int_t duk_safe_call(duk_context *ctx, duk_safe_call_function f, void *udata, duk_idx_t nargs, duk_idx_t nrets);
duk_int_t duk_pcompile(duk_context *ctx, duk_uint_t flags);
duk_int_t duk_pcompile_lstring_filename(duk_context *ctx, duk_uint_t flags, const char *source, duk_size_t length);
duk_ret_t duk_error(duk_context *ctx, duk_int_t code, const char *format, ...);
#define duk_generic_error(ctx, ...) duk_error((ctx), DUK_ERR_ERROR, __VA_ARGS__)
void duk_gc(duk_context *ctx, duk_uint_t flags);

#endif
