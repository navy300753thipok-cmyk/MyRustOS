// clipboard.rs — คลิปบอร์ดข้อความ ใช้ร่วมกันทุกแอป (Ctrl+C ในแอปหนึ่ง → Ctrl+V อีกแอปได้)
//
// แนวคิด OS:
// - คลิปบอร์ดเป็นของ "ระบบ" ไม่ใช่ของแอป: แอปที่คัดลอกฝากข้อความไว้กับ OS แอปที่วางมาขอจาก OS
//   (Windows/X11/Wayland ทำแบบนี้ ต่างกันตรงที่ของจริงเก็บได้หลายรูปแบบ เช่น รูปภาพ)
// - ของเราเป็นข้อความ UTF-8 อย่างเดียว เก็บใน SpinLock เพราะหลายแอป (หลาย task) อาจแตะพร้อมกัน

use crate::spin::SpinLock;
use core::sync::atomic::{AtomicU64, Ordering};
use alloc::string::String;

static CLIPBOARD: SpinLock<String> = SpinLock::new(String::new());
static VERSION: AtomicU64 = AtomicU64::new(1); // เปลี่ยนทุกครั้งที่มีของใหม่ (โปรแกรม Linux ต้องได้ข่าว)

const MAX: usize = 256 * 1024; // กันคัดลอกของใหญ่เกินจน heap เต็ม

pub fn set(text: &str) {
    let mut clip = CLIPBOARD.lock();
    clip.clear();
    // ตัดที่ขอบตัวอักษร (ห้ามตัดกลางตัวไทย 3 ไบต์)
    let mut end = text.len().min(MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    clip.push_str(&text[..end]);
    drop(clip);
    VERSION.fetch_add(1, Ordering::SeqCst);
    crate::tasks::notify_event();
}

pub fn version() -> u64 {
    VERSION.load(Ordering::SeqCst)
}

// ก๊อปข้อความออกมา (ไม่ถือล็อกไว้ระหว่างที่แอปใช้)
pub fn get() -> String {
    CLIPBOARD.lock().clone()
}
