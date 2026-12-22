// jobs.rs — งานตัวอย่างที่สั่งจาก Terminal ให้ทำเบื้องหลัง (ดู tasks.rs)
//
// ทุกงานเช็ก tasks::should_stop() เป็นระยะ แล้วจบเองเมื่อถูกสั่งหยุด (kill)
// เหตุผล: ถ้าตัดงานทิ้งกลางคัน มันอาจถือกุญแจ (เช่น heap) ค้างไว้ ทั้งระบบจะรอกุญแจนั้นตลอดไป
// Linux ก็เปิดให้โปรแกรมจัดการสัญญาณหยุดเองได้แบบนี้ (SIGTERM) ต่างกันที่ Linux ตัดทิ้งได้จริงเพราะแยกหน่วยความจำ

use crate::tasks;
use alloc::format;
use alloc::string::String;

// นับจำนวนเฉพาะไม่เกิน limit แบบตรงไปตรงมา (หารทดลอง) ตั้งใจให้ช้า จะได้เห็นว่ากิน CPU
pub fn primes(limit: u64) -> String {
    let mut count = 0u64;
    let mut n = 2u64;
    while n <= limit {
        if is_prime(n) {
            count += 1;
        }
        if n % 2000 == 0 {
            if tasks::should_stop() {
                return format!("stopped at {} ({} primes so far)", n, count);
            }
            tasks::set_progress((n * 100 / limit) as u8);
        }
        n += 1;
    }
    tasks::set_progress(100);
    format!("{} primes up to {}", count, limit)
}

fn is_prime(n: u64) -> bool {
    if n < 2 {
        return false;
    }
    let mut d = 2;
    while d * d <= n {
        if n % d == 0 {
            return false;
        }
        d += 1;
    }
    true
}

// หลับ seconds วินาที (ไม่กิน CPU เลย: scheduler ไม่เลือกงานที่หลับอยู่)
pub fn sleep(seconds: u64) -> String {
    let total = seconds * crate::pic::TIMER_HZ;
    let start = crate::pic::ticks();
    loop {
        let elapsed = crate::pic::ticks() - start;
        if elapsed >= total {
            break;
        }
        if tasks::should_stop() {
            return format!("woke up early after {} s", elapsed / crate::pic::TIMER_HZ);
        }
        tasks::set_progress((elapsed * 100 / total.max(1)) as u8);
        tasks::sleep((total - elapsed).min(10)); // หลับทีละ 0.1 วินาที จะได้อัปเดตความคืบหน้า
    }
    tasks::set_progress(100);
    format!("slept {} s", seconds)
}

// วนไม่หยุดจนกว่าจะถูกสั่งหยุด: ใช้ดูว่า preemptive ได้ผล (เครื่องไม่ค้างแม้มีงานไม่ยอมคืน CPU)
pub fn spin() -> String {
    let mut loops: u64 = 0;
    loop {
        loops += 1;
        // black_box = บอกคอมไพเลอร์ว่าห้ามตัดลูปนี้ทิ้ง (มันจะเห็นว่าไม่มีประโยชน์แล้วลบออก)
        core::hint::black_box(loops);
        if loops % 1_000_000 == 0 && tasks::should_stop() {
            return format!("spun {} million times", loops / 1_000_000);
        }
    }
}

// ตั้งใจพัง: อ่าน address ที่ไม่มีจริง → page fault ในงานเบื้องหลัง
// ระบบต้องปิดแค่งานนี้ ไม่ล่มทั้งเครื่อง
pub fn crash() -> String {
    let address = 0xDEAD_BEEF_000 as *const u8;
    let value = unsafe { core::ptr::read_volatile(address) };
    format!("read {} (should not get here)", value)
}

// ตั้งใจ panic (เช่นเลขล้น) ในงานเบื้องหลัง
pub fn panic_job() -> String {
    let big = core::hint::black_box(u64::MAX);
    let sum = big.checked_add(1).expect("number overflow in a background job");
    format!("{}", sum)
}
