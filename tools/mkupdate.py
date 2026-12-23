"""Make an update of the whole OS that installed systems can load from the store (src/update.rs).

usage: python tools/mkupdate.py [--out DIR] [--version X] "what is new" ["one more line" ...]
       (raise the version in Cargo.toml and run build.ps1 first)

Writes myos-VERSION.os (kernel + programs, zlib), update.txt (version, sizes, SHA-256) and update.sig, signed with
the key of the App Store (../keys/appstore.pem, outside the project). Nothing is published until store/ is pushed.
"""
import hashlib
import os
import re
import sys
import zlib

import mkstore

ROOT = mkstore.ROOT


def main():
    args = sys.argv[1:]
    out, version = mkstore.STORE, None
    while args and args[0].startswith("--"):
        if args[0] == "--out":
            out = args[1]
        elif args[0] == "--version":
            version = args[1]
        else:
            sys.exit(__doc__)
        args = args[2:]
    if not args:
        sys.exit(__doc__)
    if version is None:
        version = re.search(r'^version = "([\d.]+)"', open(os.path.join(ROOT, "Cargo.toml"), encoding="utf-8").read(), re.M)[1]
    kernel = open(os.path.join(ROOT, "iso", "boot", "kernel.bin"), "rb").read()
    programs = open(os.path.join(ROOT, "user", "out", "programs.pak"), "rb").read()
    if version.encode() not in kernel:
        sys.exit(f"iso/boot/kernel.bin is not version {version}: run build.ps1")
    name = f"myos-{version}.os"
    target = os.path.join(out, name)
    if os.path.exists(target) and out == mkstore.STORE:
        sys.exit(f"{name} is released already and never changes: raise the version in Cargo.toml")
    head = f"MYPKG1\n{len(kernel)} kernel.bin\n{len(programs)} programs.pak\n\n".encode()
    data = b"MYPKG2\n" + zlib.compress(head + kernel + programs, 9)
    sha = lambda d: hashlib.sha256(d).hexdigest()
    lines = ["MyRustOS update", f"version {version}", f"file {name}", f"size {len(data)}", f"sha256 {sha(data)}",
             f"kernel {sha(kernel)}", f"programs {sha(programs)}"] + ["note " + line for line in args]
    os.makedirs(out, exist_ok=True)
    open(target, "wb").write(data)
    text = os.path.join(out, "update.txt")
    open(text, "w", newline="\n", encoding="utf-8").write("\n".join(lines) + "\n")
    mkstore.run("pkeyutl", "-sign", "-inkey", mkstore.KEY, "-rawin", "-in", text, "-out", os.path.join(out, "update.sig"))
    for old in os.listdir(out):
        if re.fullmatch(r"myos-[\d.]+\.os", old) and old != name:
            os.remove(os.path.join(out, old))  # only the newest is offered; git keeps the others
    print(f"{name}: {len(data)} bytes")


if __name__ == "__main__":
    main()
