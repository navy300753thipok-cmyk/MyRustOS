// multiboot.rs — อ่าน "ข้อมูลบูต" ที่ GRUB ฝากไว้ให้เคอร์เนล
//
// แนวคิด OS:
// - ตอนบูต GRUB รู้อะไรหลายอย่างที่เคอร์เนลอยากรู้: หน่วยความจำมีเท่าไร, จอกราฟิกอยู่ที่ไหน ฯลฯ
//   GRUB เขียนข้อมูลพวกนี้ไว้ในหน่วยความจำ แล้วส่ง address มาทางรีจิสเตอร์ ebx (เราส่งต่อมาเป็น multiboot_info)
// - รูปแบบข้อมูล: 8 ไบต์แรก = ขนาดทั้งหมด (u32) + ช่องสำรอง (u32)
//   ถัดไปเป็น "แท็ก" เรียงกัน แต่ละแท็กขึ้นต้นด้วย ชนิด (u32) และ ขนาด (u32)
//   แท็กเริ่มที่ address หาร 8 ลงตัวเสมอ แท็กชนิด 0 = จบ
// - แท็กชนิด 8 คือข้อมูลจอกราฟิก (framebuffer), ชนิด 6 คือ "แผนที่หน่วยความจำ" (ช่วงไหนเป็น RAM ใช้ได้)

// เลขที่ GRUB ใส่ใน eax เพื่อยืนยันว่า "บูตด้วย multiboot2 จริงนะ"
pub const BOOTLOADER_MAGIC: u32 = 0x36d7_6289;

const TAG_END: u32 = 0;
const TAG_MEMORY_MAP: u32 = 6;
const TAG_FRAMEBUFFER: u32 = 8;

// ข้อมูลจอกราฟิกที่ GRUB ตั้งให้
// #[derive(Clone, Copy)] = ก๊อปค่าได้ง่าย ๆ ด้วย = เพราะข้างในมีแต่ตัวเลข
#[derive(Clone, Copy)]
pub struct FramebufferInfo {
    pub addr: u64,   // address ของพิกเซลแรก (มุมซ้ายบน)
    pub pitch: u32,  // ขนาดหนึ่งแถวเป็นไบต์ (อาจมากกว่า width * 4 เพราะการ์ดจอเติมที่ว่างท้ายแถว)
    pub width: u32,  // ความกว้างเป็นพิกเซล
    pub height: u32, // ความสูงเป็นพิกเซล
    pub bpp: u8,     // bits per pixel: หนึ่งพิกเซลใช้กี่บิต
    pub kind: u8,    // 1 = แบบ RGB (สีตรง ๆ), อย่างอื่นเราไม่รองรับ
    // สีแดง เขียว น้ำเงิน อยู่บิตที่เท่าไรในพิกเซล (การ์ดจอแต่ละรุ่นเรียงต่างกันได้)
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

// หนึ่งช่วงในแผนที่หน่วยความจำ
#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub base: u64,   // address เริ่ม
    pub length: u64, // ยาวกี่ไบต์
    pub kind: u32,   // 1 = RAM ใช้ได้, 3 = ACPI (ใช้ได้หลังอ่านตาราง ACPI), 4 = ต้องเก็บไว้ตอน hibernate, 5 = RAM เสีย, อื่น ๆ = จองไว้ (ห้ามแตะ)
}

impl MemoryRegion {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            1 => "usable",
            3 => "ACPI reclaimable",
            4 => "ACPI NVS",
            5 => "bad memory",
            _ => "reserved",
        }
    }
}

// ขนาดข้อมูลบูตทั้งก้อน (ใช้หาว่าข้อมูลบูตกินพื้นที่ถึงไหน heap จะได้ไม่ทับ)
pub fn info_size(info_addr: usize) -> usize {
    read_u32(info_addr) as usize
}

// ไล่ดูแท็กทีละอัน เรียก visit(ชนิด, address ของแท็ก, ขนาด) ทุกแท็ก
// visit คืน true = "เจอที่ต้องการแล้ว หยุดได้"
// impl FnMut(...) = รับ closure ที่แก้ตัวแปรข้างนอกได้ (Mut) เป็นพารามิเตอร์
pub fn tags(info_addr: usize, mut visit: impl FnMut(u32, usize, usize)) {
    for_each_tag(info_addr, |kind, tag, size| {
        visit(kind, tag, size);
        false
    });
}

fn for_each_tag(info_addr: usize, mut visit: impl FnMut(u32, usize, usize) -> bool) {
    let total_size = info_size(info_addr);
    let mut offset = 8; // ข้าม 8 ไบต์แรก (ขนาดทั้งหมด + ช่องสำรอง)
    while offset + 8 <= total_size {
        let tag = info_addr + offset;
        let kind = read_u32(tag);
        let size = read_u32(tag + 4) as usize;
        if kind == TAG_END || visit(kind, tag, size) {
            break;
        }
        // ไปแท็กถัดไป: ปัดขนาดขึ้นให้หาร 8 ลงตัว
        // (x + 7) & !7 = เทคนิคปัดขึ้นเป็นพหุคูณของ 8 เช่น 20 → 24, 24 → 24
        offset += (size + 7) & !7;
    }
}

// อ่านแผนที่หน่วยความจำ (แท็ก 6): หัวแท็ก 16 ไบต์ แล้วตามด้วยรายการ รายการละ entry_size ไบต์
// แต่ละรายการ: base (u64), length (u64), type (u32), สำรอง (u32)
pub fn memory_map(info_addr: usize, mut visit: impl FnMut(MemoryRegion)) {
    for_each_tag(info_addr, |kind, tag, size| {
        if kind != TAG_MEMORY_MAP {
            return false;
        }
        let entry_size = read_u32(tag + 8) as usize;
        let mut entry = tag + 16;
        while entry_size > 0 && entry + entry_size <= tag + size {
            visit(MemoryRegion { base: read_u64(entry), length: read_u64(entry + 8), kind: read_u32(entry + 16) });
            entry += entry_size;
        }
        true
    });
}

// แท็ก 3 = module: ไฟล์ที่ GRUB โหลดมาวางใน RAM ให้ตามบรรทัด module2 ใน grub.cfg
// (start u32, end u32, แล้วตามด้วยข้อความบรรทัดคำสั่ง) เราใช้ส่งชุดโปรแกรม (programs.rs) ที่ใหญ่เกินจะฝังในเคอร์เนล
pub fn modules(info_addr: usize, mut visit: impl FnMut(usize, usize)) {
    for_each_tag(info_addr, |kind, tag, _size| {
        if kind == 3 {
            visit(read_u32(tag + 8) as usize, read_u32(tag + 12) as usize);
        }
        false // ดูต่อทุกแท็ก (มีได้หลาย module)
    });
}

// แท็ก 15 (หรือ 14 แบบเก่า): สำเนา RSDP ของ ACPI ที่ตัวบูตหามาให้ (acpi.rs ใช้) คืนที่อยู่ของสำเนา
pub fn rsdp(info_addr: usize) -> Option<usize> {
    let mut found = None;
    for_each_tag(info_addr, |kind, tag, _size| {
        if kind == 15 || (kind == 14 && found.is_none()) {
            found = Some(tag + 8);
        }
        kind == 15
    });
    found
}

// แท็ก 1 = ข้อความที่ต่อท้ายชื่อเคอร์เนลในเมนูบูต มีคำนี้ไหม (เช่น "cores=1")
pub fn has_option(info_addr: usize, option: &str) -> bool {
    let mut found = false;
    for_each_tag(info_addr, |kind, tag, size| {
        if kind == 1 && size > 8 {
            let text = unsafe { core::slice::from_raw_parts((tag + 8) as *const u8, size - 8) };
            found = text.windows(option.len()).any(|w| w == option.as_bytes());
        }
        found
    });
    found
}

// ไล่ดูแท็กจนเจอแท็ก framebuffer
pub fn find_framebuffer(info_addr: usize) -> Option<FramebufferInfo> {
    let mut found = None;
    for_each_tag(info_addr, |kind, tag, _size| {
        if kind == TAG_FRAMEBUFFER {
            // ตำแหน่งข้อมูลในแท็ก ตามสเปก multiboot2
            found = Some(FramebufferInfo {
                addr: read_u64(tag + 8),
                pitch: read_u32(tag + 16),
                width: read_u32(tag + 20),
                height: read_u32(tag + 24),
                bpp: read_u8(tag + 28),
                kind: read_u8(tag + 29),
                red_shift: read_u8(tag + 32),
                green_shift: read_u8(tag + 34),
                blue_shift: read_u8(tag + 36),
            });
            return true;
        }
        false
    });
    found
}

// อ่านตัวเลขจาก address ตรง ๆ
// read_unaligned = อ่านได้แม้ address ไม่ลงตัวกับขนาดของตัวเลข (ปลอดภัยไว้ก่อน)
// unsafe เพราะ Rust ไม่รู้ว่า address นี้มีข้อมูลจริงหรือเปล่า เรารับรองเองว่า GRUB เขียนไว้ให้แล้ว
fn read_u8(addr: usize) -> u8 {
    unsafe { core::ptr::read_unaligned(addr as *const u8) }
}

fn read_u32(addr: usize) -> u32 {
    unsafe { core::ptr::read_unaligned(addr as *const u32) }
}

fn read_u64(addr: usize) -> u64 {
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}
