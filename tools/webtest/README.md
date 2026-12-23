# Test pages for NetSurf

Serve this folder on the PC (`python -m http.server 8097 --bind 127.0.0.1`) and open `http://10.0.2.2:8097/js.html` inside QEMU.

| Page | What it checks |
|---|---|
| `js.html` | 38 checks of JavaScript and the browser API; the page shows "0 of 38 failed" |
| `ui.html` | events: typing, focus, labels, forms, hover, `#hash`; after 35 seconds a script that never ends (stopped after 10 seconds) |
| `fuzz.html?s=1` | calls every browser function with random objects; NetSurf must stay alive |
| `modern.html`, `svg.html` | CSS (grid, var(), gradients ...) and SVG, to look at |

They also POST their results to port 8095 of the PC (any server that accepts POST), which tests may read; without one nothing is lost.
Errors of scripts are written to `~/netsurf.log` when that file exists before NetSurf starts, the box tree to `~/box.txt` in the same way.
