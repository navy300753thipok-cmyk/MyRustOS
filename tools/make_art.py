"""Draw the icons and the wallpaper of the desktop (needs Microsoft Edge; build.ps1 uses the finished files).

usage: python tools/make_art.py [icons] [lake] [netsurf] [fonts]

tools/art/icons.html -> src/art/icons.bin   (zlib: names, then premultiplied BGRA pictures in four sizes)
tools/art/lake.html  -> src/art/lake.jpg    (1920 x 1080)
tools/art/netsurf.html -> third_party/netsurf/myos/icons/*.png  (toolbar of NetSurf)
tools/art/fonts.html -> src/font_smooth.bin  (smooth text, read by src/smooth.rs)
                        third_party/netsurf/myos/font_web.bin  (web pages, read by font_myos.c)
All are drawn by our own code: no picture or icon of anybody else is used.
"""
import base64, os, struct, subprocess, sys, tempfile, zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
SIZES = (18, 28, 44, 56, 88)


def run(name):
    page = "file:///" + os.path.join(ROOT, "tools", "art", name).replace("\\", "/")
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
        r = subprocess.run([EDGE, "--headless=new", "--no-first-run", "--enable-unsafe-swiftshader", "--allow-file-access-from-files", f"--user-data-dir={profile}",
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


def letters_of(name):
    """The characters a TrueType font has (its cmap table, formats 4 and 12)."""
    d = open(os.path.join(ROOT, "third_party", "fonts", name), "rb").read()
    u16, u32 = (lambda i: struct.unpack_from(">H", d, i)[0]), (lambda i: struct.unpack_from(">I", d, i)[0])
    cmap = next(u32(12 + i * 16 + 8) for i in range(u16(4)) if d[12 + i * 16:16 + i * 16] == b"cmap")
    have = set()
    for t in {cmap + u32(cmap + 4 + i * 8 + 4) for i in range(u16(cmap + 2))}:
        if u16(t) == 12:
            for i in range(u32(t + 12)):
                have.update(range(u32(t + 16 + i * 12), u32(t + 20 + i * 12) + 1))
        elif u16(t) == 4:
            n = u16(t + 6)
            for i in range(0, n, 2):
                have.update(range(u16(t + 16 + n + i), u16(t + 14 + i) + 1))
    return have


def fonts(page="fonts.html", count=3, target=os.path.join("src", "font_smooth.bin")):
    """For each face u32 letters, the letters, then the tables; see src/smooth.rs."""
    faces, bits = [{"G": [], "B": {}, "V": {}} for _ in range(count)], bytearray()
    have = letters_of("Inter.ttf") | letters_of("NotoSansThai.ttf") | set(range(0xF700, 0xF800))
    for line in run(page):
        kind, *rest = line.split(" ")
        if kind == "G":
            face, code, advance = map(int, rest[:3])
            if code not in have:
                continue
            entry = struct.pack("<HH", code, advance)
            for part in rest[3:]:
                x, y, w, h, dots = part.split(",")
                entry += struct.pack("<bbBBI", int(x), int(y), int(w), int(h), len(bits))
                dots = [int(d, 16) for d in dots]
                dots += [0] * (len(dots) % 2)
                bits += bytes(a | b << 4 for a, b in zip(dots[::2], dots[1::2]))
            faces[face]["G"].append((code, entry))
        elif kind in ("B", "V"):
            face, code, *moves = map(int, rest)
            faces[face][kind][code] = moves
    out = b""
    assert len({len(f["G"]) for f in faces}) == 1  # smooth.rs counts on faces of one size
    for f in faces:
        out += struct.pack("<I", len(f["G"])) + b"".join(e for _, e in sorted(f["G"]))
        for code in range(0xE01, 0xE2F):
            out += struct.pack("<6b", *f["B"][code])
        for code in (0xE31, 0xE34, 0xE35, 0xE36, 0xE37, 0xE47, 0xE4D):
            out += struct.pack("<2b", *f["V"][code])
        out += bytes(-len(out) % 4)
    with open(os.path.join(ROOT, target), "wb") as f:
        f.write(out + bits)
    print(f"{target}: {[len(f['G']) for f in faces]} letters, {len(out) + len(bits)} bytes")
    if "-v" in sys.argv:
        for code in range(0xE01, 0xE2F):
            print(chr(code).encode("unicode_escape").decode(), faces[0]["B"][code])
        print(faces[0]["V"])


if __name__ == "__main__":
    wanted = sys.argv[1:] or ["icons", "lake", "netsurf", "fonts"]
    if "netsurf" in wanted:
        netsurf()
    if "fonts" in wanted:
        fonts()
        fonts("fonts.html?web", 2, os.path.join("third_party", "netsurf", "myos", "font_web.bin"))
    if "icons" in wanted:
        icons()
    if "lake" in wanted:
        lake()
