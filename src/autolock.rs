// autolock.rs — ล็อกหน้าจอเองเมื่อไม่มีใครแตะเครื่องนานเท่าที่ผู้ใช้เลือก (เก็บใน lock.cfg ของแต่ละคน)

use core::sync::atomic::{AtomicU64, Ordering};

const FILE: &str = "lock.cfg";
const CHOICES: [u64; 4] = [0, 5, 15, 30]; // นาที 0 = ไม่ล็อกเอง
static MINUTES: AtomicU64 = AtomicU64::new(0);

pub fn load() {
    let path = crate::fs::join(&crate::users::home(), FILE);
    let text = crate::fs::FS.lock().read(&path).ok().and_then(|d| core::str::from_utf8(&d).ok()?.trim().parse().ok()).unwrap_or(0);
    MINUTES.store(if CHOICES.contains(&text) { text } else { 0 }, Ordering::Relaxed);
}

pub fn minutes() -> u64 {
    MINUTES.load(Ordering::Relaxed)
}

// ตัวเลือกถัดไป (ปุ่มใน Settings กดวนไปเรื่อย ๆ)
pub fn next() {
    let i = CHOICES.iter().position(|&m| m == minutes()).unwrap_or(0);
    let m = CHOICES[(i + 1) % CHOICES.len()];
    MINUTES.store(m, Ordering::Relaxed);
    let path = crate::fs::join(&crate::users::home(), FILE);
    let _ = crate::fs::FS.lock().write(&path, alloc::format!("{}\n", m).as_bytes(), false);
}

// ไม่มีใครแตะมาตั้งแต่ last (เวลาเป็น tick): ถึงเวลาล็อกหรือยัง
pub fn due(last: u64) -> bool {
    minutes() > 0 && crate::pic::ticks().saturating_sub(last) >= minutes() * 60 * crate::pic::TIMER_HZ
}
