// theme.rs — สีชุดเดียวที่ทุกแอปในเคอร์เนลใช้ร่วมกัน (ธีมมืด) อยากเปลี่ยนโทนทั้งระบบแก้ที่นี่ที่เดียว

use crate::gfx::Rgb;

pub const PAGE: Rgb = Rgb(37, 37, 40); // พื้นเนื้อหา
pub const SIDE: Rgb = Rgb(31, 31, 34); // แถบข้าง
pub const BAR: Rgb = Rgb(45, 45, 49); // แถบเครื่องมือ
pub const CARD: Rgb = Rgb(48, 48, 52); // การ์ด
pub const CARD_HOVER: Rgb = Rgb(66, 66, 72);
pub const FIELD: Rgb = Rgb(26, 26, 29); // ช่องพิมพ์ กราฟ
pub const BUTTON: Rgb = Rgb(64, 64, 70);
pub const LINE: Rgb = Rgb(62, 62, 68);
pub const TEXT: Rgb = Rgb(232, 232, 238);
pub const DIM: Rgb = Rgb(152, 153, 164);
pub const FAINT: Rgb = Rgb(98, 99, 108); // ปุ่มที่กดไม่ได้ แถบเลื่อน
pub const ACCENT: Rgb = Rgb(38, 132, 255);
pub const SELECT: Rgb = Rgb(36, 72, 122);
pub const WHITE: Rgb = Rgb(255, 255, 255);
pub const GOOD: Rgb = Rgb(92, 208, 128);
pub const BAD: Rgb = Rgb(255, 116, 104);
