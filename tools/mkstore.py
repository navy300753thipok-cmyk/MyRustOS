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
import subprocess
import sys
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

APPS = [
    # id, name, about, version, icon colour, accent colour, art
    ("calculator", "Calculator", "Sums with brackets", "1.0.0", (58, 110, 230), (255, 176, 60), CALCULATOR),
    ("calendar", "Calendar", "Month view, any year", "1.0.0", (222, 72, 72), (255, 150, 140), CALENDAR),
    ("clock", "Clock", "Clock and stopwatch", "1.0.0", (24, 160, 140), (230, 90, 80), CLOCK),
]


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
        data = open(os.path.join(ROOT, "user", "out", app + ".elf"), "rb").read()
        file = f"{app}-{version}.elf"
        target = os.path.join(STORE, file)
        if os.path.exists(target) and open(target, "rb").read() != data:
            sys.exit(f"{file} changed but its version did not: raise the version in tools/mkstore.py")
        open(target, "wb").write(data)
        keep.add(file)
        rows = art.strip("\n").split("\n")
        assert len(rows) == 16 and all(len(r) == 16 for r in rows), f"{app}: the icon must be 16 x 16"
        lines += [f"app {app}", f"name {name}", f"about {about}", "by My Rust OS", f"version {version}",
                  "color %d %d %d" % color, "accent %d %d %d" % accent, "art " + "".join(rows),
                  f"file {file}", f"size {len(data)}", f"sha256 {hashlib.sha256(data).hexdigest()}"]
        print(f"{name} {version}: {len(data)} bytes")
    index = os.path.join(STORE, "index.txt")
    open(index, "w", newline="\n", encoding="utf-8").write("\n".join(lines) + "\n")
    run("pkeyutl", "-sign", "-inkey", KEY, "-rawin", "-in", index, "-out", os.path.join(STORE, "index.sig"))
    for old in os.listdir(STORE):
        if old.endswith(".elf") and old not in keep:
            os.remove(os.path.join(STORE, old))
    print("store/ is ready")


if __name__ == "__main__":
    main()
