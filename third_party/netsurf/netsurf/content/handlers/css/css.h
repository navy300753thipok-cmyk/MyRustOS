/*
 * Copyright 2009 John-Mark Bell <jmb@netsurf-browser.org>
 *
 * This file is part of NetSurf, http://www.netsurf-browser.org/
 *
 * NetSurf is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation; version 2 of the License.
 *
 * NetSurf is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 */

#ifndef netsurf_css_css_h_
#define netsurf_css_css_h_

#include <stdint.h>

#include <libcss/libcss.h>

#include "utils/errors.h"

struct hlcache_handle;

/**
 * Imported stylesheet record
 */
struct nscss_import {
	struct hlcache_handle *c;	/**< Content containing sheet */
};

/**
 * Initialise the CSS content handler
 *
 * \return NSERROR_OK on success or error code on faliure
 */
nserror nscss_init(void);

/**
 * Retrieve the stylesheet object associated with a CSS content
 *
 * \param h Stylesheet content
 * \return Pointer to stylesheet object
 */
css_stylesheet *nscss_get_stylesheet(struct hlcache_handle *h);

/**
 * Retrieve imported stylesheets
 *
 * \param h  Stylesheet containing imports
 * \param n  Pointer to location to receive number of imports
 * \return Pointer to array of imported stylesheets
 */
struct nscss_import *nscss_get_imports(struct hlcache_handle *h, uint32_t *n);

/* myos: sheets are rewritten before LibCSS reads them (myos/css_myos.c) */
struct myos_vars;
/** does this sheet, or one it imports, use var()? Then it has to be read once more for each page */
bool nscss_uses_vars(struct hlcache_handle *h);
/** add the custom properties of a sheet and its imports */
struct myos_face_rule;
void nscss_faces(struct hlcache_handle *h, void (*found)(void *pw, const struct myos_face_rule *rule), void *pw);
void nscss_live(struct hlcache_handle *h, void (*found)(void *pw, const char *text, size_t length, bool shows, int kind), void *pw);
void nscss_collect_vars(struct hlcache_handle *h, struct myos_vars *vars);
/** the sheet with the custom properties of one page put in. Its imports are added to list, NULL = no memory */
css_stylesheet *nscss_page_sheet(struct hlcache_handle *h, const struct myos_vars *vars,
		css_stylesheet ***list, unsigned int *count);

#endif
