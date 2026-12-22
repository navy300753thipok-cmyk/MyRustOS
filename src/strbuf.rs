// strbuf.rs — ข้อความความยาวไม่เกิน N ไบต์ ที่เก็บใน array ขนาดคงที่
//
// ทำไมต้องมี: String ของ Rust ต้องใช้ heap (หน่วยความจำที่ขอเพิ่มได้เรื่อย ๆ) ซึ่งเคอร์เนลเรายังไม่มี
// StrBuf จึงจองที่ไว้ล่วงหน้า N ไบต์ ถ้าเขียนเกินจะตัดทิ้ง ไม่พัง
//
// <const N: usize> = const generic: ขนาด array เป็นพารามิเตอร์ของ type เลย
// เช่น StrBuf<16> กับ StrBuf<128> เป็นคนละ type ที่ขนาดต่างกัน

use core::fmt;

#[derive(Clone, Copy)] // ก๊อปได้ (เป็นแค่ array กับตัวเลข) ใช้ส่งชื่องานออกจากตารางงานโดยไม่แตะ heap
pub struct StrBuf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> StrBuf<N> {
    pub const fn new() -> StrBuf<N> {
        StrBuf { bytes: [0; N], len: 0 }
    }

    // ข้างในเราใส่แต่ UTF-8 ที่ถูกต้องเสมอ (เติมทีละ char/str ครบตัว) จึงแปลงกลับเป็น &str ได้
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    // เติมข้อความ คืน false ถ้าที่ไม่พอ (ไม่เติมเลย)
    pub fn push_str(&mut self, s: &str) -> bool {
        if self.len + s.len() > N {
            return false;
        }
        self.bytes[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        true
    }

    pub fn push(&mut self, c: char) -> bool {
        let mut tmp = [0u8; 4];
        self.push_str(c.encode_utf8(&mut tmp))
    }
}

// ใช้ write!(buf, "...") จัดรูปแบบข้อความลง StrBuf ได้ ส่วนที่เกินถูกตัดทิ้งทีละตัวอักษร
impl<const N: usize> fmt::Write for StrBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if !self.push(c) {
                break;
            }
        }
        Ok(())
    }
}
