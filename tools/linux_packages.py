"""Packages of unchanged Alpine Linux programs for the App Store (used by mkstore.py).

The .apk files are not in this repository: put them in ../dl/alpine-pkgs/ (Alpine v3.25, main, x86_64).
Their SHA-256 is checked against tools/linux_packages.sha256, which was written after checking them against
the index signed by Alpine. Without the downloads mkstore.py keeps the .pkg that is already in store/.

A package is "MYPKG2\n" + zlib("MYPKG1\n", "SIZE NAME\n" ..., "\n", the files): see unpack() in src/apps.rs.
"""
import hashlib
import io
import os
import sys
import tarfile
import zipfile
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FOLDER = os.path.join(os.path.dirname(ROOT), "dl", "alpine-pkgs")
SUMS = os.path.join(ROOT, "tools", "linux_packages.sha256")
LOADER = "ld-musl-x86_64.so.1"

# package: (apk files, {name in our package: path in the apk files}, text of "commands")
CURL = {
    "apk": ["curl-8.24.0-r0", "libcurl-8.24.0-r0", "musl-1.2.6-r7", "zlib-1.4-r0", "ca-certificates-bundle-20261020-r0", "brotli-libs-1.2.1-r0",
            "c-ares-1.34.9-r0", "libcrypto3-3.5.10-r0", "libssl3-3.5.10-r0", "libidn2-2.3.8-r0", "libunistring-1.4.2-r0", "libpsl-0.21.5-r3",
            "nghttp2-libs-1.71.0-r0", "zstd-libs-1.6.0-r1"],
    "files": {
        "curl": "usr/bin/curl", LOADER: "lib/" + LOADER, "cert.pem": "etc/ssl/certs/ca-certificates.crt",
        "lib/libcurl.so.4": "usr/lib/libcurl.so.4.8.0", "lib/libz.so.1": "usr/lib/libz.so.1.4",
        "lib/libbrotlicommon.so.1": "usr/lib/libbrotlicommon.so.1.2.1", "lib/libbrotlidec.so.1": "usr/lib/libbrotlidec.so.1.2.1",
        "lib/libcares.so.2": "usr/lib/libcares.so.2.19.8", "lib/libcrypto.so.3": "usr/lib/libcrypto.so.3", "lib/libssl.so.3": "usr/lib/libssl.so.3",
        "lib/libidn2.so.0": "usr/lib/libidn2.so.0.4.0", "lib/libunistring.so.5": "usr/lib/libunistring.so.5.2.1",
        "lib/libpsl.so.5": "usr/lib/libpsl.so.5.3.5", "lib/libnghttp2.so.14": "usr/lib/libnghttp2.so.14.30.0", "lib/libzstd.so.1": "usr/lib/libzstd.so.1.6.0",
    },
    "commands": "curl: curl\nenv CURL_CA_BUNDLE=$HERE/cert.pem\nenv LD_LIBRARY_PATH=$HERE/lib\n",
}
# git runs its helpers by name: git-remote-https is the same program as git-remote-http (links are not possible in a package)
GIT = {
    "apk": ["git-2.56.1-r0", "git-init-template-2.56.1-r0", "pcre2-10.49-r0", "libexpat-2.11.0-r0"] + CURL["apk"][1:],
    "files": {
        **{ours: theirs for ours, theirs in CURL["files"].items() if ours != "curl"},
        "git": "usr/bin/git", "git-core/git-remote-http": "usr/libexec/git-core/git-remote-http", "git-core/git-remote-https": "usr/libexec/git-core/git-remote-http",
        "lib/libpcre2-8.so.0": "usr/lib/libpcre2-8.so.0.16.1", "lib/libexpat.so.1": "usr/lib/libexpat.so.1.14.0",
    },
    # PAGER=cat: the Terminal scrolls back by itself (git config --global core.pager less changes it)
    # the scripts of git need sh from Linux Tools; the editor for commit messages is its vi
    "commands": "git: git git-receive-pack git-upload-pack git-upload-archive\nenv GIT_EXEC_PATH=$HERE/git-core\nenv GIT_TEMPLATE_DIR=$HERE/templates\nenv GIT_SSL_CAINFO=$HERE/cert.pem\n"
                "env GIT_CONFIG_NOSYSTEM=1\nenv PAGER=cat\nenv LD_LIBRARY_PATH=$HERE/lib\n",
}
GIT_SCRIPTS = ("git-sh-setup", "git-sh-i18n", "git-sh-i18n--envsubst", "git-submodule", "git-filter-branch", "git-merge-octopus", "git-merge-one-file", "git-merge-resolve", "git-request-pull")
PYTHON = {
    "apk": ["python3-3.14.11-r0", "musl-1.2.6-r7", "zlib-1.4-r0", "ca-certificates-bundle-20261020-r0", "libcrypto3-3.5.10-r0", "libssl3-3.5.10-r0",
            "libexpat-2.11.0-r0", "libbz2-1.0.8-r6", "libffi-3.8.3-r0", "xz-libs-5.8.5-r0", "mpdecimal-4.0.1-r0", "libncursesw-6.6_p20261114-r0",
            "libpanelw-6.6_p20261114-r0", "ncurses-terminfo-base-6.6_p20261114-r0", "sqlite-libs-3.54.1-r1"],
    "files": {
        "python3": "usr/bin/python3.14", LOADER: "lib/" + LOADER, "cert.pem": "etc/ssl/certs/ca-certificates.crt",
        "lib/libpython3.14.so.1.0": "usr/lib/libpython3.14.so.1.0", "lib/libz.so.1": "usr/lib/libz.so.1.4",
        "lib/libcrypto.so.3": "usr/lib/libcrypto.so.3", "lib/libssl.so.3": "usr/lib/libssl.so.3", "lib/libexpat.so.1": "usr/lib/libexpat.so.1.14.0",
        "lib/libbz2.so.1": "usr/lib/libbz2.so.1.0.8", "lib/libffi.so.8": "usr/lib/libffi.so.8.5.3", "lib/liblzma.so.5": "usr/lib/liblzma.so.5.8.5",
        "lib/libmpdec.so.4": "usr/lib/libmpdec.so.4.0.1", "lib/libncursesw.so.6": "usr/lib/libncursesw.so.6.6", "lib/libpanelw.so.6": "usr/lib/libpanelw.so.6.6",
        "lib/libsqlite3.so.0": "usr/lib/libsqlite3.so.3.54.1", "terminfo/l/linux": "etc/terminfo/l/linux",
    },
    "commands": "python3: python3 python\npython3 -m pip: pip pip3\nenv PYTHONHOME=$HERE\nenv PYTHONDONTWRITEBYTECODE=1\nenv SSL_CERT_FILE=$HERE/cert.pem\n"
                # pip installs into the home folder, so an update of this package does not remove what was installed
                "env PYTHONUSERBASE=$HOME/.local\nenv PIP_USER=1\nenv PIP_NO_CACHE_DIR=1\nenv PIP_DISABLE_PIP_VERSION_CHECK=1\n"
                "env TERMINFO=$HERE/terminfo\nenv LD_LIBRARY_PATH=$HERE/lib\n",
}
# parts of the standard library that cannot work here or only test Python itself
NO_FOLDERS = ("test/", "idlelib/", "tkinter/", "turtledemo/", "ensurepip/", "pydoc_data/", "lib-dynload/", "site-packages/", "config-3.14-x86_64-linux-musl/")
NO_MODULES = ("_test", "_xxtest", "xx", "_ctypes_test", "readline")  # readline is GPL and needs its source next to it


def read_apks(names):
    sums = dict(reversed(l.split()) for l in open(SUMS, encoding="utf-8") if l.strip())
    out = {}
    for name in names:
        path = os.path.join(FOLDER, name + ".apk")
        if not os.path.exists(path):
            return None
        data = open(path, "rb").read()
        if hashlib.sha256(data).hexdigest() != sums.get(name + ".apk"):
            sys.exit(f"{path} is not the file we checked")
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz", ignore_zeros=True) as t:
            members = [m for m in t if not m.name.startswith(".")]
            out.update({m.name: t.extractfile(m).read() for m in members if m.isfile()})
    return out


def add_python(files, apk):
    top = "usr/lib/python3.14/"
    # the C modules: the long "cpython-314-x86_64-linux-musl" in the names is optional and too long for our file system
    for path, data in apk.items():
        if path.startswith(top + "lib-dynload/") and path.endswith(".so"):
            module = os.path.basename(path).split(".")[0]
            if not module.startswith(NO_MODULES):
                files[f"lib/python3.14/lib-dynload/{module}.so"] = data
    # pip: the wheel that comes with Python (ensurepip), used as it is; the .pth file puts it on the path of Python
    wheel = [p for p in apk if "/ensurepip/_bundled/pip-" in p]
    files["lib/pip.whl"] = apk[wheel[0]]
    files["lib/python3.14/site-packages/pip.pth"] = b"../../pip.whl\n"
    # the modules written in Python: one zip, which Python can import from
    packed = io.BytesIO()
    with zipfile.ZipFile(packed, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for path in sorted(p for p in apk if p.startswith(top) and p.endswith(".py")):
            name = path[len(top):]
            if not name.startswith(NO_FOLDERS):
                z.writestr(zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0)), apk[path], zipfile.ZIP_DEFLATED, 9)
    files["lib/python314.zip"] = packed.getvalue()


def package(app):
    """The .pkg of this app, or None without the downloads."""
    spec = {"curl": CURL, "python": PYTHON, "git": GIT}[app]
    apk = read_apks(spec["apk"])
    if apk is None:
        return None
    files = {ours: apk[theirs] for ours, theirs in spec["files"].items()}
    if app == "python":
        add_python(files, apk)
    if app == "git":
        files |= {"git-core/" + name: apk["usr/libexec/git-core/" + name] for name in GIT_SCRIPTS}
        top = "usr/share/git-core/templates/"
        files |= {"templates/" + path[len(top):]: data for path, data in apk.items() if path.startswith(top)}
    files["commands"] = spec["commands"].encode()
    licenses = os.path.join(ROOT, "third_party", app, "LICENSES.txt")
    files["LICENSES.txt"] = open(licenses, "rb").read().replace(b"\r\n", b"\n")
    head = "MYPKG1\n" + "\n".join(f"{len(data)} {name}" for name, data in files.items()) + "\n\n"
    whole = head.encode() + b"".join(files.values())
    print(f"{app}: {len(files)} files, {len(whole)} bytes on the disk")
    return b"MYPKG2\n" + zlib.compress(whole, 9)
