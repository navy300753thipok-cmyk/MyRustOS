// programs.rs — ชุดโปรแกรมที่อยู่นอกเคอร์เนล
//
// แนวคิด OS: เคอร์เนลไม่ควรฝังทุกโปรแกรมไว้ในตัว (ใหญ่ขึ้นเรื่อย ๆ และของเราถูกจำกัด ~2.4 MB)
// OS จริงเก็บโปรแกรมเป็นไฟล์บนดิสก์ (/bin) แล้วค่อยอ่านมาตอนจะรัน ของเราให้ GRUB (หรือตัวบูต UEFI)
// โหลดไฟล์ "programs.pak" เข้า RAM มาพร้อมเคอร์เนล (Multiboot2 module) แล้วเราอ่านจากตรงนั้น
// ข้อดี: ไม่ต้องมีไดรเวอร์ CD/USB ตอนบูตเลย และอ่านได้เร็วเพราะอยู่ใน RAM แล้ว
//
// รูปแบบไฟล์ (tools/mkpak.py สร้าง): "MYPAK1\0\0" + จำนวน (u32) + รายการ
//   รายการละ: ยาวชื่อ (u8) + ชื่อ + offset (u32 นับจากต้นไฟล์) + ขนาด (u32) และ 8 ไบต์ท้ายสุด = checksum

use crate::spin::SpinLock;

// &'static [u8] = ข้อมูลที่อยู่ได้ตลอดอายุเคอร์เนล (RAM ส่วนนี้ไม่มีใครเอาไปใช้ เพราะ heap.rs กันไว้แล้ว)
static PAK: SpinLock<Option<&'static [u8]>> = SpinLock::new(None);

// ตอนบูต: หา module ที่ขึ้นต้นด้วย MYPAK1
pub fn init(info_addr: usize) {
    crate::multiboot::modules(info_addr, |start, end| {
        if end > start + 12 {
            // ข้อมูลจริงอยู่ใน RAM ที่ identity map ไว้แล้ว (ที่อยู่จริง = ที่อยู่ที่ใช้)
            let data = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };
            if &data[..6] == b"MYPAK1" {
                // 8 ไบต์ท้าย = checksum ของทั้งหมดก่อนหน้า: โหลดมาเสีย (เคยเจอ GRUB อ่านท้ายดิสก์ผิด) = ไม่ใช้เลย
                // ดีกว่ารันโปรแกรมที่ไบต์เพี้ยนแล้วพังแบบงง ๆ
                let (body, tail) = data.split_at(data.len() - 8);
                if sum(body) == u64::from_le_bytes(tail.try_into().unwrap()) {
                    *PAK.lock() = Some(body);
                } else {
                    serial_println!("programs: programs.pak is damaged, not using it");
                }
            }
        }
    });
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

// เรียก visit(ชื่อ, ข้อมูล) ทุกโปรแกรมในชุด (ตรวจทุกช่วงว่าไม่ล้นไฟล์ ไฟล์เสียก็ไม่พัง)
fn each(mut visit: impl FnMut(&'static str, &'static [u8]) -> bool) {
    let Some(d) = *PAK.lock() else { return };
    let Some(count) = u32_at(d, 8) else { return };
    let mut at = 12;
    for _ in 0..count {
        let Some(&len) = d.get(at) else { return };
        let Some(name) = d.get(at + 1..at + 1 + len as usize).and_then(|n| core::str::from_utf8(n).ok()) else { return };
        at += 1 + len as usize;
        let (Some(offset), Some(size)) = (u32_at(d, at), u32_at(d, at + 4)) else { return };
        at += 8;
        let Some(data) = d.get(offset as usize..offset as usize + size as usize) else { return };
        if visit(name, data) {
            return;
        }
    }
}

// หาโปรแกรมตามชื่อ: ในชุดก่อน แล้วค่อยดูที่ฝังในเคอร์เนล (BUILT_IN)
pub fn find(name: &str) -> Option<&'static [u8]> {
    let mut found = None;
    each(|n, data| {
        if n == name {
            found = Some(data);
        }
        found.is_some()
    });
    found.or_else(|| crate::process::BUILT_IN.iter().find(|(n, _)| *n == name).map(|(_, d)| *d))
}

// ชื่อโปรแกรมทั้งหมด (ให้ help/Tab ใช้)
pub fn names() -> alloc::vec::Vec<&'static str> {
    let mut out: alloc::vec::Vec<&'static str> = crate::process::BUILT_IN.iter().map(|(n, _)| *n).collect();
    each(|n, _| {
        if !out.contains(&n) {
            out.push(n);
        }
        false
    });
    out
}

// FNV-1a 64 บิต (แบบเดียวกับ storage.rs): เปลี่ยนไบต์เดียว ผลก็เปลี่ยน
fn sum(d: &[u8]) -> u64 {
    d.iter().fold(0xcbf29ce484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

pub fn pak_size() -> usize {
    PAK.lock().map(|d| d.len()).unwrap_or(0)
}
