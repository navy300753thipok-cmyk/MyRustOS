// random.rs — ตัวสร้างเลขสุ่มที่ "เดาไม่ได้" (ใช้ทำกุญแจเข้ารหัสของ HTTPS และเลขลำดับของ TCP)
//
// แนวคิด OS:
// - เลขสุ่มธรรมดา (เช่น xorshift ในเกมงู) ถ้ารู้ค่าเริ่มต้นก็คำนวณตัวถัดไปได้หมด ใช้ทำกุญแจลับไม่ได้
// - OS จริง (Linux /dev/urandom, Windows BCryptGenRandom) เก็บ "ความไม่แน่นอน" (entropy) จากหลายแหล่ง
//   แล้วผสมด้วยฟังก์ชันแฮช ได้เลขที่คนนอกเดาไม่ได้
// - แหล่งของเรา: คำสั่ง RDRAND ของ CPU (ถ้ามี), เวลาที่วัดละเอียดระดับรอบสัญญาณนาฬิกา CPU (rdtsc)
//   ซึ่งแกว่งไม่แน่นอนเล็กน้อยทุกครั้ง, นาฬิกา RTC, จำนวน timer tick
// - ผสมด้วย SHA-256: ใส่อะไรเข้าไปก็ได้ผล 32 ไบต์ที่ดูสุ่ม และย้อนกลับหาค่าที่ใส่ไม่ได้
//   ทุกครั้งที่ขอเลข เราเปลี่ยน "กุญแจภายใน" ใหม่ด้วย ใครแอบเห็นเลขที่ออกไปแล้วก็ย้อนหาเลขเก่าไม่ได้

use crate::spin::SpinLock;
use core::arch::asm;
use core::arch::x86_64::{__cpuid, _rdtsc};
use sha2::{Digest, Sha256};

struct Pool {
    key: [u8; 32],
    counter: u64,
}

static POOL: SpinLock<Option<Pool>> = SpinLock::new(None);

// CPU มีคำสั่ง RDRAND ไหม (cpuid ใบที่ 1 รีจิสเตอร์ ecx บิต 30)
fn has_rdrand() -> bool {
    let info = __cpuid(1);
    info.ecx & (1 << 30) != 0
}

// RDRAND ให้เลขสุ่มจากวงจรในชิป (บางครั้งไม่พร้อม carry flag = 0 ต้องลองใหม่)
fn rdrand() -> Option<u64> {
    for _ in 0..10 {
        let value: u64;
        let ok: u8;
        unsafe { asm!("rdrand {}", "setc {}", out(reg) value, out(reg_byte) ok, options(nomem, nostack)) };
        if ok == 1 {
            return Some(value);
        }
    }
    None
}

// เก็บ entropy ตอนเริ่ม: วัดเวลาที่ใช้ทำงานเล็ก ๆ ซ้ำ ๆ แบบละเอียด ความต่างแต่ละรอบคาดเดาไม่ได้
fn gather() -> [u8; 32] {
    let mut hash = Sha256::new();
    if has_rdrand() {
        for _ in 0..16 {
            if let Some(v) = rdrand() {
                hash.update(v.to_le_bytes());
            }
        }
    }
    let now = crate::rtc::now();
    hash.update([now.second, now.minute, now.hour, now.day, now.month]);
    hash.update(crate::pic::ticks().to_le_bytes());
    let mut last = unsafe { _rdtsc() };
    for i in 0..4096u32 {
        // อ่านพอร์ต 0x80 (พอร์ตว่างสำหรับหน่วงเวลา) ใช้เวลาไม่เท่ากันทุกครั้ง
        let _ = crate::port::inb(0x80);
        let now = unsafe { _rdtsc() };
        hash.update((now.wrapping_sub(last) as u32 ^ i).to_le_bytes());
        last = now;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&hash.finalize());
    key
}

// เติมเลขสุ่มลงใน dest ให้เต็ม
pub fn fill(dest: &mut [u8]) {
    let mut guard = POOL.lock();
    if guard.is_none() {
        *guard = Some(Pool { key: gather(), counter: 0 });
    }
    let pool = guard.as_mut().unwrap();
    let stir = unsafe { _rdtsc() }; // ผสมเวลาปัจจุบันเข้าไปทุกครั้งด้วย
    // chunks_mut(32) = แบ่ง dest เป็นท่อนละ 32 ไบต์ (ท่อนสุดท้ายอาจสั้นกว่า)
    for chunk in dest.chunks_mut(32) {
        let mut hash = Sha256::new();
        hash.update(pool.key);
        hash.update(pool.counter.to_le_bytes());
        hash.update(stir.to_le_bytes());
        hash.update(b"out");
        pool.counter += 1;
        let block = hash.finalize();
        chunk.copy_from_slice(&block[..chunk.len()]);
    }
    // เปลี่ยนกุญแจภายใน (ใครได้เลขที่ออกไปแล้วก็ย้อนหากุญแจเดิมไม่ได้)
    let mut hash = Sha256::new();
    hash.update(pool.key);
    hash.update(b"next");
    pool.key.copy_from_slice(&hash.finalize());
}

pub fn u32() -> u32 {
    let mut bytes = [0u8; 4];
    fill(&mut bytes);
    u32::from_le_bytes(bytes)
}

// ช่องทางที่ไลบรารี getrandom (ที่ rustls ใช้) เรียกหาเลขสุ่ม: เราประกาศฟังก์ชันชื่อนี้ไว้ ตัวลิงก์ต่อให้เอง
// extern "Rust" + #[no_mangle] = ฟังก์ชันชื่อตายตัวที่ crate อื่นเรียกข้ามมาได้
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), getrandom::Error> {
    // from_raw_parts_mut = สร้าง slice จาก pointer + ความยาว (unsafe เพราะ Rust เช็กไม่ได้ว่าถูก)
    let slice = unsafe { core::slice::from_raw_parts_mut(dest, len) };
    fill(slice);
    Ok(())
}
