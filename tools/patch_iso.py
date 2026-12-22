"""Replace /boot/kernel.bin inside an existing GRUB ISO (ISO9660) without grub-mkrescue.

usage: python patch_iso.py <in.iso> <new kernel.bin> <out.iso> [new grub.cfg] [programs.pak]

Writes the new kernel into the extent of boot/grub/fonts/unicode.pf2 (unused by a
text-mode menu) and repoints the kernel.bin directory records to it.
"""
import struct
import sys

SECTOR = 2048


def both32(v):
    return struct.pack("<I", v) + struct.pack(">I", v)


def read_dir(img, lba, size):
    data = img[lba * SECTOR: lba * SECTOR + size]
    off = 0
    while off < len(data):
        ln = data[off]
        if ln == 0:  # records never cross sectors; skip to the next sector
            off = (off // SECTOR + 1) * SECTOR
            continue
        rec_off = lba * SECTOR + off
        ext = struct.unpack_from("<I", data, off + 2)[0]
        sz = struct.unpack_from("<I", data, off + 10)[0]
        flags = data[off + 25]
        nlen = data[off + 32]
        name = data[off + 33: off + 33 + nlen]
        yield rec_off, ext, sz, flags, name
        off += ln


def find(img, root_lba, root_size, path, joliet):
    lba, size = root_lba, root_size
    parts = path.split("/")
    for i, part in enumerate(parts):
        for rec_off, ext, sz, flags, name in read_dir(img, lba, size):
            if name in (b"\x00", b"\x01"):
                continue
            n = name.decode("utf-16-be" if joliet else "latin-1").split(";")[0].rstrip(".").lower()
            if n == part:
                if i == len(parts) - 1:
                    return rec_off, ext, sz
                lba, size = ext, sz
                break
        else:
            return None
    return None


def main():
    src, kernel_path, dst = sys.argv[1:4]
    cfg_path = sys.argv[4] if len(sys.argv) > 4 else None
    pak_path = sys.argv[5] if len(sys.argv) > 5 else None
    img = bytearray(open(src, "rb").read())
    kernel = open(kernel_path, "rb").read()

    def lookup(path):
        hits = []
        sector = 16
        while img[sector * SECTOR] != 255:
            vd = img[sector * SECTOR: (sector + 1) * SECTOR]
            if vd[1:6] == b"CD001" and vd[0] in (1, 2):
                joliet = vd[0] == 2 and vd[88:91] in (b"%/@", b"%/C", b"%/E")
                if vd[0] == 1 or joliet:
                    root = vd[156:190]
                    r_lba = struct.unpack_from("<I", root, 2)[0]
                    r_size = struct.unpack_from("<I", root, 10)[0]
                    hit = find(img, r_lba, r_size, path, joliet)
                    if hit:
                        hits.append(hit)
            sector += 1
        if not hits:
            sys.exit(path + " not found in ISO")
        return hits

    # GRUB will not read past the original end of the image, so the kernel goes
    # into the space of the GRUB font file, which our text-mode menu never loads.
    kernel_hits = lookup("boot/kernel.bin")
    donor_hits = lookup("boot/grub/fonts/unicode.pf2")
    _, donor_lba, donor_size = donor_hits[0]
    if len(kernel) > donor_size:
        sys.exit(f"kernel {len(kernel)} bytes does not fit in {donor_size} bytes")
    print(f"kernel {len(kernel)} bytes (room for {donor_size})")
    new_lba = donor_lba
    img[new_lba * SECTOR: new_lba * SECTOR + donor_size] = kernel + b"\x00" * (donor_size - len(kernel))
    for rec_off, _, _ in donor_hits:
        img[rec_off + 10: rec_off + 18] = both32(0)
    for rec_off, _, _ in kernel_hits:
        img[rec_off + 2: rec_off + 10] = both32(new_lba)
        img[rec_off + 10: rec_off + 18] = both32(len(kernel))
    hits = kernel_hits

    # grub.cfg: overwrite in place; it may grow up to the end of its last sector.
    if cfg_path:
        cfg = open(cfg_path, "rb").read().replace(b"\r\n", b"\n")
        cfg_hits = lookup("boot/grub/grub.cfg")
        _, cfg_lba, cfg_size = cfg_hits[0]
        room = max(SECTOR, (cfg_size + SECTOR - 1) // SECTOR * SECTOR)
        if len(cfg) > room:
            sys.exit(f"grub.cfg {len(cfg)} bytes does not fit in {room} bytes")
        img[cfg_lba * SECTOR: cfg_lba * SECTOR + room] = cfg + b"\x00" * (room - len(cfg))
        for rec_off, _, _ in cfg_hits:
            img[rec_off + 10: rec_off + 18] = both32(len(cfg))
        print(f"grub.cfg replaced ({len(cfg)} bytes)")

    # programs.pak: appended after the last sector of the image. The directory records of
    # boot/grub/i386-pc/efiemu64.o (never used: efiemu is only for loading EFI programs on BIOS)
    # are repointed to it, then the volume size (PVD + Joliet) and the hybrid MBR partition grow
    # to cover it, so GRUB (CD or USB) can read it as /boot/grub/i386-pc/efiemu64.o.
    if pak_path:
        pak = open(pak_path, "rb").read()
        pak_hits = lookup("boot/grub/i386-pc/efiemu64.o")
        end_lba = (len(img) + SECTOR - 1) // SECTOR
        img += b"\x00" * (end_lba * SECTOR - len(img))
        img += pak + b"\x00" * (-len(pak) % SECTOR)
        # 1 MiB of zeros after it: GRUB under BIOS returned stale data for the last ~28 KB of the
        # disk when the pak ended right at the end of the image (seen in QEMU), so keep it away from the end
        img += b"\x00" * (1 << 20)
        for rec_off, _, _ in pak_hits:
            img[rec_off + 2: rec_off + 10] = both32(end_lba)
            img[rec_off + 10: rec_off + 18] = both32(len(pak))
        total = len(img) // SECTOR
        sector = 16
        while img[sector * SECTOR] != 255:
            if img[sector * SECTOR + 1: sector * SECTOR + 6] == b"CD001":
                img[sector * SECTOR + 80: sector * SECTOR + 88] = both32(total)
            sector += 1
        # MBR partition 1 (isohybrid) counts 512-byte sectors
        if img[510:512] == b"\x55\xaa":
            start = struct.unpack_from("<I", img, 446 + 8)[0]
            struct.pack_into("<I", img, 446 + 12, total * 4 - start)
        print(f"programs.pak {len(pak)} bytes at LBA {end_lba}")

    open(dst, "wb").write(img)
    print(f"patched {len(hits)} record(s); kernel {len(kernel)} bytes at LBA {new_lba}")


if __name__ == "__main__":
    main()
