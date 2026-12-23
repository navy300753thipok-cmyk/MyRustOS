// acpi.rs — ถาม firmware ว่าเครื่องนี้มี CPU กี่คอร์ และปิดเครื่องยังไง
//
// แนวคิด OS:
// - ACPI = ชุดตารางที่ firmware (BIOS/UEFI) เขียนไว้ใน RAM บอก OS ว่าเครื่องมีอะไรบ้าง
// - เริ่มจาก RSDP (ป้าย "RSD PTR ") → ชี้ไปสารบัญ (RSDT แบบ 32 บิต หรือ XSDT แบบ 64 บิต) → ชี้ไปตารางต่าง ๆ
// - ตารางที่เราต้องการคือ MADT (ป้าย "APIC"): มีหนึ่งรายการต่อหนึ่งคอร์ บอกหมายเลข APIC ID ของคอร์นั้น
//   ซึ่งใช้เป็น "ที่อยู่" ตอนส่งสัญญาณไปปลุก
// - ทุกตารางมี checksum: บวกทุกไบต์แล้วต้องได้ 0 (ไม่ตรง = ไม่ใช่ตารางจริงหรือเสีย ห้ามเชื่อ)

use crate::pci::Device;
use crate::port::{inw, outb, outw};
use crate::spin::SpinLock;
use crate::tasks;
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

// ทุกตารางในสารบัญ: (ป้าย 4 ตัว, ที่อยู่, ความยาว)
fn tables(boot_info: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut found = Vec::new();
    let Some(rsdp) = crate::multiboot::rsdp(boot_info).filter(|&a| is_rsdp(a)).or_else(scan_bios) else { return found };
    // รุ่น 2 ขึ้นไปมี XSDT (ตัวชี้ 64 บิต) รุ่นแรกมีแค่ RSDT (32 บิต)
    let xsdt = if read::<u8>(rsdp + 15) >= 2 { read::<u64>(rsdp + 24) as usize } else { 0 };
    let (root, width) = match table(xsdt) {
        Some(t) => (t, 8),
        None => match table(read::<u32>(rsdp + 16) as usize) {
            Some(t) => (t, 4),
            None => return found,
        },
    };
    for at in (root.0 + 36..(root.0 + root.1 + 1).saturating_sub(width)).step_by(width) {
        let address = if width == 8 { read::<u64>(at) as usize } else { read::<u32>(at) as usize };
        if let Some((start, length)) = table(address) {
            found.push((read::<[u8; 4]>(start), start, length));
        }
    }
    found
}

// APIC ID ของทุกคอร์ที่ใช้ได้ (ว่าง = ไม่มีข้อมูล ให้ใช้คอร์เดียว)
pub fn cpus(boot_info: usize) -> Vec<u32> {
    let mut ids = Vec::new();
    let Some((_, madt, length)) = tables(boot_info).into_iter().find(|t| &t.0 == b"APIC") else { return ids };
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
    ids
}

// ---------- ปิดเครื่อง รีสตาร์ท และปุ่มเปิดปิด ----------
//
// - ตาราง FADT (ป้าย "FACP") บอกว่ารีจิสเตอร์จัดการพลังงาน (PM1) ของเครื่องนี้อยู่พอร์ตไหน แต่ละเมนบอร์ดไม่เหมือนกัน
// - ปิดเครื่อง = เข้าสถานะ "S5": เขียนเลขชนิดการหลับ + บิต SLP_EN ลง PM1 Control ไฟเลี้ยงถูกตัดทันที
// - เลขชนิดของ S5 ไม่ได้อยู่ในตารางตรง ๆ แต่อยู่ในโปรแกรมภาษา AML (ตาราง DSDT/SSDT) ชื่อ \_S5
//   ตัวแปล AML เต็ม ๆ ใหญ่มาก แต่ค่านี้เขียนเป็นค่าคงที่เสมอในทางปฏิบัติ จึงหาชื่อแล้วแกะเฉพาะตรงนั้นพอ
// - ปุ่มที่ตัวเครื่อง: กดแล้วบิต PWRBTN_STS ใน PM1 Status ติด เราถามเป็นระยะ
//   ต้องเปิดบิต PWRBTN_EN ใน PM1 Enable ก่อน ชิปถึงจะจด (สัญญาณ interrupt ที่ตามมาถูก PIC ปิดไว้ ไม่มีใครถูกขัด)

// รีจิสเตอร์หนึ่งตัวตามที่ ACPI บอก: พอร์ต หรือที่อยู่ในหน่วยความจำ
#[derive(Clone, Copy)]
enum Register {
    Port(u16),
    Memory(usize),
    Pci(u64), // ช่องตั้งค่า PCI บน bus 0 (ใช้กับการรีเซ็ตเท่านั้น)
}

#[derive(Clone, Copy)]
struct Power {
    status: [Option<Register>; 2],  // PM1 Status (a, b)
    control: [Option<Register>; 2], // PM1 Control (a, b)
    half: usize,                    // PM1 Enable อยู่ถัดจาก PM1 Status กี่ไบต์
    off: Option<[u8; 2]>,           // เลขชนิดของ S5 สำหรับ a และ b
    sleep: Option<Register>,        // เครื่องแบบ "hardware-reduced" ไม่มี PM1 ใช้ตัวนี้แทน
    reset: Option<(Register, u8)>,
    enable: Option<(u16, u8)>, // เขียนค่านี้ที่พอร์ตนี้ = ขอให้ firmware ยกการจัดการพลังงานให้ OS
    laptop: bool,
}

static POWER: SpinLock<Option<Power>> = SpinLock::new(None);

const OS_IN_CHARGE: u16 = 1; // SCI_EN ใน PM1 Control
const SLEEP_NOW: u16 = 1 << 13; // SLP_EN
const BUTTON: u16 = 1 << 8; // PWRBTN_STS ใน PM1 Status (เขียน 1 = ล้าง)

impl Register {
    fn after(self, bytes: usize) -> Register {
        match self {
            Register::Port(p) => Register::Port(p + bytes as u16),
            Register::Memory(a) => Register::Memory(a + bytes),
            other => other,
        }
    }

    fn read16(self) -> u16 {
        match self {
            Register::Port(p) => inw(p),
            Register::Memory(a) => unsafe { core::ptr::read_volatile(a as *const u16) },
            Register::Pci(_) => 0,
        }
    }

    fn write16(self, value: u16) {
        match self {
            Register::Port(p) => outw(p, value),
            Register::Memory(a) => unsafe { core::ptr::write_volatile(a as *mut u16, value) },
            Register::Pci(_) => {}
        }
    }

    fn write8(self, value: u8) {
        match self {
            Register::Port(p) => outb(p, value),
            Register::Memory(a) => unsafe { core::ptr::write_volatile(a as *mut u8, value) },
            Register::Pci(a) => {
                let device = Device { bus: 0, slot: (a >> 32) as u8, function: (a >> 16) as u8 };
                let (at, shift) = (a as u8 & !3, (a as u32 & 3) * 8);
                device.write32(at, device.read32(at) & !(0xFF << shift) | (value as u32) << shift);
            }
        }
    }

    // "Generic Address": ชนิดที่อยู่ 1 ไบต์, ความกว้าง 3 ไบต์, ที่อยู่ 8 ไบต์
    fn from_generic(at: usize) -> Option<Register> {
        match (read::<u8>(at), read::<u64>(at + 4)) {
            (_, 0) => None,
            (0, a) => {
                crate::paging::map_device(a, 8);
                Some(Register::Memory(a as usize))
            }
            (1, p) if p <= u16::MAX as u64 => Some(Register::Port(p as u16)),
            (2, a) => Some(Register::Pci(a)),
            _ => None,
        }
    }
}

// อ่านตารางครั้งเดียวตอนบูต
pub fn init(boot_info: usize) {
    let tables = tables(boot_info);
    let Some(&(_, fadt, length)) = tables.iter().find(|t| &t.0 == b"FACP") else { return };
    let has = |end: usize| length >= end; // ตารางรุ่นเก่าสั้นกว่า
    // ช่องใหม่ (64 บิต) ถ้ามี ไม่งั้นช่องเก่า (เลขพอร์ต 32 บิต)
    let register = |new: usize, old: usize| {
        let extended = if has(new + 12) { Register::from_generic(fadt + new) } else { None };
        extended.or_else(|| Some(read::<u32>(fadt + old)).filter(|&p| p != 0 && p <= 0xFFFF).map(|p| Register::Port(p as u16)))
    };
    let flags = if has(116) { read::<u32>(fadt + 112) } else { 0 };
    let new_code = if has(148) { read::<u64>(fadt + 140) as usize } else { 0 };
    let code = table(new_code).or_else(|| table(read::<u32>(fadt + 40) as usize));
    let more = tables.iter().filter(|t| &t.0 == b"SSDT").map(|t| (t.1, t.2));
    let off = code.into_iter().chain(more).find_map(|(start, length)| {
        // SAFETY: ตารางผ่าน checksum แล้ว และอยู่ใน RAM ที่ firmware จองไว้
        off_type(unsafe { core::slice::from_raw_parts(start as *const u8, length) })
    });
    let (command, value) = (read::<u32>(fadt + 48), read::<u8>(fadt + 52));
    let reduced = flags & 1 << 20 != 0;
    let power = Power {
        status: if reduced { [None; 2] } else { [register(148, 56), register(160, 60)] },
        control: if reduced { [None; 2] } else { [register(172, 64), register(184, 68)] },
        half: read::<u8>(fadt + 88) as usize / 2,
        off,
        sleep: if reduced && has(256) { Register::from_generic(fadt + 244) } else { None },
        reset: if flags & 1 << 10 != 0 && has(129) { Register::from_generic(fadt + 116).map(|r| (r, read::<u8>(fadt + 128))) } else { None },
        enable: (command != 0 && command <= 0xFFFF && value != 0).then_some((command as u16, value)),
        laptop: read::<u8>(fadt + 45) == 2,
    };
    serial_println!("acpi: turning off {}, reset register {}", if off.is_some() { "possible" } else { "unknown" }, if power.reset.is_some() { "yes" } else { "no" });
    *POWER.lock() = Some(power);
}

// หา Name (\_S5, Package { a, b, ... }) ในโค้ด AML
fn off_type(code: &[u8]) -> Option<[u8; 2]> {
    (1..code.len().saturating_sub(12)).filter(|&i| code[i..].starts_with(b"_S5_")).find_map(|i| {
        let named = code[i - 1] == 0x08 || i >= 2 && code[i - 2..i] == [0x08, b'\\'];
        if !named || code[i + 4] != 0x12 {
            return None; // ไม่ใช่การตั้งชื่อ หรือค่าไม่ใช่ Package
        }
        let mut at = i + 5;
        at += 1 + (code[at] >> 6) as usize; // ความยาวของ Package ใช้ 1-4 ไบต์ สองบิตบนบอกว่ามีต่ออีกกี่ไบต์
        at += 1; // จำนวนสมาชิก
        let mut number = || {
            let (value, size) = match *code.get(at)? {
                0x00 => (0, 1),
                0x01 => (1, 1),
                0x0A => (*code.get(at + 1)?, 2),
                0x0B => (*code.get(at + 1)?, 3),
                0x0C => (*code.get(at + 1)?, 5),
                _ => return None,
            };
            at += size;
            Some(value)
        };
        let first = number()?;
        Some([first & 7, number().unwrap_or(first) & 7]) // บางเครื่องมีสมาชิกเดียว
    })
}

impl Power {
    // ขอให้ firmware ยกการจัดการพลังงานให้ OS (เครื่อง UEFI ส่วนใหญ่ยกให้แล้วตั้งแต่บูต)
    fn take_charge(&self) -> bool {
        let Some(control) = self.control[0] else { return false };
        if control.read16() & OS_IN_CHARGE != 0 {
            return true;
        }
        let Some((port, value)) = self.enable else { return false };
        outb(port, value);
        for _ in 0..300 {
            if control.read16() & OS_IN_CHARGE != 0 {
                return true;
            }
            tasks::sleep(1);
        }
        false
    }
}

// ปิดเครื่อง ถ้ากลับมาจากฟังก์ชันนี้ = ปิดไม่ได้
pub fn turn_off() {
    let Some(p) = *POWER.lock() else { return };
    let Some(kind) = p.off else { return };
    serial_println!("acpi: turning off");
    if let Some(sleep) = p.sleep {
        sleep.write8(kind[0] << 2 | 1 << 5);
    }
    p.take_charge();
    for (register, kind) in p.control.into_iter().zip(kind) {
        if let Some(r) = register {
            // เก็บบิตอื่นไว้ เปลี่ยนแค่ชนิดการหลับ (บิต 10-12) แล้วสั่ง
            r.write16(r.read16() & !(7 << 10 | SLEEP_NOW) | (kind as u16) << 10 | SLEEP_NOW);
        }
    }
    tasks::sleep(100);
}

// รีสตาร์ทด้วยรีจิสเตอร์ที่เครื่องบอกไว้ กลับมา = ไม่มี หรือไม่ได้ผล
pub fn reset() {
    let Some((register, value)) = (*POWER.lock()).and_then(|p| p.reset) else { return };
    serial_println!("acpi: resetting");
    register.write8(value);
    tasks::sleep(20);
}

// งานเบื้องหลัง: คอยดูปุ่มที่ตัวเครื่อง กด = ปิดแบบบันทึกไฟล์ก่อน (กดค้าง 4 วินาทียังตัดไฟทันทีเหมือนเดิม ชิปทำเอง)
pub fn watch_button() -> alloc::string::String {
    let nothing = alloc::string::String::new;
    let Some(p) = *POWER.lock() else { return nothing() };
    // โน้ตบุ๊กบางรุ่นหวังให้ OS คุมพัดลมด้วยหลังยกให้แล้ว (ต้องมีตัวแปล AML) จึงไม่ขอ ปุ่มทำงานตามที่ firmware ทำ
    let ready = if p.laptop { p.control[0].is_some_and(|c| c.read16() & OS_IN_CHARGE != 0) } else { p.take_charge() };
    let registers: Vec<Register> = p.status.into_iter().flatten().collect();
    if !ready || registers.is_empty() {
        return nothing();
    }
    for r in &registers {
        r.write16(BUTTON); // ที่กดตอนเปิดเครื่องยังค้างอยู่
        if p.half >= 2 {
            r.after(p.half).write16(BUTTON);
        }
    }
    serial_println!("acpi: watching the power button");
    loop {
        tasks::sleep(10);
        for r in &registers {
            let value = r.read16();
            if value != u16::MAX && value & BUTTON != 0 {
                r.write16(BUTTON);
                serial_println!("acpi: power button");
                crate::power::off();
            }
        }
    }
}
