// letters.rs — ข้อมูลของฟอนต์เรียบฝั่งแอป: ขอจากเคอร์เนลครั้งเดียว (system call 49) แล้วเก็บไว้จนแอปปิด
// OS รุ่นเก่าไม่รู้จักเลขนี้ (คืนค่าติดลบ) หรือผู้ใช้เลือกฟอนต์พิกเซล (คืน 0) = ใช้ฟอนต์พิกเซลในตัวแอป

use alloc::vec::Vec;

const FONT: u64 = 49;
const THEME: u64 = 50;
static mut DATA: &[u8] = &[];

pub fn data() -> &'static [u8] {
    // SAFETY: แอปที่ใช้ crate นี้มี thread เดียว และ DATA เปลี่ยนแค่ครั้งเดียวใน update
    unsafe { DATA }
}

// ถามเคอร์เนลว่าตอนนี้ใช้ฟอนต์แบบไหน คืน true = เปลี่ยนไปจากเดิม ต้องวาดใหม่
pub fn update() -> bool {
    let size = rt::syscall(FONT, 0, 0, 0, 0);
    if size > 0 && data().is_empty() {
        let mut bytes: Vec<u8> = alloc::vec![0; size as usize];
        if rt::syscall(FONT, bytes.as_mut_ptr() as u64, size as u64, 0, 0) == size {
            // SAFETY: เหมือน data()
            unsafe { DATA = bytes.leak() }; // leak = ไม่คืนหน่วยความจำ ใช้ได้ตลอดอายุแอป
        }
    }
    let on = size > 0 && !data().is_empty();
    // ธีม: OS รุ่นเก่าไม่รู้จักเลขนี้ (คืน -1) = มืดเหมือนเดิม
    let light = rt::syscall(THEME, 0, 0, 0, 0) == 1;
    let changed = on != crate::smooth::on() || light != crate::theme::light();
    crate::theme::set(light);
    crate::smooth::set(on);
    changed
}
