// acpi.rs — ถาม firmware ว่าเครื่องนี้มี CPU กี่คอร์
//
// แนวคิด OS:
// - ACPI = ชุดตารางที่ firmware (BIOS/UEFI) เขียนไว้ใน RAM บอก OS ว่าเครื่องมีอะไรบ้าง
// - เริ่มจาก RSDP (ป้าย "RSD PTR ") → ชี้ไปสารบัญ (RSDT แบบ 32 บิต หรือ XSDT แบบ 64 บิต) → ชี้ไปตารางต่าง ๆ
// - ตารางที่เราต้องการคือ MADT (ป้าย "APIC"): มีหนึ่งรายการต่อหนึ่งคอร์ บอกหมายเลข APIC ID ของคอร์นั้น
//   ซึ่งใช้เป็น "ที่อยู่" ตอนส่งสัญญาณไปปลุก
// - ทุกตารางมี checksum: บวกทุกไบต์แล้วต้องได้ 0 (ไม่ตรง = ไม่ใช่ตารางจริงหรือเสีย ห้ามเชื่อ)

use alloc::vec::Vec;

const LIMIT: usize = 1 << 32; // boot.s map ไว้แค่ 4 GiB แรก

fn read<T: Copy>(address: usize) -> T {
    // T: Copy = ใช้ได้กับตัวเลขทุกขนาด (u8 u32 u64) ผู้เรียกบอกชนิดที่ต้องการ
    unsafe { core::ptr::read_unaligned(address as *const T) }
}

fn checksum_ok(address: usize, length: usize) -> bool {
    (0..length).fold(0u8, |sum, i| sum.wrapping_add(read::<u8>(address + i))) == 0
}

fn is_rsdp(address: usize) -> bool {
    read::<[u8; 8]>(address) == *b"RSD PTR " && checksum_ok(address, 20)
}

// เครื่อง BIOS ที่ตัวบูตไม่ได้ส่ง RSDP มา: สเปกให้หาในสองช่วงนี้ ทีละ 16 ไบต์
fn scan_bios() -> Option<usize> {
    let ebda = (read::<u16>(0x40E) as usize) << 4;
    let first = (ebda >= 0x80000 && ebda < 0xA0000).then_some(ebda..ebda + 1024);
    first.into_iter().chain([0xE0000..0x100000]).flat_map(|r| r.step_by(16)).find(|&a| is_rsdp(a))
}

// ตารางหนึ่งอัน: (ที่อยู่, ความยาว) ถ้าดูน่าเชื่อ
fn table(address: usize) -> Option<(usize, usize)> {
    if address == 0 || address + 36 > LIMIT {
        return None;
    }
    let length = read::<u32>(address + 4) as usize;
    (length >= 36 && length < 1 << 20 && address + length <= LIMIT && checksum_ok(address, length)).then_some((address, length))
}

// APIC ID ของทุกคอร์ที่ใช้ได้ (ว่าง = ไม่มีข้อมูล ให้ใช้คอร์เดียว)
pub fn cpus(boot_info: usize) -> Vec<u32> {
    let mut ids = Vec::new();
    let Some(rsdp) = crate::multiboot::rsdp(boot_info).filter(|&a| is_rsdp(a)).or_else(scan_bios) else { return ids };
    // รุ่น 2 ขึ้นไปมี XSDT (ตัวชี้ 64 บิต) รุ่นแรกมีแค่ RSDT (32 บิต)
    let xsdt = if read::<u8>(rsdp + 15) >= 2 { read::<u64>(rsdp + 24) as usize } else { 0 };
    let (root, width) = match table(xsdt) {
        Some(t) => (t, 8),
        None => match table(read::<u32>(rsdp + 16) as usize) {
            Some(t) => (t, 4),
            None => return ids,
        },
    };
    let mut at = root.0 + 36;
    while at + width <= root.0 + root.1 {
        let address = if width == 8 { read::<u64>(at) as usize } else { read::<u32>(at) as usize };
        at += width;
        if let Some((madt, length)) = table(address).filter(|t| read::<[u8; 4]>(t.0) == *b"APIC") {
            let mut entry = madt + 44; // หัวตาราง 36 + ที่อยู่ APIC 4 + flags 4
            while entry + 2 <= madt + length {
                let (kind, size) = (read::<u8>(entry), read::<u8>(entry + 1) as usize);
                if size < 2 || entry + size > madt + length {
                    break;
                }
                // ชนิด 0 = คอร์แบบปกติ (ID 8 บิต), ชนิด 9 = แบบ x2APIC (ID 32 บิต) flags บิต 0 = ใช้ได้
                let core = match kind {
                    0 if size >= 8 => Some((read::<u8>(entry + 3) as u32, read::<u32>(entry + 4))),
                    9 if size >= 16 => Some((read::<u32>(entry + 4), read::<u32>(entry + 8))),
                    _ => None,
                };
                if let Some((id, flags)) = core {
                    if flags & 1 != 0 && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                entry += size;
            }
            break;
        }
    }
    ids
}
