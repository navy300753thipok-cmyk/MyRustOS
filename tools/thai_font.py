"""Extract the Thai glyphs (U+0E00-U+0E7F) from GRUB's unicode.pf2 and write src/font_thai.rs.

unicode.pf2 is GNU Unifont converted by grub-mkfont (it is inside C:/myos/my-rust-os.iso).
GNU Unifont: GPL v2+ with the GNU font embedding exception, or SIL OFL 1.1 (dual licensed).

usage: python tools/thai_font.py ../my-rust-os.iso src/font_thai.rs
"""
import struct
import sys

src, out = sys.argv[1:3]
d = open(src, "rb").read()
base = d.find(b"FILE\x00\x00\x00\x04PFF2")
assert base >= 0, "no PFF2 font found"
p = base
sections = {}
while True:
    name = d[p:p + 4]
    length = struct.unpack(">I", d[p + 4:p + 8])[0]
    sections[name] = p + 8
    if name == b"DATA":
        break
    p += 8 + length
ascent = struct.unpack(">H", d[sections[b"ASCE"]:sections[b"ASCE"] + 2])[0]
chix, chix_len = sections[b"CHIX"], struct.unpack(">I", d[sections[b"CHIX"] - 4:sections[b"CHIX"]])[0]
index = {}
for j in range(chix_len // 9):
    cp, _flags, off = struct.unpack(">IBI", d[chix + j * 9:chix + j * 9 + 9])
    index[cp] = off

rows_out = []
for cp in range(0xE00, 0xE80):
    rows = [0] * 16
    if cp in index:
        off = base + index[cp]
        w, h, xo, yo, _dw = struct.unpack(">HHhhh", d[off:off + 10])
        bits = d[off + 10:off + 10 + (w * h + 7) // 8]
        top = ascent - yo - h  # pf2 stores the glyph cropped, placed relative to the baseline
        for y in range(h):
            for x in range(w):
                b = y * w + x
                if bits[b // 8] & (0x80 >> (b % 8)):
                    col, row = xo + x, top + y
                    if 0 <= col < 8 and 0 <= row < 16:
                        rows[row] |= 0x80 >> col
    rows_out.append(rows)

with open(out, "w", encoding="utf-8") as f:
    f.write("// font_thai.rs — ฟอนต์ไทย 8x16 (U+0E00-U+0E7F) 128 ตัว สร้างอัตโนมัติด้วย tools/thai_font.py ห้ามแก้มือ\n")
    f.write("// ที่มา: GNU Unifont (ไฟล์ unicode.pf2 ของ GRUB) สัญญาอนุญาต GPL v2+ พร้อมข้อยกเว้นการฝังฟอนต์ หรือ SIL OFL 1.1\n")
    f.write("// รูปแบบเดียวกับ font.rs: ตัวละ 16 ไบต์ ไบต์ละหนึ่งแถว บิตซ้ายสุด (0x80) = จุดซ้ายสุด\n\n")
    f.write("pub static THAI_FONT: [[u8; 16]; 128] = [\n")
    for cp, rows in zip(range(0xE00, 0xE80), rows_out):
        f.write("    [" + ", ".join(f"0x{r:02X}" for r in rows) + f"], // U+{cp:04X} {chr(cp) if any(rows) else ''}\n")
    f.write("];\n")
print("wrote", out)
