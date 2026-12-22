"""Draw the icons and the wallpaper of the desktop (needs Microsoft Edge; build.ps1 uses the finished files).

usage: python tools/make_art.py [icons] [lake] [netsurf]

tools/art/icons.html -> src/art/icons.bin   (zlib: names, then premultiplied BGRA pictures in four sizes)
tools/art/lake.html  -> src/art/lake.jpg    (1920 x 1080)
tools/art/netsurf.html -> third_party/netsurf/myos/icons/*.png  (toolbar of NetSurf)
All are drawn by our own code: no picture or icon of anybody else is used.
"""
import base64, os, struct, subprocess, sys, tempfile, zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
SIZES = (18, 28, 44, 56)


def run(name):
    page = "file:///" + os.path.join(ROOT, "tools", "art", name).replace("\\", "/")
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
        r = subprocess.run([EDGE, "--headless=new", "--no-first-run", "--enable-unsafe-swiftshader", f"--user-data-dir={profile}",
                            "--virtual-time-budget=60000", "--dump-dom", page], capture_output=True, timeout=300)
    text = r.stdout.decode("utf-8", "replace").split('<pre id="out">')[1].split("</pre>")[0]
    if "END" not in text:
        sys.exit(f"{name}: {text[:2000]}")
    return text.splitlines()


def icons():
    names, pictures = [], b""
    for line in run("icons.html"):
        if line.startswith("ICON"):
            _, name, size, data = line.split()
            if int(size) == SIZES[0]:
                names.append(name)
            data = base64.b64decode(data)
            assert len(data) == int(size) ** 2 * 4
            pictures += data
    with open(os.path.join(ROOT, "src", "art", "icons.bin"), "wb") as f:
        f.write(zlib.compress(pictures, 9))
    print(len(names), "icons:", " ".join(names))


def lake():
    data = base64.b64decode(run("lake.html")[0].split()[1])
    with open(os.path.join(ROOT, "src", "art", "lake.jpg"), "wb") as f:
        f.write(data)
    print("lake.jpg", len(data), "bytes")


def netsurf():
    folder = os.path.join(ROOT, "third_party", "netsurf", "myos", "icons")
    os.makedirs(folder, exist_ok=True)
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    for line in run("netsurf.html"):
        if line.startswith("PNG"):
            _, name, size, data = line.split()
            size, data = int(size), base64.b64decode(data)
            rows = b"".join(b"\0" + data[y * size * 4:(y + 1) * size * 4] for y in range(size))
            with open(os.path.join(folder, name + ".png"), "wb") as f:
                f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
                        + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))
    print("NetSurf icons:", len(os.listdir(folder)))


if __name__ == "__main__":
    wanted = sys.argv[1:] or ["icons", "lake", "netsurf"]
    if "netsurf" in wanted:
        netsurf()
    if "icons" in wanted:
        icons()
    if "lake" in wanted:
        lake()
