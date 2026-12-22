// mouse.rs — แปลงไบต์จากเมาส์ PS/2 เป็น "การขยับ + ปุ่มที่กด" แล้ววาดตัวชี้บนจอ
//
// แนวคิด OS:
// - เมาส์ไม่ได้บอกว่า "อยู่ตรงไหน" แต่บอกว่า "ขยับไปเท่าไร" (dx, dy) ตำแหน่งจริง OS ต้องบวกสะสมเอง
// - ข้อมูลมาเป็นชุดละ 3 ไบต์ เรียกว่า packet
//     ไบต์ 0: บิต 0 = ปุ่มซ้าย, บิต 1 = ปุ่มขวา, บิต 2 = ปุ่มกลาง, บิต 3 = เป็น 1 เสมอ,
//             บิต 4 = dx ติดลบ, บิต 5 = dy ติดลบ, บิต 6-7 = ขยับเร็วเกินจนค่าล้น
//     ไบต์ 1: dx (8 บิตล่าง)    ไบต์ 2: dy (8 บิตล่าง)
// - dy เป็นบวกแปลว่าเลื่อนขึ้น แต่แถวบนจอยิ่งขึ้นเลขยิ่งน้อย จึงต้องกลับเครื่องหมาย
// - จอตอนนี้เป็นโหมดตัวอักษร ตัวชี้เมาส์จึงเป็น "ช่องที่กลับสี" ไม่ใช่ลูกศร

use crate::vga;
use core::sync::atomic::{AtomicBool, Ordering};

// เมาส์ตอบว่ามีล้อ (ps2::enable_wheel) → packet ละ 4 ไบต์
static WHEEL: AtomicBool = AtomicBool::new(false);

pub fn set_wheel(on: bool) {
    WHEEL.store(on, Ordering::Relaxed);
}

pub fn has_wheel() -> bool {
    WHEEL.load(Ordering::Relaxed)
}

// สิ่งที่ได้จาก packet หนึ่งชุด
// #[derive(Clone, Copy, PartialEq)] = ให้ Rust เขียนโค้ดให้อัตโนมัติ:
//   Clone/Copy = ก๊อปค่าได้ง่าย ๆ ด้วย =, PartialEq = เปรียบเทียบด้วย == ได้
#[derive(Clone, Copy, PartialEq)]
pub struct Buttons {
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

pub struct MouseEvent {
    pub dx: i32, // i32 = จำนวนเต็มมีเครื่องหมาย (ติดลบได้) ต่างจาก u8/usize ที่ติดลบไม่ได้
    pub dy: i32,
    pub wheel: i32, // ล้อ: ลบ = หมุนขึ้น (ออกจากตัว), บวก = หมุนลง
    pub buttons: Buttons,
}

// ตัวประกอบ packet: เก็บไบต์ไว้จนครบ 3 ตัว
pub struct Mouse {
    packet: [u8; 4], // [u8; 4] = array ของ u8 ยาว 4 ตัว (เมาส์มีล้อใช้ครบ 4 ไม่มีล้อใช้ 3)
    index: usize,    // ได้มาแล้วกี่ไบต์
}

impl Mouse {
    pub const fn new() -> Mouse {
        Mouse { packet: [0; 4], index: 0 }
    }

    // รับไบต์จากเมาส์ทีละตัว ครบ 3 ตัวเมื่อไรคืน Some(MouseEvent)
    pub fn handle_byte(&mut self, byte: u8) -> Option<MouseEvent> {
        // ไบต์แรกของ packet ต้องมีบิต 3 เป็น 1 เสมอ ถ้าไม่ใช่แปลว่าเราหลุดจังหวะ
        // ทิ้งไบต์นี้ไปแล้วรอไบต์แรกตัวใหม่ (จะกลับมาเข้าจังหวะเองใน packet ถัดไป)
        if self.index == 0 && byte & 0x08 == 0 {
            return None;
        }
        self.packet[self.index] = byte;
        self.index += 1;
        let size = if has_wheel() { 4 } else { 3 };
        if self.index < size {
            return None;
        }
        self.index = 0;

        let flags = self.packet[0];
        if flags & 0xC0 != 0 {
            return None; // ค่าล้น เชื่อถือไม่ได้ ทิ้ง packet นี้
        }
        // dx, dy เป็นเลข 9 บิต: 8 บิตอยู่ในไบต์ 1/2 บิตเครื่องหมายอยู่ใน flags
        // ถ้าบิตเครื่องหมายเป็น 1 ค่าจริงคือ (ค่า 8 บิต - 256) เช่น 0xFF = -1
        let mut dx = self.packet[1] as i32;
        let mut dy = self.packet[2] as i32;
        if flags & 0x10 != 0 {
            dx -= 256;
        }
        if flags & 0x20 != 0 {
            dy -= 256;
        }

        // ไบต์ที่ 4: 4 บิตล่างเป็นเลขมีเครื่องหมาย (-8..7) ขยายเครื่องหมายด้วยการเลื่อนบิต
        // (x << 4) as i8 >> 4 = ดัน 4 บิตไปไว้บนสุดของ i8 แล้วเลื่อนกลับ บิตเครื่องหมายจะถูกก๊อปลงมาเอง
        let wheel = if size == 4 { ((self.packet[3] << 4) as i8 >> 4) as i32 } else { 0 };

        Some(MouseEvent {
            dx,
            dy,
            wheel,
            buttons: Buttons {
                left: flags & 0x01 != 0,
                right: flags & 0x02 != 0,
                middle: flags & 0x04 != 0,
            },
        })
    }
}

// ความละเอียดของการขยับ: ขยับ 8 หน่วยในแนวนอน หรือ 16 หน่วยในแนวตั้ง = หนึ่งช่องตัวอักษร
// (ช่องตัวอักษรบนจอจริงกว้าง 8 พิกเซล สูง 16 พิกเซล)
const UNITS_PER_COL: i32 = 8;
const UNITS_PER_ROW: i32 = 16;
const MAX_X: i32 = vga::WIDTH as i32 * UNITS_PER_COL - 1;
const MAX_Y: i32 = vga::HEIGHT as i32 * UNITS_PER_ROW - 1;

// ตัวชี้เมาส์บนจอ
pub struct Pointer {
    x: i32,
    y: i32,
    shown: bool, // ตอนนี้กลับสีช่องไว้อยู่หรือเปล่า
}

impl Pointer {
    // เริ่มที่กลางจอ
    pub const fn new() -> Pointer {
        Pointer { x: MAX_X / 2, y: MAX_Y / 2, shown: false }
    }

    pub fn col(&self) -> usize {
        (self.x / UNITS_PER_COL) as usize
    }

    pub fn row(&self) -> usize {
        (self.y / UNITS_PER_ROW) as usize
    }

    pub fn move_by(&mut self, dx: i32, dy: i32) {
        // clamp = บีบค่าให้อยู่ในช่วง ไม่ให้ตัวชี้หลุดขอบจอ
        self.x = (self.x + dx).clamp(0, MAX_X);
        self.y = (self.y - dy).clamp(0, MAX_Y); // ลบ เพราะ dy บวก = ขึ้น
    }

    // แสดงตัวชี้ = กลับสีช่องที่ตัวชี้อยู่
    pub fn show(&mut self) {
        if !self.shown {
            vga::invert(self.row(), self.col());
            self.shown = true;
        }
    }

    // ซ่อนตัวชี้ = กลับสีช่องเดิมคืน
    // ต้องซ่อนก่อนเขียนอะไรลงจอทุกครั้ง ไม่งั้นช่องที่ถูกเขียนทับหรือเลื่อนไปจะติดสีกลับค้างไว้
    pub fn hide(&mut self) {
        if self.shown {
            vga::invert(self.row(), self.col());
            self.shown = false;
        }
    }
}
