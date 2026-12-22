#!/bin/sh
# build.sh — คอมไพล์เคอร์เนลแล้วสร้างไฟล์ os.iso ที่บูตได้
set -e
cd "$(dirname "$0")"

RUSTFLAGS="-C relocation-model=static -C no-redzone=yes -C target-cpu=x86-64" \
    cargo build --release

ld.lld -n -T linker.ld --gc-sections --strip-debug -e _start \
    -o iso/boot/kernel.bin target/release/libkernel.a

grub-mkrescue -o os.iso iso 2>/dev/null
echo "สร้าง os.iso เสร็จแล้ว"
