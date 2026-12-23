/* video_myos.h - <video> and <audio> (My Rust OS port of NetSurf; GPL v2 like NetSurf). See video_myos.c */
#ifndef MYOS_VIDEO_H
#define MYOS_VIDEO_H

#include <stdbool.h>
#include <stdint.h>
#include <dom/dom.h>
#include "utils/errors.h"

struct html_content;
struct nsurl;

nserror myos_video_init(void);
/* is this a <video>, or an <audio> with controls? */
bool myos_video_is(struct dom_node *n);
/* the element as an address that is loaded like a picture */
struct nsurl *myos_video_url(struct dom_node *n);
/* the element plays the media the kernel knows by this number (0 = none any more) */
void myos_video_attach(struct html_content *c, struct dom_node *n, int id);
/* the page goes away */
void myos_video_leave(struct html_content *c);

#endif
