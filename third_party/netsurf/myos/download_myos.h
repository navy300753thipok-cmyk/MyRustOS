/* download_myos.h - see download_myos.c. Licensed like NetSurf (GPL v2). */
#ifndef DOWNLOAD_MYOS_H
#define DOWNLOAD_MYOS_H

struct browser_window;
struct gui_download_table;
struct nsurl;

extern struct gui_download_table *myos_download_table;
extern int myos_shift; /* surface_myos.c: Shift was held at the last mouse button event */
void myos_download_cut(struct nsurl *url);
void myos_save_page(struct browser_window *bw);

#endif
