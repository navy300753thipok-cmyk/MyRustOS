"""Make the App Store folder (store/): app files, a list of them, and a digital signature of the list.

usage: python tools/mkstore.py            build store/ from user/out/*.elf (run build.ps1 first)
       python tools/mkstore.py --new-key  make the signing key (once)

The list holds the SHA-256 of every app file and is signed with Ed25519. The OS carries only the public key
(store/public.key), so it can check that a list is ours, but nobody can make a new one without the private key.
The private key lives OUTSIDE the project: ../keys/appstore.pem (or set MYOS_STORE_KEY). Never publish it.
"""
import hashlib
import os
import shutil
import linux_packages
import subprocess
import sys
import tarfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STORE = os.path.join(ROOT, "store")
KEY = os.environ.get("MYOS_STORE_KEY", os.path.join(os.path.dirname(ROOT), "keys", "appstore.pem"))
OPENSSL = shutil.which("openssl") or r"C:\Program Files\Git\usr\bin\openssl.exe"

# 16 x 16 pixel art: # white, o dark, + the light accent, . nothing (the icon colour shows)
CALCULATOR = """
................
..############..
..#oooooooooo#..
..#oooooooo+o#..
..#oooooooooo#..
..############..
..#oo#oo#oo#++..
..#oo#oo#oo#++..
..############..
..#oo#oo#oo#++..
..#oo#oo#oo#++..
..############..
..#oo#oo#oo#++..
..#oo#oo#oo#++..
..############..
................"""
CALENDAR = """
................
...oo......oo...
.##oo######oo##.
.#+oo++++++oo+#.
.#++++++++++++#.
.##############.
.##############.
.##oooooooo####.
.##oooooooo####.
.########oo####.
.#######oo#####.
.######oo######.
.#####oo#######.
.#####oo#######.
.##############.
................"""
CLOCK = """
................
.....######.....
...##########...
..####+oo+####..
..#####oo#####..
.######oo######.
.######oo######.
.#+####oo####+#.
.#+####ooooo#+#.
.######ooooo###.
.##############.
..############..
..#####++#####..
...##########...
.....######.....
................"""

TOOLS = """
................
................
.##############.
.#oooooooooooo#.
.#oooooooooooo#.
.#o++ooooooooo#.
.#oo++oooooooo#.
.#ooo++ooooooo#.
.#oo++oooooooo#.
.#o++ooooooooo#.
.#ooooo+++++oo#.
.#oooooooooooo#.
.#oooooooooooo#.
.##############.
................
................"""

# Linux Tools: BusyBox and its library loader, exactly as Alpine Linux builds them
ALPINE = os.path.join(os.path.dirname(ROOT), "dl", "alpine", "alpine-minirootfs-3.25.1-x86_64.tar.gz")
ALPINE_SHA256 = "b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53"
# commands that make sense here: not the ones for disks, services, users or the network of a real Linux
LINUX_COMMANDS = """[ [[ ash awk base64 basename bbconfig bc bunzip2 busybox bzcat bzip2 cat chgrp chmod chown cksum clear cmp comm cp cpio cut date dc dd
df diff dirname dos2unix du echo ed egrep env expand expr factor false fgrep find fold free getopt grep groups gunzip gzip
head hexdump hostid id install less link ln ls lzcat lzma md5sum mkdir mktemp more mv nice nl nohup nproc od paste pidof
printenv printf pwd readlink realpath rev rm rmdir sed seq setsid sh sha1sum sha256sum sha3sum sha512sum shred shuf sleep
sort split stat strings sum sync tac tail tar tee test time timeout tr tree true truncate tty uname unexpand uniq unix2dos
unlink unlzma unxz unzip uptime usleep uudecode uuencode vi watch wc which whoami xargs xxd xzcat yes zcat""".split()

CURL = """
................
................
................
.....####.......
...##....##.....
..##......##....
..##............
..##....++..++..
..##....++..++..
..##............
..##......##....
...##....##.....
.....####.......
................
................
................
"""
PYTHON = """
................
.....######.....
....#.######....
....########....
........####....
..##########.+..
.###########.++.
.####........++.
.###.++++++++++.
.###.++++++++++.
..##.+++++++++..
.....++++.......
.....+++++++....
.....+++++.+....
......+++++.....
................
"""

GIT = """
................
................
.....##.........
.....##.........
......##........
.......##.......
.......###......
.......#.##.....
.......#..##....
.......#...##...
.......#........
......##........
......##........
................
................
................
"""

APPS = [
    # id, name, about, version, icon colour, accent colour, art
    ("calculator", "Calculator", "Sums with brackets", "1.2.0", (58, 110, 230), (255, 176, 60), CALCULATOR),
    ("calendar", "Calendar", "Month view, any year", "1.3.0", (222, 72, 72), (255, 150, 140), CALENDAR),
    ("clock", "Clock", "Clock and stopwatch", "1.2.0", (24, 160, 140), (230, 90, 80), CLOCK),
    ("curl", "curl", "Download from the Terminal", "8.24.0", (20, 60, 90), (110, 220, 200), CURL),
    ("git", "git", "Versions of your code, GitHub", "2.56.1", (222, 76, 40), (255, 210, 190), GIT),
    ("python", "Python", "Write and run Python, pip", "3.14.11.1", (48, 105, 152), (255, 212, 59), PYTHON),
    ("linux-tools", "Linux Tools", "sh, vi, grep, find, awk", "1.38.0.2", (52, 58, 78), (120, 230, 140), TOOLS),
]


MAKERS = {"linux-tools": "BusyBox", "curl": "curl.se", "git": "git-scm.com", "python": "Python.org"}  # command line packages


def linux_tools():
    """The package for Linux Tools (see unpack() in src/apps.rs), or None without the Alpine download."""
    if not os.path.exists(ALPINE):
        return None
    if hashlib.sha256(open(ALPINE, "rb").read()).hexdigest() != ALPINE_SHA256:
        sys.exit(f"{ALPINE} is not the file we checked")
    with tarfile.open(ALPINE) as t:
        read = lambda name: t.extractfile("./" + name).read()
        applets = {os.path.basename(m.name) for m in t.getmembers() if m.issym() and m.linkname == "/bin/busybox"} | {"busybox"}
        names = [c for c in LINUX_COMMANDS if c in applets]
        files = {
            "busybox": read("bin/busybox"),
            "ld-musl-x86_64.so.1": read("lib/ld-musl-x86_64.so.1"),
            "commands": ("busybox: " + " ".join(names) + "\n").encode(),
            "LICENSES.txt": open(os.path.join(ROOT, "third_party", "linux-tools", "LICENSES.txt"), "rb").read().replace(b"\r\n", b"\n"),
        }
    print(f"Linux Tools: {len(names)} commands (not in this BusyBox: {' '.join(sorted(set(LINUX_COMMANDS) - applets)) or 'none'})")
    head = "MYPKG1\n" + "\n".join(f"{len(data)} {name}" for name, data in files.items()) + "\n\n"
    return head.encode() + b"".join(files.values())


def run(*args):
    return subprocess.run([OPENSSL, *args], check=True, capture_output=True).stdout


def new_key():
    if os.path.exists(KEY):
        sys.exit(f"{KEY} already exists: a new key would make every installed OS refuse the store")
    os.makedirs(os.path.dirname(KEY), exist_ok=True)
    run("genpkey", "-algorithm", "ed25519", "-out", KEY)
    print("made", KEY, "- keep a copy somewhere safe, never publish it")


def main():
    if "--new-key" in sys.argv:
        new_key()
    if not os.path.exists(KEY):
        sys.exit(f"no signing key at {KEY} (python tools/mkstore.py --new-key)")
    os.makedirs(STORE, exist_ok=True)
    public = run("pkey", "-in", KEY, "-pubout", "-outform", "DER")[-32:]  # the raw key is the end of the DER form
    known = os.path.join(STORE, "public.key")
    if os.path.exists(known) and open(known, "rb").read() != public:
        sys.exit("store/public.key belongs to another key: this would lock out every installed OS")
    open(known, "wb").write(public)

    lines = ["MYSTORE1", f"serial {int(time.time())}"]
    keep = set()
    for app, name, about, version, color, accent, art in APPS:
        tools = app in MAKERS
        file = f"{app}-{version}.{'pkg' if tools else 'elf'}"
        target = os.path.join(STORE, file)
        if tools:
            data = linux_packages.package(app) if app != "linux-tools" else linux_tools()
            data = data or open(target, "rb").read()  # no download here: keep the package as it was
        else:
            data = open(os.path.join(ROOT, "user", "out", app + ".elf"), "rb").read()
        if os.path.exists(target) and open(target, "rb").read() != data:
            # a released file never changes (people already have it under this version)
            print(f"NOTE: {name} differs from the released {version}; it stays as released. Raise its version to publish the new one")
            data = open(target, "rb").read()
        open(target, "wb").write(data)
        keep.add(file)
        rows = art.strip("\n").split("\n")
        assert len(rows) == 16 and all(len(r) == 16 for r in rows), f"{app}: the icon must be 16 x 16"
        lines += [f"app {app}", f"kind {'tools' if tools else 'app'}", f"name {name}", f"about {about}", "by " + MAKERS.get(app, "My Rust OS"), f"version {version}",
                  "color %d %d %d" % color, "accent %d %d %d" % accent, "art " + "".join(rows),
                  f"file {file}", f"size {len(data)}", f"sha256 {hashlib.sha256(data).hexdigest()}"]
        print(f"{name} {version}: {len(data)} bytes")
    index = os.path.join(STORE, "index.txt")
    open(index, "w", newline="\n", encoding="utf-8").write("\n".join(lines) + "\n")
    run("pkeyutl", "-sign", "-inkey", KEY, "-rawin", "-in", index, "-out", os.path.join(STORE, "index.sig"))
    for old in os.listdir(STORE):
        if old.endswith((".elf", ".pkg")) and old not in keep:
            os.remove(os.path.join(STORE, old))
    print("store/ is ready")


if __name__ == "__main__":
    main()
