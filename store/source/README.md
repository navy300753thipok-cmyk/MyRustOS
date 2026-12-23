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

# Source code for curl

`curl-8.24.0.pkg` contains two libraries under the GNU LGPL (version 3 or later), as built by Alpine Linux 3.25 (x86_64), unchanged.
Their complete source code, with the build script of Alpine (it uses no patches):

| File | What it is | SHA-256 |
|---|---|---|
| `libidn2-2.3.8.tar.gz` | the original release from https://ftp.gnu.org/gnu/libidn/ | `f557911bf6171621e1f72ff35f5b1825bb35b52ed45325dcdee931e5d3c0787a` |
| `libunistring-1.4.2.tar.xz` | the original release from https://ftp.gnu.org/gnu/libunistring/ | `5b46e74377ed7409c5b75e7a96f95377b095623b689d8522620927964a41499c` |
| `alpine-libidn2-APKBUILD`, `alpine-libunistring-APKBUILD` | build scripts from aports, branch 3.25-stable | |

The rest of that package, and everything in `python-3.14.11.pkg`, has licences that do not ask for the source code
(see `LICENSES.txt` inside each package).

# Source code for git

`git-2.56.1.pkg` contains git 2.56.1 as built by Alpine Linux 3.25 (x86_64), unchanged. git is licensed under the GNU GPL
version 2, so its complete source code is here (Alpine uses no patches). It also contains the two LGPL libraries of the
curl package; their source is listed above.

| File | What it is | SHA-256 |
|---|---|---|
| `git-2.56.1.tar.xz` | the original release from https://www.kernel.org/pub/software/scm/git/ | `f0b0bf89264b9bd2e1c640363e7529643989da76281600473c50745cd34a607f` |
| `alpine-git-APKBUILD` | build script from aports, branch 3.25-stable | |
