// bt_hid.rs — แปลรายงานของคีย์บอร์ด/เมาส์แบบ HID ทั่วไป ไม่พึ่งเคอร์เนล ทดสอบด้วย tools/bttest
//
// แนวคิด: อุปกรณ์แต่ละรุ่นส่งข้อมูลคนละหน้าตา แต่ทุกตัวมี "report descriptor" บอกว่าบิตไหนคืออะไร
// (เช่น "8 บิตแรกคือปุ่มพิเศษ, ถัดไป 8 บิตว่าง, แล้วแป้น 6 ช่อง") เราอ่านคำอธิบายนั้นครั้งเดียวแล้วใช้แปลทุกรายงาน
// คำอธิบายมาจากอุปกรณ์ในอากาศ: จำกัดขนาดทุกอย่าง อ่านเกิน = ได้ศูนย์

use alloc::vec::Vec;

const MAX_FIELDS: usize = 128;
const MAX_COUNT: u32 = 256;

struct Field {
    id: u8,
    at: u32, // เริ่มที่บิตไหนของรายงาน
    bits: u32,
    count: u32,
    low: i32,
    high: i32,
    variable: bool, // true = ช่องละหนึ่งปุ่ม/แกน, false = ช่องบอก "เลขของปุ่มที่กดอยู่"
    usages: Vec<(u32, u32)>, // ช่วงของความหมาย (หน้า << 16 | เลข)
}

impl Field {
    fn usage(&self, mut n: u32) -> u32 {
        for &(from, to) in &self.usages {
            if n <= to - from {
                return from + n;
            }
            n -= to - from + 1;
        }
        // มีความหมายน้อยกว่าจำนวนช่อง: ช่องที่เหลือใช้อันสุดท้าย
        if self.variable { self.usages.last().map_or(0, |u| u.1) } else { 0 }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Mouse {
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
    pub buttons: u8, // บิต 0 ซ้าย 1 ขวา 2 กลาง
}

#[derive(Default, PartialEq, Debug)]
pub struct Change {
    pub pressed: Vec<u32>,
    pub released: Vec<u32>,
    pub mouse: Option<Mouse>,
}

#[derive(Default)]
pub struct Reader {
    fields: Vec<Field>,
    pub ids: bool,            // รายงานขึ้นต้นด้วยเลขประจำรายงานไหม
    held: Vec<(u8, u32)>, // (รายงานไหนบอก, ปุ่ม) ที่กดค้างอยู่
}

impl Reader {
    pub fn new(descriptor: &[u8]) -> Reader {
        let mut out = Reader::default();
        #[derive(Clone, Default)]
        struct Global {
            page: u32,
            low: i32,
            high: i32,
            bits: u32,
            count: u32,
            id: u8,
        }
        let mut g = Global::default();
        let mut saved: Vec<Global> = Vec::new();
        let (mut usages, mut first): (Vec<(u32, u32)>, Option<u32>) = (Vec::new(), None);
        let mut ends = [0u32; 256]; // แต่ละรายงานยาวถึงบิตไหนแล้ว
        let mut at = 0;
        while let Some(&head) = descriptor.get(at) {
            if head == 0xFE {
                at += 3 + descriptor.get(at + 1).copied().unwrap_or(0) as usize; // แบบยาว: ไม่มีใครใช้
                continue;
            }
            let size = [0, 1, 2, 4][head as usize & 3];
            let Some(raw) = descriptor.get(at + 1..at + 1 + size) else { break };
            at += 1 + size;
            let value = raw.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
            let signed = match size { 1 => value as u8 as i8 as i32, 2 => value as u16 as i16 as i32, _ => value as i32 };
            let full = |v: u32| if size == 4 { v } else { g.page << 16 | v };
            match head & 0xFC {
                0x04 => g.page = value & 0xFFFF,
                0x14 => g.low = signed,
                0x24 => g.high = if signed < g.low { value as i32 } else { signed }, // 0xFF ที่จริงคือ 255 ไม่ใช่ -1
                0x74 => g.bits = value.min(32),
                0x84 => {
                    g.id = value as u8;
                    out.ids = true;
                }
                0x94 => g.count = value.min(MAX_COUNT),
                0xA4 if saved.len() < 8 => saved.push(g.clone()),
                0xB4 => g = saved.pop().unwrap_or_default(),
                0x08 if usages.len() < 64 => usages.push((full(value), full(value))),
                0x18 => first = Some(full(value)),
                0x28 => {
                    if let Some(from) = first.take().filter(|&f| f <= full(value) && usages.len() < 64) {
                        usages.push((from, full(value)));
                    }
                }
                // Input / Output / Collection / Feature / End Collection
                0x80 | 0x90 | 0xA0 | 0xB0 | 0xC0 => {
                    if head & 0xFC == 0x80 {
                        let end = &mut ends[g.id as usize];
                        if value & 1 == 0 && g.bits > 0 && g.count > 0 && !usages.is_empty() && out.fields.len() < MAX_FIELDS {
                            out.fields.push(Field { id: g.id, at: *end, bits: g.bits, count: g.count, low: g.low, high: g.high, variable: value & 2 != 0, usages: usages.clone() });
                        }
                        *end = end.saturating_add(g.bits * g.count).min(1 << 16);
                    }
                    usages.clear();
                    first = None;
                }
                _ => {}
            }
        }
        out
    }

    // คีย์บอร์ด/เมาส์แบบมาตรฐานขั้นต่ำ (boot protocol) สำหรับอุปกรณ์ที่ไม่ยอมบอกคำอธิบาย
    pub fn boot() -> Reader {
        Reader::new(&[
            5, 1, 9, 6, 0xA1, 1, 0x85, 1, 5, 7, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 8, 0x81, 2, 0x95, 1, 0x75, 8, 0x81, 1, //
            0x95, 6, 0x75, 8, 0x15, 0, 0x26, 0xFF, 0, 0x19, 0, 0x29, 0xFF, 0x81, 0, 0xC0, //
            5, 1, 9, 2, 0xA1, 1, 0x85, 2, 5, 9, 0x19, 1, 0x29, 3, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 3, 0x81, 2, 0x75, 5, 0x95, 1, 0x81, 1, //
            5, 1, 9, 0x30, 9, 0x31, 9, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 8, 0x95, 3, 0x81, 6, 0xC0,
        ])
    }

    pub fn has_keys(&self) -> bool {
        self.fields.iter().any(|f| f.usages.iter().any(|u| u.0 >> 16 == 7))
    }

    pub fn has_pointer(&self) -> bool {
        self.fields.iter().any(|f| f.usages.iter().any(|u| (u.0..=u.1).contains(&0x1_0030)))
    }

    pub fn feed(&mut self, id: u8, data: &[u8]) -> Change {
        let mut change = Change::default();
        let mut now: Vec<u32> = Vec::new();
        let (mut mouse, mut is_mouse, mut known) = (Mouse::default(), false, false);
        for f in self.fields.iter().filter(|f| f.id == id) {
            known = true;
            for i in 0..f.count {
                let raw = bits(data, f.at + i * f.bits, f.bits);
                let value = if f.low < 0 && f.bits < 32 { ((raw << (32 - f.bits)) as i32) >> (32 - f.bits) } else { raw as i32 };
                if !f.variable {
                    // เลขของปุ่มที่กดอยู่ นอกช่วง = ช่องว่าง
                    if value >= f.low && value <= f.high {
                        let usage = f.usage((value - f.low) as u32);
                        if (0x7_0001..=0x7_0003).contains(&usage) {
                            return Change::default(); // "กดพร้อมกันมากเกินไป": รายงานนี้เชื่อไม่ได้
                        }
                        if usage & 0xFFFF != 0 && !now.contains(&usage) {
                            now.push(usage);
                        }
                    }
                    continue;
                }
                let usage = f.usage(i);
                match usage {
                    0x1_0030 => (mouse.dx, is_mouse) = (value, true),
                    0x1_0031 => (mouse.dy, is_mouse) = (value, true),
                    0x1_0038 => (mouse.wheel, is_mouse) = (value, true),
                    0x9_0001..=0x9_0003 => {
                        mouse.buttons |= ((value != 0) as u8) << (usage & 0xF) >> 1;
                        is_mouse = true;
                    }
                    _ if value != 0 && f.bits == 1 && !now.contains(&usage) => now.push(usage),
                    _ => {}
                }
            }
        }
        if !known {
            return change;
        }
        // เทียบกับที่รายงานเลขเดียวกันนี้เคยบอกไว้
        change.released = self.held.iter().filter(|(r, u)| *r == id && !now.contains(u)).map(|h| h.1).collect();
        change.pressed = now.iter().copied().filter(|u| !self.held.contains(&(id, *u))).collect();
        self.held.retain(|h| h.0 != id);
        self.held.extend(now.into_iter().map(|u| (id, u)));
        change.mouse = is_mouse.then_some(mouse);
        change
    }

    // สายหลุด: ทุกปุ่มที่ค้างอยู่ต้องถือว่าปล่อยแล้ว
    pub fn release_all(&mut self) -> Vec<u32> {
        core::mem::take(&mut self.held).into_iter().map(|h| h.1).collect()
    }
}

fn bits(data: &[u8], at: u32, count: u32) -> u32 {
    let mut v = 0u64;
    for k in 0..5 {
        v |= (data.get((at / 8) as usize + k).copied().unwrap_or(0) as u64) << (8 * k);
    }
    (v >> (at % 8) & ((1u64 << count) - 1)) as u32
}
