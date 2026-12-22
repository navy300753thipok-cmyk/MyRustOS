# mkuefi.py - make os-uefi.img: a disk image for UEFI PCs (write it to a USB stick with Rufus, DD mode)
#
# Layout (GPT partition table):
#   partition 1  EFI System Partition, 32 MiB FAT16, holds EFI/BOOT/BOOTX64.EFI (our loader + kernel)
#   partition 2  "MyRustOS data", 32 MiB, all zero: the kernel keeps saved files here (storage.rs PART_GUID)
#
# Usage: python tools/mkuefi.py BOOTX64.EFI os-uefi.img
import struct
import sys
import uuid
import zlib

SECTOR = 512
ESP_START = 2048
ESP_SECTORS = 32 * 1024 * 1024 // SECTOR
DATA_START = ESP_START + ESP_SECTORS
DATA_SECTORS = 32 * 1024 * 1024 // SECTOR
TOTAL = DATA_START + DATA_SECTORS + 2048

ESP_TYPE = uuid.UUID("C12A7328-F81F-11D2-BA4B-00A0C93EC93B").bytes_le
# must match PART_GUID in src/storage.rs (raw bytes as stored on disk)
DATA_TYPE = bytes([0x4D, 0x53, 0x59, 0x52, 0x59, 0x4F, 0x53, 0x52, 0x80, 0x00, 0x4D, 0x59, 0x52, 0x55, 0x53, 0x54])


def fat16(efi):
    """Build the ESP: FAT16, 4 sectors per cluster, one file EFI/BOOT/BOOTX64.EFI."""
    spc, reserved, fats, root_entries = 4, 4, 2, 512
    root_sectors = root_entries * 32 // SECTOR
    clusters_guess = (ESP_SECTORS - reserved - root_sectors) // spc
    fat_sectors = ((clusters_guess + 2) * 2 + SECTOR - 1) // SECTOR
    data_start = reserved + fats * fat_sectors + root_sectors
    cluster_bytes = spc * SECTOR
    img = bytearray(ESP_SECTORS * SECTOR)

    bs = bytearray(SECTOR)
    bs[0:3] = b"\xEB\x3C\x90"
    bs[3:11] = b"MYRUSTOS"
    struct.pack_into("<HBHBHHBHHHII", bs, 11, SECTOR, spc, reserved, fats, root_entries, 0, 0xF8,
                     fat_sectors, 63, 255, ESP_START, ESP_SECTORS)
    struct.pack_into("<BBBI", bs, 36, 0x80, 0, 0x29, 0x4D59524F)
    bs[43:54] = b"EFI SYSTEM "
    bs[54:62] = b"FAT16   "
    bs[510:512] = b"\x55\xAA"
    img[0:SECTOR] = bs

    fat = [0xFFF8, 0xFFFF]
    data = {}

    def alloc(content):
        n = max(1, (len(content) + cluster_bytes - 1) // cluster_bytes)
        first = len(fat)
        for i in range(n):
            fat.append(first + i + 1 if i < n - 1 else 0xFFFF)
            data[first + i] = content[i * cluster_bytes:(i + 1) * cluster_bytes]
        return first

    def entry(name, attr, cluster, size):
        return struct.pack("<11sBBBHHHHHHHI", name, attr, 0, 0, 0, 0x5A21, 0x5A21, 0, 0, 0x5A21, cluster, size)

    file_cluster = alloc(efi)
    boot_cluster = len(fat)  # BOOT directory comes next, EFI directory after it
    efi_cluster = boot_cluster + 1
    boot_dir = entry(b".          ", 0x10, boot_cluster, 0) + entry(b"..         ", 0x10, efi_cluster, 0) + \
        entry(b"BOOTX64 EFI", 0x20, file_cluster, len(efi))
    assert alloc(boot_dir) == boot_cluster
    efi_dir = entry(b".          ", 0x10, efi_cluster, 0) + entry(b"..         ", 0x10, 0, 0) + \
        entry(b"BOOT       ", 0x10, boot_cluster, 0)
    assert alloc(efi_dir) == efi_cluster
    if (len(fat) - 2) > clusters_guess:
        raise SystemExit("BOOTX64.EFI does not fit in the EFI partition")

    root = entry(b"EFI        ", 0x10, efi_cluster, 0)
    fat_bytes = struct.pack("<%dH" % len(fat), *fat)
    for i in range(fats):
        at = (reserved + i * fat_sectors) * SECTOR
        img[at:at + len(fat_bytes)] = fat_bytes
    at = (reserved + fats * fat_sectors) * SECTOR
    img[at:at + len(root)] = root
    for cluster, content in data.items():
        at = (data_start + (cluster - 2) * spc) * SECTOR
        img[at:at + len(content)] = content
    return img


def gpt_entry(type_guid, first, last, name):
    e = bytearray(128)
    e[0:16] = type_guid
    e[16:32] = uuid.uuid4().bytes_le
    struct.pack_into("<QQQ", e, 32, first, last, 0)
    n = name.encode("utf-16-le")
    e[56:56 + len(n)] = n
    return bytes(e)


def gpt_header(current, backup, entries_lba, entries_crc, disk_guid):
    h = bytearray(SECTOR)
    struct.pack_into("<8sIIIIQQQQ16sQIII", h, 0, b"EFI PART", 0x00010000, 92, 0, 0,
                     current, backup, 34, TOTAL - 34, disk_guid, entries_lba, 128, 128, entries_crc)
    struct.pack_into("<I", h, 16, zlib.crc32(bytes(h[:92])) & 0xFFFFFFFF)
    return bytes(h)


def main():
    efi = open(sys.argv[1], "rb").read()
    out = sys.argv[2]
    entries = bytearray(128 * 128)
    entries[0:128] = gpt_entry(ESP_TYPE, ESP_START, ESP_START + ESP_SECTORS - 1, "EFI System")
    entries[128:256] = gpt_entry(DATA_TYPE, DATA_START, DATA_START + DATA_SECTORS - 1, "MyRustOS data")
    crc = zlib.crc32(bytes(entries)) & 0xFFFFFFFF
    disk_guid = uuid.uuid4().bytes_le

    mbr = bytearray(SECTOR)
    struct.pack_into("<BBBBBBBBII", mbr, 446, 0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, min(TOTAL - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xAA"

    with open(out, "wb") as f:
        f.truncate(TOTAL * SECTOR)
        f.seek(0)
        f.write(mbr)
        f.write(gpt_header(1, TOTAL - 1, 2, crc, disk_guid))
        f.write(entries)
        f.seek(ESP_START * SECTOR)
        f.write(fat16(efi))
        f.seek((TOTAL - 33) * SECTOR)
        f.write(entries)
        f.write(gpt_header(TOTAL - 1, 1, TOTAL - 33, crc, disk_guid))
    print("%s is ready (%d MB): write it to a USB stick with Rufus (DD mode)" % (out, TOTAL * SECTOR // (1 << 20)))


main()
