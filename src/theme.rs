// theme.rs — สีชุดเดียวที่ทุกแอปใช้ร่วมกัน (ทั้งในเคอร์เนลและใน user/) อยากเปลี่ยนโทนทั้งระบบแก้ที่นี่ที่เดียว
//
// แนวคิด: สีหนึ่งชื่อมีสองค่า คือธีมมืดกับธีมสว่าง (Tone) ตอนวาดเรียก .now() จะได้ค่าของธีมที่ใช้อยู่
// สลับธีม = เปลี่ยน LIGHT ตัวเดียวแล้ววาดใหม่ทั้งจอ

use crate::gfx::Rgb;
use core::sync::atomic::{AtomicBool, Ordering};

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

pub fn set(light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq)]
pub struct Tone(pub Rgb, pub Rgb); // (มืด, สว่าง)

impl Tone {
    pub fn now(self) -> Rgb {
        if light() { self.1 } else { self.0 }
    }
}

pub const PAGE: Tone = Tone(Rgb(37, 37, 40), Rgb(246, 246, 248)); // พื้นเนื้อหา
pub const SIDE: Tone = Tone(Rgb(31, 31, 34), Rgb(232, 233, 237)); // แถบข้าง
pub const BAR: Tone = Tone(Rgb(45, 45, 49), Rgb(236, 236, 240)); // แถบเครื่องมือ
pub const CARD: Tone = Tone(Rgb(48, 48, 52), Rgb(255, 255, 255)); // การ์ด
pub const CARD_HOVER: Tone = Tone(Rgb(66, 66, 72), Rgb(222, 226, 234));
pub const FIELD: Tone = Tone(Rgb(26, 26, 29), Rgb(255, 255, 255)); // ช่องพิมพ์ กราฟ
pub const BUTTON: Tone = Tone(Rgb(64, 64, 70), Rgb(220, 221, 227));
pub const LINE: Tone = Tone(Rgb(62, 62, 68), Rgb(208, 209, 216));
pub const TEXT: Tone = Tone(Rgb(232, 232, 238), Rgb(28, 28, 32));
pub const DIM: Tone = Tone(Rgb(152, 153, 164), Rgb(100, 102, 112));
pub const FAINT: Tone = Tone(Rgb(98, 99, 108), Rgb(160, 162, 172)); // ปุ่มที่กดไม่ได้ แถบเลื่อน
pub const SELECT: Tone = Tone(Rgb(36, 72, 122), Rgb(184, 214, 255));
pub const HOVER: Tone = Tone(Rgb(255, 255, 255), Rgb(0, 0, 0)); // ทาบาง ๆ ทับตรงที่เมาส์ชี้
pub const GOOD: Tone = Tone(Rgb(92, 208, 128), Rgb(22, 130, 62));
pub const BAD: Tone = Tone(Rgb(255, 116, 104), Rgb(200, 40, 30));
// สองสีนี้เหมือนกันทั้งสองธีม: ตัวหนังสือขาวบนพื้นน้ำเงินอ่านออกเสมอ
pub const ACCENT: Rgb = Rgb(38, 132, 255);
pub const WHITE: Rgb = Rgb(255, 255, 255);
