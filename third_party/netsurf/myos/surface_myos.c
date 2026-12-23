/*
 * surface_myos.c - libnsfb surface that draws into a My Rust OS window.
 *
 * Part of the My Rust OS port of NetSurf (MIT, like libnsfb).
 *
 * libnsfb draws everything (text, boxes, images) into a plain pixel buffer in our own memory.
 * update() sends the changed rectangle to the kernel (system call 19, present), and input() turns
 * window events from the kernel (system call 20) into libnsfb events: mouse moves, buttons,
 * wheel, keys, resize and close. The desktop draws its own mouse pointer, so we never draw one.
 */

#include <stdlib.h>
#include <string.h>
#include <myos.h>

#include "libnsfb.h"
#include "libnsfb_event.h"
#include "libnsfb_plot.h"
#include "nsfb.h"
#include "surface.h"
#include "plot.h"
#include "menu_myos.h"

static int window = -1;
static int menu_action; /* chosen in the top bar or by its shortcut, taken by gui.c */

/* one window event can become several libnsfb events (Shift down, key, Shift up ...) */
static nsfb_event_t queue[32];
static int queue_head, queue_len;

static void push(enum nsfb_event_type_e type, int value)
{
	if (queue_len == (int)(sizeof queue / sizeof queue[0])) return;
	nsfb_event_t *e = &queue[(queue_head + queue_len++) % (sizeof queue / sizeof queue[0])];
	memset(e, 0, sizeof *e);
	e->type = type;
	e->value.keycode = value;
}

static void push_move(int x, int y)
{
	push(NSFB_EVENT_MOVE_ABSOLUTE, 0);
	nsfb_event_t *e = &queue[(queue_head + queue_len - 1) % (sizeof queue / sizeof queue[0])];
	e->value.vector.x = x;
	e->value.vector.y = y;
	e->value.vector.z = 0;
}

static void push_key(int code)
{
	push(NSFB_EVENT_KEY_DOWN, code);
	push(NSFB_EVENT_KEY_UP, code);
}

static int myos_defaults(nsfb_t *nsfb)
{
	nsfb->width = 900;
	nsfb->height = 600;
	nsfb->format = NSFB_FMT_XRGB8888; /* 0x00RRGGBB, the same layout the kernel expects */
	select_plotters(nsfb);
	return 0;
}

static int myos_initialise(nsfb_t *nsfb)
{
	size_t size = (size_t)nsfb->width * nsfb->height * 4;
	uint8_t *p = realloc(nsfb->ptr, size);
	if (p == NULL) return -1;
	memset(p, 0xff, size);
	nsfb->ptr = p;
	nsfb->linelen = nsfb->width * 4;
	if (window < 0) {
		static const char title[] = "NetSurf";
		window = myos_win_create(nsfb->width, nsfb->height, title, sizeof title - 1);
		if (window < 0) return -1;
		myos_win_menus(window, MYOS_MENUS, sizeof MYOS_MENUS - 1);
	}
	return 0;
}

static int myos_finalise(nsfb_t *nsfb)
{
	if (window >= 0) myos_win_close(window);
	window = -1;
	return 0;
}

static int myos_set_geometry(nsfb_t *nsfb, int width, int height, enum nsfb_format_e format)
{
	if (width <= 0 || height <= 0) return -1;
	size_t size = (size_t)width * height * 4;
	uint8_t *p = realloc(nsfb->ptr, size);
	if (p == NULL) return -1;
	nsfb->ptr = p;
	nsfb->width = width;
	nsfb->height = height;
	nsfb->linelen = width * 4;
	nsfb->format = NSFB_FMT_XRGB8888;
	select_plotters(nsfb);
	if (window >= 0) myos_win_resize(window, width, height);
	return 0;
}

/* US keyboard: which unshifted key gives this shifted character */
static int unshift(int c, int *shift)
{
	static const char shifted[] = "~!@#$%^&*()_+{}|:\"<>?";
	static const char plain[] = "`1234567890-=[]\\;',./";
	if (c >= 'A' && c <= 'Z') { *shift = 1; return c - 'A' + 'a'; }
	const char *at = c ? strchr(shifted, c) : NULL;
	if (at) { *shift = 1; return plain[at - shifted]; }
	*shift = 0;
	return c;
}

/* wake NetSurf's main loop without a real event; it asks myos_menu_take() */
static void push_menu(int action)
{
	menu_action = action;
	push(NSFB_EVENT_CONTROL, 0);
	queue[(queue_head + queue_len - 1) % (sizeof queue / sizeof queue[0])].value.controlcode = NSFB_CONTROL_NONE;
}

int myos_menu_take(void)
{
	int action = menu_action;
	menu_action = 0;
	return action;
}

/* Ctrl+letter = the same as the menu item that shows it */
static int shortcut(unsigned key)
{
	switch (key) {
	case 'z': return MENU_UNDO;
	case 'y': return MENU_REDO;
	case 'x': return MENU_CUT;
	case 'c': return MENU_COPY;
	case 'v': return MENU_PASTE;
	case 'a': return MENU_SELECT_ALL;
	case 'r': return MENU_RELOAD;
	case 'l': return MENU_ADDRESS;
	case 's': return MENU_SAVE_PAGE;
	}
	return 0;
}

int myos_shift; /* download_myos.h */

static void translate(const myos_event *ev)
{
	switch (ev->kind) {
	case MYOS_EV_MOVE:
		push_move(ev->x, ev->y);
		break;
	case MYOS_EV_DOWN:
	case MYOS_EV_UP:
		myos_shift = (ev->mods & MYOS_MOD_SHIFT) != 0;
		push_move(ev->x, ev->y);
		push(ev->kind == MYOS_EV_DOWN ? NSFB_EVENT_KEY_DOWN : NSFB_EVENT_KEY_UP,
		     ev->button == 2 ? NSFB_KEY_MOUSE_3 : NSFB_KEY_MOUSE_1);
		break;
	case MYOS_EV_WHEEL: {
		/* NetSurf scrolls a few lines per wheel click: one click each way per line we got */
		int n = ev->button < 0 ? -ev->button : ev->button;
		push_move(ev->x, ev->y);
		for (int i = 0; i < n && i < 6; i++)
			push_key(ev->button > 0 ? NSFB_KEY_MOUSE_5 : NSFB_KEY_MOUSE_4);
		break;
	}
	case MYOS_EV_KEY: {
		int ctrl = ev->mods & MYOS_MOD_CTRL;
		int code = 0, shift = 0;
		if (ctrl && shortcut(ev->key)) {
			push_menu(shortcut(ev->key));
			break;
		}
		switch (ev->key) {
		case MYOS_KEY_ENTER: code = NSFB_KEY_RETURN; break;
		case MYOS_KEY_BACKSPACE: code = NSFB_KEY_BACKSPACE; break;
		case MYOS_KEY_TAB: code = NSFB_KEY_TAB; break;
		case MYOS_KEY_ESCAPE: code = NSFB_KEY_ESCAPE; break;
		case MYOS_KEY_DELETE: code = NSFB_KEY_DELETE; break;
		case MYOS_KEY_LEFT: code = NSFB_KEY_LEFT; break;
		case MYOS_KEY_RIGHT: code = NSFB_KEY_RIGHT; break;
		case MYOS_KEY_UP: code = NSFB_KEY_UP; break;
		case MYOS_KEY_DOWN: code = NSFB_KEY_DOWN; break;
		case MYOS_KEY_HOME: code = NSFB_KEY_HOME; break;
		case MYOS_KEY_END: code = NSFB_KEY_END; break;
		case MYOS_KEY_PAGEUP: code = NSFB_KEY_PAGEUP; break;
		case MYOS_KEY_PAGEDOWN: code = NSFB_KEY_PAGEDOWN; break;
		default:
			/* typed text goes through as the character itself (0x10000 + code point, see fbtk/event.c);
			 * keys for Ctrl+letter stay key codes */
			if (ev->key >= 32 && ev->key != 127 && ev->key < 0x10000 && !ctrl) push_key(0x10000 + (int)ev->key);
			else if (ev->key < 128) code = unshift((int)ev->key, &shift);
			break;
		}
		if (!code) break;
		if (ctrl) push(NSFB_EVENT_KEY_DOWN, NSFB_KEY_LCTRL);
		if (shift || (ev->mods & MYOS_MOD_SHIFT && code >= 256)) push(NSFB_EVENT_KEY_DOWN, NSFB_KEY_LSHIFT);
		push_key(code);
		if (shift || (ev->mods & MYOS_MOD_SHIFT && code >= 256)) push(NSFB_EVENT_KEY_UP, NSFB_KEY_LSHIFT);
		if (ctrl) push(NSFB_EVENT_KEY_UP, NSFB_KEY_LCTRL);
		break;
	}
	case MYOS_EV_RESIZE:
		push(NSFB_EVENT_RESIZE, 0);
		queue[(queue_head + queue_len - 1) % (sizeof queue / sizeof queue[0])].value.resize.w = ev->w;
		queue[(queue_head + queue_len - 1) % (sizeof queue / sizeof queue[0])].value.resize.h = ev->h;
		break;
	case MYOS_EV_MENU:
		push_menu((int)ev->key);
		break;
	case MYOS_EV_CLOSE:
		push(NSFB_EVENT_CONTROL, 0);
		queue[(queue_head + queue_len - 1) % (sizeof queue / sizeof queue[0])].value.controlcode = NSFB_CONTROL_QUIT;
		break;
	}
}

/* timeout: milliseconds to wait, 0 = do not wait, negative = wait until something happens */
static bool myos_input(nsfb_t *nsfb, nsfb_event_t *event, int timeout)
{
	while (queue_len == 0) {
		myos_event ev;
		unsigned wait = timeout < 0 ? 1000 : (unsigned)timeout;
		int r = myos_win_event(window, &ev, wait);
		if (r < 0) { /* window gone */
			push(NSFB_EVENT_CONTROL, 0);
			queue[queue_head].value.controlcode = NSFB_CONTROL_QUIT;
			break;
		}
		if (r == 0) {
			if (timeout >= 0) {
				event->type = NSFB_EVENT_CONTROL;
				event->value.controlcode = NSFB_CONTROL_TIMEOUT;
				return true;
			}
			continue;
		}
		translate(&ev);
	}
	*event = queue[queue_head];
	queue_head = (queue_head + 1) % (sizeof queue / sizeof queue[0]);
	queue_len--;
	return true;
}

static int myos_claim(nsfb_t *nsfb, nsfb_bbox_t *box)
{
	return 0;
}

static int myos_update(nsfb_t *nsfb, nsfb_bbox_t *box)
{
	int x0 = box->x0 < 0 ? 0 : box->x0, y0 = box->y0 < 0 ? 0 : box->y0;
	int x1 = box->x1 > nsfb->width ? nsfb->width : box->x1;
	int y1 = box->y1 > nsfb->height ? nsfb->height : box->y1;
	if (window >= 0 && x1 > x0 && y1 > y0)
		myos_win_present(window, (const unsigned *)nsfb->ptr, x0, y0, x1 - x0, y1 - y0);
	return 0;
}

static int myos_cursor(nsfb_t *nsfb, struct nsfb_cursor_s *cursor)
{
	return 0; /* the desktop draws the pointer */
}

const nsfb_surface_rtns_t myos_rtns = {
	.defaults = myos_defaults,
	.initialise = myos_initialise,
	.finalise = myos_finalise,
	.input = myos_input,
	.claim = myos_claim,
	.update = myos_update,
	.cursor = myos_cursor,
	.geometry = myos_set_geometry,
};

NSFB_SURFACE_DEF(myos, NSFB_SURFACE_SDL, &myos_rtns)

/* the window id, so the frontend can set the title */
int myos_surface_window(void)
{
	return window;
}
