# Source code for Linux Tools

`linux-tools-1.38.0*.pkg` contains BusyBox 1.38.0-r9 as built by Alpine Linux 3.25 (x86_64), unchanged.
BusyBox is licensed under the GNU GPL version 2, so its complete source code is here:

| File | What it is | SHA-256 |
|---|---|---|
| `busybox-1.38.0.tar.bz2` | the original release from https://busybox.net/downloads/ | `34f9ea6ff8636f2c9241153b9114eefa9e65674a45318ae1ef95bb5f31c53bb2` |
| `alpine-busybox-1.38.0-r9.tar.gz` | Alpine's patches, configuration (`busyboxconfig`) and build script (`APKBUILD`), from [aports](https://gitlab.alpinelinux.org/alpine/aports) commit `670c4c332e98ff2e88db95867c088c82161d1cf5`, folder `main/busybox` | `8eb83c4c9ba39b2ffbc19181ccb43a49c324761bc3f8edeaf21f530fe46012f3` |

To build it the same way: unpack both, apply the patches in the order `APKBUILD` lists them, and follow its `build()`
(on Alpine: `abuild` in `main/busybox`).

The package also contains the musl 1.2.6 loader (MIT licence, https://musl.libc.org).
