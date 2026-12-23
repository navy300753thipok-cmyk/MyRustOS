# NetSurf on My Rust OS

NetSurf 3.11 (framebuffer frontend) runs as a ring-3 program (`netsurf` in the terminal / the "C" icon area).
It draws into its own window through our window syscalls (18-23) and loads pages through our HTTP syscalls (24, 28, 31).
Built by `tools/build_netsurf.py` (called from `build.ps1`), output `user/out/netsurf.elf`, packed into `programs.pak`.

## Sources (downloaded 2026-12-21, user approved)

From `https://codeload.github.com/netsurf-browser/<name>/tar.gz/refs/tags/release/<version>`, unpacked unchanged except where listed below.

| Package | Version | sha256 of tarball | Licence |
|---|---|---|---|
| netsurf | 3.11 | 380f5bd7ec5cb51746b38a14de86b0a40d6fe9f1fee3261f904c0e099d1483b9 | GPL v2 (artwork + font: MIT) |
| libcss | 0.9.2 | eea107218f4ec53911bbeca9c3eb897f2636c129db299a68ff52c01e73decb22 | MIT |
| libdom | 0.4.2 | d0865df7a4e1782653a7dd69649221d5ab007f78b5bf623009aaf7c8b95ce045 | MIT |
| libhubbub | 0.3.8 | 524129b9a767cfae357201e713b4bc1da415ccef2acd7e010a93a020240a442a | MIT |
| libnsbmp | 0.1.7 | 602c2d8eb20a11236754a9d182fe12ffbef20dbd01d74a94aaf7dfd3157fb6bc | MIT |
| libnsfb | 0.2.2 | 015437fb258256ec082f0c2b2475ea751b0275fd4d6f243f638c5dbd4f100764 | MIT |
| libnsgif | 1.0.0 | 269a0860e24be3de29eff1b91dd0c93adbc86b0225816d48da9b51d585d1b359 | MIT |
| libnslog | 0.1.3 | c8c40edc8952d3fc2602a4da561fced353bbc40c7d04e90fe1c32845dd1d18d4 | MIT |
| libnspsl | 0.1.7 | 7da142c0603b16ab12dcc1e164b8dadb600e834281f6e2fd9c49a11162b92008 | MIT |
| libnsutils | 0.1.1 | 863b21ca159391002c4e63418b22b1c7955db6f393427d2d34572198192b7111 | MIT |
| libparserutils | 0.2.5 | 4c7c45b8c0e2c8c911ecfe6f19c96fbdec9df2d49751f1b6b6b1528f8de3dc65 | MIT |
| libutf8proc | 1.3.1 | 936d3e3fda5e8490c10554626b2129c85268180d6e0729bf9f276c5768fb3eeb | MIT (utf8proc licence) |
| nsgenbind | 0.9 | e4220374563b06437604c68dac2bd7949300ec80df73165366ad26e8b3bef486 | MIT (build tool, runs on the PC only; downloaded 2026-12-22) |
| libwapcaplet | 0.4.3 | be2acf216143b8bb6c2c9ba4111bdfba2ec0f5a671b8f1ed7f9f024df6230e8d | MIT |

Each package keeps its own `COPYING` / `LICENSE.md`.

JavaScript engine: QuickJS-ng (MIT, `third_party/quickjs`), since 2026-12-23. Duktape, which NetSurf ships with, is taken out of this folder;
NetSurf's bindings still use Duktape's API, which `myos/js_myos.c` provides on top of QuickJS.

**GPL note:** `netsurf.elf` is NetSurf (GPL v2) linked with our libc and the MIT libraries, so that program as a whole is GPL v2:
anyone who gets `netsurf.elf` must be able to get its source (all of it is in this folder + `user/libc` + `tools/build_netsurf.py`).
The kernel is a separate program; it only runs netsurf.elf, like Linux runs a GPL program.

## Our own files (`myos/`, written for this port)

- `surface_myos.c` — libnsfb surface: window create/resize/present, events → NetSurf input (mouse, wheel, keys, resize, close).
- `fetch_myos.c` — NetSurf fetcher for http/https using the kernel's async HTTP (syscalls 24/28/31): headers, cookies, POST, redirects, 304, auth.
- `image_myos.c` — PNG/JPEG/WebP content handler using the kernel decoder (syscalls 29/30).
- `main_myos.c` — installs the embedded resources to `$HOME/.netsurf/res`, then starts NetSurf with `-f myos`.
- `webfont_myos.c` — reads WOFF2, WOFF and TrueType files and draws their letters (test: `tools/webfonttest/run.sh`); `webfonts_myos.c` — `@font-face`: which file for which text, loading.
- `brotli.bin` — the word list and tables of RFC 7932, copied out of libbrotlicommon 1.2.1 (Alpine package). MIT: Copyright (c) 2009, 2010, 2013-2016 by the Brotli Authors. Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions: The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
- `zlib_myos.c`, `include/zlib.h`, `include/curl/curl.h` — tiny stand-ins (no compression; only a type name for curl).
- `relayout_myos.c` — lays the page out again after a script changed the DOM (upstream NetSurf lays out once, so nothing a script did later was visible). Keeps form controls, focus and fetched images; several changes share one relayout; the pause between two grows with their cost.
- `thai_myos.c`, `thai_myos.h` — Thai text: marks take no width, and where a line of Thai may end (rules, no dictionary).
- `address_myos.c` — address bar: words become a web search (FrogFind), Thai addresses are shown in Thai.
- `js_myos.c` — Duktape's API on top of QuickJS: every page is a context of its own; objects of the page carry a C pointer scripts cannot reach, and a table made before any script runs decides which browser function may touch which object.
- `modern.js` — today's browser API, written in JavaScript on top of NetSurf's bindings: fetch, XMLHttpRequest, custom elements, shadow roots (as a child with scoped styles), MutationObserver, URL, storage, history, events, Intl (English) ...
- `script_myos.c/.h` — the C half of it: loading with the rules between sites (CORS, cookies, redirects), modules and import maps, boxes and styles, events, address bar.
- `selector_myos.c/.h` — CSS selectors for `querySelector()` and `matches()`.
- `css_myos.c/.h` — rewrites modern CSS into what LibCSS understands (`@layer`, nesting, `:is()`, `calc()`, `oklch()`, media ranges, logical properties ...).
- `csspage_myos.c/.h` — custom properties (`var()`): style sheets that use them are written again for each page.
- `grid_myos.c/.h`, `paint_myos.c/.h` — CSS grid; round corners, shadows, gradients, see-through colours, object-fit.
- `svgdraw_myos.c/.h`, `svg_myos.c/.h` — SVG pictures, as files and inside the page.
- `font_myos.c`, `download_myos.c`, `menu_myos.h` — smooth text, downloads, the menus in the top bar.
- `video_myos.c/.h` — `<video>` and `<audio>`: shows the pictures the kernel decodes (`src/media.rs`, system call 55). The API for scripts (HTMLMediaElement, Media Source Extensions) is in `modern.js`.
- Upstream files changed for this and for web fonts, `:hover`, `:focus`, `::before`/`::after` text and `pointer-events`: `box_construct.c`, `box_special.c`, `interaction.c`, `layout.c`, `layout_internal.h`, `html.c`, `font.c`, `private.h`, `css.c`, `css/select.c`, `image.c`, `browser_window.c`, `plot_style.h`, `Element.bnd`, `Event.bnd`; libdom `element.c` (the list of classes follows the attribute), `event.c`/`node.c` (an event keeps its target alive); libcss: one more property, `-myos-pointer`.
- `welcome.html` — our home page (replaces `res/welcome.html`).
- `icons/` — toolbar pictures for the dark theme (drawn by `tools/art/netsurf.html`).
- `host/` — getopt/unistd shims to build `convert_font` and nsgenbind on Windows; `nsgenbind_lexers.c` + `*-lexer.h` = hand-written scanners that replace flex.
- `tools/minibison.py` — our small LALR(1) parser generator, replaces bison for nsgenbind's two grammars.

Generated at build time (in `user/obj/netsurf/gen`): font tables (`convert_font`), `font-thai.inc` (from `src/font_thai.rs`, GNU Unifont), images (pure-Python PNG decoder), `resources.inc`, Messages, `testament.h`, `duktape/` (JavaScript bindings written by nsgenbind from the `.bnd` and WebIDL files).

## Changes to upstream files

- `netsurf/utils/config.h` — `#if defined(__myos__)` block at the end: what our libc has and has not (no strptime, mmap, regex, IPv6 ...).
- `netsurf/utils/utf8.c` — `utf8_prev`/`utf8_next` clamp instead of `assert` (bad offset from textarea crashed on some Wikipedia pages).
- `netsurf/frontends/framebuffer/fbtk/widget.h` + `fbtk/text.c` — click on the address bar selects all text (highlighted); typing replaces it.
- `netsurf/frontends/framebuffer/schedule.c` — timer is due when `now >= due` (was `>`): our clock moves in 10 ms steps, and `>` made the main loop spin at 100% CPU.

Thai (2026-12-22), all marked `myos` in the source:

- `netsurf/frontends/framebuffer/font_internal.c/.h`, `framebuffer.c` — Thai glyphs, marks drawn over the letter before them, line breaks.
- `netsurf/content/handlers/html/layout.c`, `netsurf/desktop/textarea.c` — break Thai text without spaces.
- `netsurf/frontends/framebuffer/fbtk/event.c`, `fbtk/text.c` — typed characters arrive as code points (0x10000 + character); the address bar edits UTF-8, Delete works.
- `netsurf/frontends/framebuffer/gui.c` — window title = page title, `address_myos.c` hooks.
- `libhubbub/src/charset/detect.c` — a page that names no charset but is valid UTF-8 is read as UTF-8 (was Windows-1252).
- `libparserutils/src/charset/codecs/codec_ext8.c`, `build/Aliases` — Windows-874 / TIS-620.

Smooth text (2026-12-22): `font_internal.c`, `framebuffer.c`, `fbtk/text.c` in `netsurf/frontends/framebuffer/` call `myos/font_myos.c`;
`myos/font_web.bin` is made from Inter and Noto Sans Thai (OFL 1.1, see `third_party/fonts/`).

Light theme (2026-12-22): the colours in `netsurf/frontends/framebuffer/fbtk.h` and `fbtk/text.c` depend on `myos_light`,
set from system call 50 in `myos/main_myos.c`, which also turns the toolbar pictures dark and recolours the start page.

Menus in the top bar (2026-12-22): `myos/menu_myos.h`, `surface_myos.c`, `myos_menu()` in `gui.c`, `fbtk_get_focus` / `fbtk_select_text`
in `fbtk/`; `clipboard.c` uses the clipboard of the OS (system call 52).

Downloads (2026-12-23): `myos/download_myos.c`; `gui.c` registers it, Shift + click on a link downloads it, View > Download this page.

Dark theme (2026-12-22): `fbtk.h` (colours), `gui.c`, `fbtk/scroll.c`, `fbtk/text.c`, `fbtk/osk.c` in `netsurf/frontends/framebuffer/`.

JavaScript (2026-12-22), all marked `myos` in the source:

- `nsgenbind/src/utils.c` — the buffer for a temporary file name was too short for a real process id (on Windows every output file was deleted).
- `libdom/bindings/hubbub/parser.c` — text after text goes into the same node (`join_text`): Thai written as `&#3586;&#3656;` was one node per character.
- `libdom/src/core/node.c` — listeners on the clicked element ran twice (at target, then again while bubbling).
- `netsurf/content/handlers/html/` — hooks for the relayout: `html.c`, `private.h`, `html.h`, `dom_event.c`, `css.c`, `object.c`, `forms.c`, `form.c`, `form_internal.h`, `box_special.c`, `box_textarea.c`, `box_construct.c/.h`, `box_manipulate.c`; also `../css/select.c/.h` and `desktop/textarea.c/.h`.
- `box.h`, `box_construct.c`, `interaction.c` — a click on text goes to the element the text is in (was the enclosing block, so `onclick` on links never ran); `preventDefault()` / `return false` stops links and form buttons.
- `javascript/duktape/HTMLElement.bnd` + `generics.js` — `element.style` reads and writes the `style` attribute (was an empty dummy).

Modern pages (2026-12-23), marked `myos` in the source:

- `libcss/` — 15 properties of our own (`-myos-*`, text values): `src/parse/properties/myos_text.c`, `src/select/properties/myos_text.c`, `css_computed_myos_text()`, `select_config.py` and the files it generates.
- `libdom/src/utils/validate.c` — attribute names follow HTML, not XML (`@click`, `.value`); `src/events/dispatch.c` — changing text that is in no element crashed.
- `netsurf/content/handlers/css/` (`css.c/.h`, `utils.h`), `html/css.c`, `html/layout.c`, `layout_flex.c`, `redraw.c`, `box_construct.c`, `box_inspect.c`, `box_special.c`, `image/image.c`, `frontends/framebuffer/framebuffer.c` — grid, `gap`, `order`, `justify-content`, `display: contents`, closed `<details>`, painting, inline SVG, `srcset`; `<style>` in a template or taken out of the page no longer counts; `res/default.css` knows younger elements.
- `html/script.c`, `html/html.c`, `html/dom_event.c` — modules, import maps, `nomodule`, load/error events; async scripts no longer hold up the first display.
- `html/interaction.c`, `box_textarea.c`, `form.c`, `object.c` — mouse, key, focus, input, change and submit events.
- `desktop/frames.c/.h`, `browser_private.h` — iframes survive a relayout, and scripts can add some.
- `javascript/duktape/` — `dukky.c` (one context per page), `duktape.h` (now ours), `generics.js` (written again), `Window.bnd`, `Console.bnd`; `EventTarget.bnd`: a second listener replaced the first and none could be removed; several `.bnd` files and `nsgenbind/src/duk-libdom-generated.c`: text with letters beyond ASCII was cut short. `polyfill.js` and `duk_*.h` are gone.

## JavaScript: what works and what does not

Works: ES2023 with modules and `import()`, `fetch`, XMLHttpRequest, promises, custom elements, observers, `localStorage` (one file per site in
`~/.netsurf/storage`), history, forms and their events, iframes. Sites checked: GitHub, MDN, BBC News, Wikipedia, DuckDuckGo, react.dev, vuejs.org, python.org.
A script that runs longer than 10 seconds is stopped; the page freezes until then. Test pages: `tools/webtest`.

Does not work: video and sound, canvas beyond the basics, WebGL, WebSocket (never connects), workers, WebAssembly, AVIF pictures, `<picture>` sources,
web fonts, CSS animations and `:hover`, custom properties set on elements other than `<html>` and `<body>`, synchronous XMLHttpRequest, reading into iframes.
YouTube starts but shows no list of videos.
