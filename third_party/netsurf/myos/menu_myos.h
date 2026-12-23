/*
 * menu_myos.h - the menus NetSurf shows in the top bar of the desktop (system call 51).
 *
 * Part of the My Rust OS port of NetSurf; licensed like NetSurf (GPL v2).
 */
#ifndef MENU_MYOS_H
#define MENU_MYOS_H

enum {
	MENU_UNDO = 1, MENU_REDO, MENU_CUT, MENU_COPY, MENU_PASTE, MENU_SELECT_ALL,
	MENU_RELOAD, MENU_STOP, MENU_BIGGER, MENU_SMALLER, MENU_NORMAL,
	MENU_BACK, MENU_FORWARD, MENU_HOME, MENU_HISTORY, MENU_ADDRESS, MENU_SAVE_PAGE,
};

/* the numbers are the ones above */
#define MYOS_MENUS \
	"#Edit\n1\tUndo\tCtrl+Z\n2\tRedo\tCtrl+Y\n-\n3\tCut\tCtrl+X\n4\tCopy\tCtrl+C\n5\tPaste\tCtrl+V\n-\n6\tSelect all\tCtrl+A\n" \
	"#View\n17\tDownload this page\tCtrl+S\n-\n7\tReload\tCtrl+R\n8\tStop\n-\n9\tBigger\n10\tSmaller\n11\tNormal size\n" \
	"#Go\n12\tBack\n13\tForward\n14\tStart page\n-\n15\tHistory\n16\tGo to address\tCtrl+L\n"

int myos_menu_take(void); /* surface_myos.c: the chosen item, 0 = none */

#endif
