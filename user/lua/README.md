# Lua 5.4.7 for My Rust OS

`src/` is the unmodified Lua 5.4.7 source from https://www.lua.org/ftp/lua-5.4.7.tar.gz
(sha256 9fbf5e28ef86c69858f6d3d34eccc32e911c1a28b4120ff3e84aaa70cfbf1e30), downloaded 2026-12-21.
Lua is MIT-licensed: Copyright (C) 1994-2024 Lua.org, PUC-Rio. The full notice is at the end of `src/lua.h`.
`luac.c` (the stand-alone compiler) is left out.

It is built against our own C library (`user/libc`) by `tools/build_c.py` and runs as a ring-3 program (`lua` in Terminal).
