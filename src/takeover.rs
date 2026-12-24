// takeover.rs — ให้เคอร์เนลอีกตัวรับช่วงเครื่องต่อโดยไม่ปิดเครื่อง (แบบ kexec ของ Linux) ใช้กับการอัปเดต OS (update.rs)
//
// แนวคิด:
// - เคอร์เนลใหม่ต้องอยู่ที่เดิมเป๊ะ (16 MiB) ซึ่งเป็นที่ที่เรากำลังรันอยู่ เราจึงก๊อปทับตัวเองไม่ได้
//   ให้โค้ดสั้น ๆ ที่วางไว้นอกช่วงนั้น ("trampoline") ก๊อปแทน แล้วกระโดดเข้าไปที่ทางเข้าเดียวกับที่ตัวบูต UEFI ใช้ (_start64)
// - ก่อนส่งต่อ ทุกอุปกรณ์ต้องหยุดเขียน RAM (DMA) ไม่งั้นมันจะเขียนลงที่เก่าซึ่งกลายเป็นของเคอร์เนลใหม่ไปแล้ว
// - ข้อมูลบูต (จอ แผนที่หน่วยความจำ ACPI) ก๊อปจากของเดิม เปลี่ยนแค่ชุดโปรแกรม

use crate::multiboot;
use crate::pci::{self, Device};
use crate::port::{inb, outb};
use crate::spin::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

const INFO_SIZE: usize = 0x10000;
const TAG_SECRET: u32 = 0x4D59_4B31; // กุญแจดิสก์ที่ผู้ใช้ปลดล็อกแล้ว ส่งต่อทาง RAM จะได้ไม่ต้องถามรหัสซ้ำ
static BOOT_INFO: AtomicUsize = AtomicUsize::new(0);

pub fn init(info: usize) {
    BOOT_INFO.store(info, Ordering::Relaxed);
}

// กุญแจที่เคอร์เนลก่อนหน้าส่งมา (อ่านแล้วลบออกจาก RAM ทันที)
pub fn take_secret() -> Option<[u8; 64]> {
    let mut found = None;
    multiboot::tags(BOOT_INFO.load(Ordering::Relaxed), |kind, tag, size| {
        if kind == TAG_SECRET && size == 72 {
            let at = (tag + 8) as *mut [u8; 64];
            // SAFETY: อยู่ในข้อมูลบูตซึ่ง heap ไม่แตะ และตอนนี้มีเราอ่านคนเดียว
            let key = unsafe { core::ptr::read_unaligned(at) };
            unsafe { core::ptr::write_volatile(at, [0; 64]) };
            found = (key != [0; 64]).then_some(key);
        }
    });
    found
}

core::arch::global_asm!(
    ".global takeover_code, takeover_code_end",
    // r9 = รายการ (ปลายทาง, ต้นทาง, กี่ไบต์, ศูนย์ต่อท้ายกี่ไบต์) จบด้วยปลายทาง 0, r10 = ทางเข้า, r11 = ข้อมูลบูต
    "takeover_code:",
    "cld",
    "2: mov rdi, [r9]",
    "test rdi, rdi",
    "jz 3f",
    "mov rsi, [r9 + 8]",
    "mov rcx, [r9 + 16]",
    "rep movsb",
    "mov rcx, [r9 + 24]",
    "xor eax, eax",
    "rep stosb",
    "add r9, 32",
    "jmp 2b",
    "3: mov rdi, r11",
    "jmp r10",
    "takeover_code_end:",
);

extern "C" {
    static takeover_code: u8;
    static takeover_code_end: u8;
}

fn num(b: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(b.get(at..at + n)?.iter().rev().fold(0, |v, &x| v << 8 | x as u64))
}

// ส่วนที่ต้องโหลดของไฟล์ ELF: (ปลายทาง, ตำแหน่งในไฟล์, ยาวในไฟล์, ยาวในหน่วยความจำ)
fn segments(elf: &[u8]) -> Option<Vec<[u64; 4]>> {
    if !elf.starts_with(b"\x7fELF\x02") {
        return None;
    }
    let (at, each, count) = (num(elf, 0x20, 8)? as usize, num(elf, 0x36, 2)? as usize, num(elf, 0x38, 2)? as usize);
    let mut out = Vec::new();
    for i in 0..count {
        let ph = at.checked_add(i * each)?;
        if num(elf, ph, 4)? != 1 || num(elf, ph + 40, 8)? == 0 {
            continue;
        }
        let s = [num(elf, ph + 24, 8)?, num(elf, ph + 8, 8)?, num(elf, ph + 32, 8)?, num(elf, ph + 40, 8)?];
        if s[2] > s[3] || s[1].checked_add(s[2])? > elf.len() as u64 || s[0] < 0x100_0000 || s[0].checked_add(s[3])? > 1 << 30 {
            return None;
        }
        out.push(s);
    }
    (!out.is_empty()).then_some(out)
}

// RAM ใต้ 4 GiB ที่อยู่นอกช่วงของเคอร์เนลใหม่ (ไม่คืน: อีกเดี๋ยวเครื่องเป็นของคนอื่นแล้ว)
fn outside(len: usize, from: usize, to: usize) -> Option<&'static mut [u8]> {
    let mut wrong = Vec::new();
    for _ in 0..200 {
        let block = crate::heap::low_block(len.next_multiple_of(4096))?;
        let start = block.as_ptr() as usize;
        if start >= to || start + block.len() <= from {
            return Some(block.leak());
        }
        wrong.push(block); // ถือไว้ก่อน ครั้งหน้าจะได้ที่อื่น
    }
    None
}

// คืนกลับมา = ทำไม่ได้ และยังไม่ได้แตะอะไร (ทุกอย่างที่ผิดพลาดได้ตรวจก่อนถึงจุดที่ย้อนไม่ได้)
// before = งานสุดท้ายก่อนไป (ปิดดิสก์ให้เรียบร้อย) คืน false = เลิก
pub fn jump(kernel: &[u8], programs: &[u8], secret: Option<[u8; 64]>, before: impl FnOnce() -> bool) -> &'static str {
    let Some(parts) = segments(kernel) else { return "not a kernel for this OS" };
    let Some(mark) = kernel[..kernel.len().min(64 * 1024)].windows(8).position(|w| w == b"MYOS64EN") else { return "the kernel has no 64-bit entry" };
    let Some(entry) = num(kernel, mark + 8, 8) else { return "the kernel has no 64-bit entry" };
    let from = parts.iter().map(|s| s[0]).min().unwrap_or(0) as usize & !0xFFF;
    let info_at = (parts.iter().map(|s| s[0] + s[3]).max().unwrap_or(0) as usize).next_multiple_of(4096);
    let to = info_at + INFO_SIZE;
    if !(from as u64..info_at as u64).contains(&entry) || !crate::heap::all_usable(from as u64, to as u64) {
        return "there is no room where the new kernel goes";
    }
    let prepared = (|| {
        let image = outside(kernel.len(), from, to)?;
        image[..kernel.len()].copy_from_slice(kernel);
        let pak = outside(programs.len().max(1), from, to)?;
        pak[..programs.len()].copy_from_slice(programs);
        Some((image, pak, outside(INFO_SIZE, from, to)?, outside(4096 * 6, from, to)?, outside(4096 * 4, from, to)?))
    })();
    let Some((image, pak, info, tables, page)) = prepared else { return "not enough memory" };

    // ข้อมูลบูต: แท็กเดิมทั้งหมด ยกเว้น module
    let mut at = 8;
    let mut fits = true;
    let mut add = |kind: u32, body: &[u8]| {
        let size = 8 + body.len();
        if at + size + 16 > INFO_SIZE {
            fits = false;
            return;
        }
        info[at..at + 4].copy_from_slice(&kind.to_le_bytes());
        info[at + 4..at + 8].copy_from_slice(&(size as u32).to_le_bytes());
        info[at + 8..at + size].copy_from_slice(body);
        at += size.next_multiple_of(8);
    };
    multiboot::tags(BOOT_INFO.load(Ordering::Relaxed), |kind, tag, size| {
        if kind != 3 && kind != TAG_SECRET && size >= 8 {
            // SAFETY: ข้อมูลบูตเดิม ขนาดตามที่แท็กบอก
            add(kind, unsafe { core::slice::from_raw_parts((tag + 8) as *const u8, size - 8) });
        }
    });
    let start = pak.as_ptr() as u32;
    let mut module = Vec::new();
    module.extend_from_slice(&start.to_le_bytes());
    module.extend_from_slice(&(start + programs.len() as u32).to_le_bytes());
    module.extend_from_slice(b"programs\0");
    add(3, &module);
    if let Some(key) = secret {
        add(TAG_SECRET, &key);
    }
    add(0, &[]);
    if !fits {
        return "the boot information is too long";
    }
    info[..4].copy_from_slice(&(at as u32).to_le_bytes());

    // ตารางหน้า: identity map 4 GiB (ของเดิมอยู่ในช่วงที่กำลังจะโดนทับ)
    let base = tables.as_ptr() as u64;
    let mut entry_at = |i: usize, v: u64| tables[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
    entry_at(0, (base + 4096) | 3);
    for i in 0..4 {
        entry_at(512 + i, (base + 8192 + i as u64 * 4096) | 3);
    }
    for i in 0..2048 {
        entry_at(1024 + i, (i as u64) << 21 | 0x83);
    }

    // หน้าทำงาน: โค้ด 1 KB, รายการก๊อป 3 KB, stack 12 KB
    // SAFETY: ป้ายสองอันล้อมโค้ดข้างบน
    let code = unsafe { core::slice::from_raw_parts(&raw const takeover_code, &raw const takeover_code_end as usize - &raw const takeover_code as usize) };
    page[..code.len()].copy_from_slice(code);
    let copies = parts.iter().map(|s| [s[0], image.as_ptr() as u64 + s[1], s[2], s[3] - s[2]]).chain([[info_at as u64, info.as_ptr() as u64, at as u64, 0], [0; 4]]);
    for (i, v) in copies.flatten().enumerate() {
        page[1024 + i * 8..1032 + i * 8].copy_from_slice(&v.to_le_bytes());
    }
    let page_at = page.as_ptr() as u64;

    // หาที่อยู่ของอุปกรณ์ก่อนหยุดคอร์อื่น: การ map ต้องใช้กุญแจ ซึ่งคอร์ที่ถูกหยุดอาจถืออยู่
    let devices: Vec<(Device, Option<u64>)> = pci::all().into_iter().map(|d| {
        let sata = d.read32(0x08) >> 8 == 0x01_06_01;
        let at = d.mmio_base(if sata { 5 } else { 0 });
        if let Some(at) = at {
            crate::paging::map_device(at, 0x4000);
        }
        (d, at)
    }).collect();
    if !before() {
        return "the disk could not be closed";
    }
    let plan = Plan { devices, tables: base, page: page_at, entry, info: info_at as u64 };
    if !crate::apic::ready() {
        go(plan); // มีคอร์เดียว (หรือยังไม่ได้ปลุกคอร์อื่น)
    }
    // งานนี้อาจอยู่บนคอร์ไหนก็ได้ แต่เคอร์เนลใหม่ต้องเริ่มบนคอร์แรก: นาฬิกาและแป้นพิมพ์ส่งสัญญาณให้คอร์นั้นเท่านั้น
    // desktop อยู่บนคอร์แรกเสมอ ฝากให้มันทำ
    *PLAN.lock() = Some(plan);
    loop {
        crate::tasks::sleep(100);
    }
}

struct Plan {
    devices: Vec<(Device, Option<u64>)>,
    tables: u64,
    page: u64,
    entry: u64,
    info: u64,
}

static PLAN: SpinLock<Option<Plan>> = SpinLock::new(None);

// main loop ของ desktop เรียกทุกรอบ
pub fn poll() {
    let plan = PLAN.lock().take();
    if let Some(plan) = plan {
        go(plan);
    }
}

fn go(plan: Plan) -> ! {
    serial_println!("takeover: starting the other kernel");
    // SAFETY: ตั้งแต่ตรงนี้ไม่กลับแล้ว ทุกอย่างที่ใช้ต่ออยู่นอกช่วงที่ถูกทับ
    unsafe {
        core::arch::asm!("cli");
        if crate::apic::ready() {
            crate::apic::halt_others();
            crate::apic::stop_timer();
        }
        crate::virtio_gpu::let_go(); // จอกลับเป็นแบบที่ได้ตอนบูต ซึ่งเคอร์เนลทุกรุ่นใช้เป็น
        crate::virtio_input::let_go();
        crate::vm::smap_off();
        crate::avx::off(); // รุ่นถัดไปเปิดเองถ้ารู้จัก
        outb(0x21, 0xFF);
        outb(0xA1, 0xFF);
        quiet_devices(&plan.devices);
        core::arch::asm!(
            "mov cr3, {tables}",
            "mov rsp, {stack}",
            "jmp {code}",
            tables = in(reg) plan.tables,
            stack = in(reg) plan.page + 4096 * 4,
            code = in(reg) plan.page,
            in("r9") plan.page + 1024,
            in("r10") plan.entry,
            in("r11") plan.info,
            options(noreturn)
        );
    }
}

fn wait(mut done: impl FnMut() -> bool) {
    for _ in 0..200_000 {
        if done() {
            return;
        }
        inb(0x80); // ~1 µs
    }
}

// สั่งทุกอุปกรณ์ให้หยุด แล้วตัดสิทธิ์เขียน RAM
// SAFETY: คนเรียกปิด interrupt และหยุดคอร์อื่นแล้ว ไม่มีไดรเวอร์ตัวไหนใช้อุปกรณ์อยู่
unsafe fn quiet_devices(devices: &[(Device, Option<u64>)]) {
    let read = |at: u64| core::ptr::read_volatile(at as *const u32);
    let write = |at: u64, v: u32| core::ptr::write_volatile(at as *mut u32, v);
    for (d, at) in devices {
        let code = d.read32(0x08);
        let (class, sub, face) = ((code >> 24) as u8, (code >> 16) as u8, (code >> 8) as u8);
        let on = d.read32(0x04) & 0b100 != 0; // ไม่ได้เปิด DMA = ไม่มีใครใช้มันอยู่
        if !on || class == 3 || class == 6 || (d.read32(0x0C) >> 16) & 0x7F != 0 {
            continue; // จอต้องแสดงภาพต่อ, สะพาน PCI ห้ามปิด (อุปกรณ์ข้างหลังจะหาย)
        }
        match (class, sub, face) {
            // USB xHCI: หยุด แล้วรีเซ็ต
            (0x0C, 3, 0x30) => if let Some(at) = *at {
                let op = at + (read(at) & 0xFF) as u64;
                write(op, read(op) & !1);
                wait(|| read(op + 4) & 1 != 0);
                write(op, 1 << 1);
                wait(|| read(op) & 1 << 1 == 0);
            },
            // SATA AHCI: หยุดรับ/ส่งทุกพอร์ต
            (1, 6, 1) => if let Some(at) = *at {
                let ports = read(at + 0x0C);
                for p in (0..32).filter(|p| ports >> p & 1 != 0) {
                    let cmd = at + 0x118 + p * 0x80;
                    write(cmd, read(cmd) & !1);
                    wait(|| read(cmd) & 1 << 15 == 0);
                    write(cmd, read(cmd) & !(1 << 4));
                    wait(|| read(cmd) & 1 << 14 == 0);
                }
            },
            // NVMe: ปิดตัวควบคุม
            (1, 8, 2) => if let Some(at) = *at {
                write(at + 0x14, read(at + 0x14) & !1);
                wait(|| read(at + 0x1C) & 1 == 0);
            },
            // เสียง HD Audio: รีเซ็ต
            (4, 3, _) => if let Some(at) = *at {
                write(at + 8, read(at + 8) & !1);
                wait(|| read(at + 8) & 1 == 0);
            },
            // การ์ดแลน: Intel (บิต RST) และ Realtek (คำสั่งรีเซ็ตที่พอร์ต 0x37)
            (2, 0, _) if d.read32(0) & 0xFFFF == 0x8086 => if let Some(at) = *at {
                write(at, read(at) | 1 << 26);
                wait(|| read(at) & 1 << 26 == 0);
            },
            (2, 0, _) if d.read32(0) & 0xFFFF == 0x10EC => if let Some(io) = d.io_base() {
                outb(io + 0x37, 0x10);
                wait(|| inb(io + 0x37) & 0x10 == 0);
            },
            _ => {}
        }
        d.write32(0x04, d.read32(0x04) & 0xFFFF & !0b100);
    }
}
