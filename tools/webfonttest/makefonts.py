"""Makes test files for webfonttest: python makefonts.py FONT.ttf OUTDIR -> font.woff, font.woff2.raw + .head (packed by pack.ps1)"""
import struct, sys, zlib, os
src, out = sys.argv[1:3]
d = open(src, 'rb').read()
n = struct.unpack('>H', d[4:6])[0]
tables = []
for i in range(n):
    tag, _, at, size = struct.unpack('>4sIII', d[12 + i * 16:28 + i * 16])
    tables.append((tag, d[at:at + size]))
T = dict(tables)

# WOFF
body, entries, at = b'', b'', 44 + 20 * n
for tag, t in tables:
    z = zlib.compress(t, 9)
    if len(z) >= len(t): z = t
    entries += struct.pack('>4sIIII', tag, at + len(body), len(z), len(t), 0)
    body += z + bytes(-len(z) % 4)
open(out + '/font.woff', 'wb').write(struct.pack('>IIIHHIHHIIIII', 0x774f4646, 0x10000, at + len(body), n, 0, len(d), 1, 0, 0, 0, 0, 0, 0) + entries + body)

# WOFF2: the glyf table taken apart (every way to write a step that fits is used in turn)
glyf, letters = T[b'glyf'], struct.unpack('>H', T[b'maxp'][4:6])[0]
long = struct.unpack('>H', T[b'head'][50:52])[0]
loca = struct.unpack('>%d%s' % (letters + 1, 'I' if long else 'H'), T[b'loca'][:(letters + 1) * (4 if long else 2)])
if not long: loca = [x * 2 for x in loca]
u16 = lambda b, i: b[i] << 8 | b[i + 1]
s16 = lambda b, i: (u16(b, i) ^ 0x8000) - 0x8000
def n255(v):
    if v < 253: return bytes([v])
    if v < 506: return bytes([255, v - 253])
    if v < 759: return bytes([254, v - 506])
    return bytes([253, v >> 8, v & 255])
turn = 0
def step(dx, dy, on):
    global turn
    turn += 1
    ax, ay, sx, sy = abs(dx), abs(dy), dx >= 0, dy >= 0
    ways = [(124 + sx + 2 * sy, bytes([ax >> 8, ax & 255, ay >> 8, ay & 255]))]
    if ax < 4096 and ay < 4096: ways.append((120 + sx + 2 * sy, bytes([ax >> 4, (ax & 15) << 4 | ay >> 8, ay & 255])))
    if 1 <= ax <= 768 and 1 <= ay <= 768:
        ways.append((84 + 12 * ((ax - 1) >> 8) + 4 * ((ay - 1) >> 8) + sx + 2 * sy, bytes([(ax - 1) & 255, (ay - 1) & 255])))
    if 1 <= ax <= 64 and 1 <= ay <= 64:
        ways.append((20 + ((ax - 1) & 0x30) + (((ay - 1) & 0x30) >> 2) + sx + 2 * sy, bytes([((ax - 1) & 15) << 4 | (ay - 1) & 15])))
    if dx == 0 and ay < 1280: ways.append((((ay >> 8) << 1) + sy, bytes([ay & 255])))
    if dy == 0 and ax < 1280: ways.append((10 + ((ax >> 8) << 1) + sx, bytes([ax & 255])))
    f, b = ways[turn % len(ways)] if turn % 5 == 0 else ways[-1]
    return f | (0 if on else 128), b
S = [bytearray() for _ in range(7)]
for g in range(letters):
    b = glyf[loca[g]:loca[g + 1]]
    if not b: S[0] += b'\0\0'; continue
    c = s16(b, 0)
    if c < 0:
        S[0] += b'\xff\xff'
        at, told = 10, False
        while True:
            fl = u16(b, at); start = at
            at += 4 + (4 if fl & 1 else 2) + (2 if fl & 8 else 4 if fl & 0x40 else 8 if fl & 0x80 else 0)
            S[4] += b[start:at]; told |= bool(fl & 0x100)
            if not fl & 0x20: break
        if told: S[3] += n255(u16(b, at))
        continue
    S[0] += struct.pack('>H', c)
    ends = [u16(b, 10 + i * 2) for i in range(c)]
    at = 10 + c * 2; ins = u16(b, at); at += 2 + ins
    flags = []
    while len(flags) < ends[-1] + 1:
        f = b[at]; at += 1; flags.append(f)
        if f & 8: flags += [f] * b[at]; at += 1
    xy = []
    for small, same in ((2, 16), (4, 32)):
        v = []
        for f in flags:
            if f & small: v.append(b[at] if f & same else -b[at]); at += 1
            elif f & same: v.append(0)
            else: v.append(s16(b, at)); at += 2
        xy.append(v)
    prev = -1
    for e in ends: S[1] += n255(e - prev); prev = e
    for f, dx, dy in zip(flags, *xy):
        fl, by = step(dx, dy, f & 1); S[2].append(fl); S[3] += by
    S[3] += n255(ins)
new = struct.pack('>HHHH', 0, 0, letters, long) + b''.join(struct.pack('>I', len(s)) for s in S) + b''.join(bytes(s) for s in S)
hm = u16(T[b'hhea'], 34)
short = b'\x03' + b''.join(T[b'hmtx'][i * 4:i * 4 + 2] for i in range(hm))
def b128(v):
    o = [v & 127]
    while v > 127: v >>= 7; o.append(v & 127 | 128)
    return bytes(reversed(o))
head, raw = b'', b''
for tag, t in tables:
    if tag == b'loca': continue
    if tag == b'glyf':
        head += b'\x3f' + tag + b128(len(t)) + b128(len(new)); raw += new
        head += b'\x3f' + b'loca' + b128(len(T[b'loca'])) + b128(0)
    elif tag == b'hmtx': head += bytes([0x7f]) + tag + b128(len(t)) + b128(len(short)); raw += short
    else: head += b'\x3f' + tag + b128(len(t)); raw += t
open(out + '/font.raw', 'wb').write(raw)
open(out + '/font.head', 'wb').write(struct.pack('>IIIHHII', 0x774f4632, 0x10000, 0, n, 0, len(d), 0) + bytes(24) + head)
