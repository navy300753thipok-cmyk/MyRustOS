"""Pack user programs into programs.pak (loaded by GRUB / the UEFI loader as a Multiboot2 module).

usage: python mkpak.py OUT.pak NAME=FILE [NAME=FILE ...]
Format (read by src/programs.rs): b"MYPAK1\\0\\0", count u32, then per entry: name length u8,
name, offset u32, size u32; file data follows, each starting on a 16-byte boundary;
the last 8 bytes are an FNV-1a 64 checksum of everything before them.
"""
import struct
import sys


def main():
    out = sys.argv[1]
    entries = []
    for arg in sys.argv[2:]:
        name, path = arg.split("=", 1)
        entries.append((name.encode(), open(path, "rb").read()))
    header = b"MYPAK1\0\0" + struct.pack("<I", len(entries))
    table_size = sum(1 + len(n) + 8 for n, _ in entries)
    offset = (len(header) + table_size + 15) // 16 * 16
    table, blobs = b"", b""
    for name, data in entries:
        table += bytes([len(name)]) + name + struct.pack("<II", offset + len(blobs), len(data))
        blobs += data + b"\0" * (-len(data) % 16)
    pak = header + table
    pak += b"\0" * (offset - len(pak)) + blobs
    # last 8 bytes: FNV-1a 64 of everything before, the kernel refuses a pak that was loaded damaged
    h = 0xCBF29CE484222325
    for b in pak:
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    pak += struct.pack("<Q", h)
    open(out, "wb").write(pak)
    print(f"programs.pak {len(pak)} bytes ({', '.join(n.decode() for n, _ in entries)})")


if __name__ == "__main__":
    main()
