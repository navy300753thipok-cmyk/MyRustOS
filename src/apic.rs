// apic.rs — Local APIC: ตัวรับสัญญาณ interrupt ประจำแต่ละคอร์
//
// แนวคิด OS:
// - PIC (pic.rs) เป็นชิปเก่าที่รู้จัก CPU ตัวเดียว ทุกคอร์จึงมี "Local APIC" ของตัวเองเพิ่ม ใช้ทำสามอย่าง:
//   1) ส่งสัญญาณหาคอร์อื่น (IPI = inter-processor interrupt): ปลุกตอนเปิดเครื่อง, บอกว่ามีงานใหม่
//   2) timer ประจำคอร์: คอร์อื่นไม่ได้รับสัญญาณจาก PIT จึงต้องมีตัวจับเวลาของตัวเองไว้สลับงาน
//   3) บอกว่าจัดการ interrupt เสร็จแล้ว (EOI)
// - คีย์บอร์ด เมาส์ และนาฬิกาหลักยังมาทาง PIC เข้าคอร์แรกเหมือนเดิม (โหมดที่สเปกเรียกว่า "virtual wire")
//   ถ้าปลุกคอร์อื่นไม่สำเร็จ ระบบจึงยังทำงานได้เหมือนมีคอร์เดียว
// - คุยกับ APIC ได้สองแบบ: เขียนหน่วยความจำที่ 0xFEE00000 (xAPIC) หรือผ่าน MSR (x2APIC ถ้า firmware เปิดไว้)

use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const TIMER_VECTOR: u64 = 49;
pub const KICK_VECTOR: u64 = 50; // "มีงานใหม่ ตื่นมาเลือกงาน"
pub const HALT_VECTOR: u64 = 51; // "ระบบ panic หยุดเดี๋ยวนี้"
pub const FLUSH_VECTOR: u64 = 52; // "ตารางหน้าเปลี่ยน ลืมที่จำไว้" (tasks::flush_everywhere)
pub const SPURIOUS_VECTOR: u64 = 63; // สัญญาณหลอก (CPU บางรุ่นบังคับให้ 4 บิตล่างเป็น 1)

const ID: u32 = 0x20;
const TASK_PRIORITY: u32 = 0x80;
const END_OF_INTERRUPT: u32 = 0xB0;
const SPURIOUS: u32 = 0xF0;
const COMMAND_LOW: u32 = 0x300;
const COMMAND_HIGH: u32 = 0x310;
const TIMER: u32 = 0x320;
const LINT0: u32 = 0x350;
const LINT1: u32 = 0x360;
const TIMER_START: u32 = 0x380;
const TIMER_NOW: u32 = 0x390;
const TIMER_DIVIDE: u32 = 0x3E0;
const MASKED: u32 = 1 << 16;

static BASE: AtomicU64 = AtomicU64::new(0); // 0 = ยังไม่เปิดใช้
static X2: AtomicBool = AtomicBool::new(false);
static TICKS_PER_SLICE: AtomicU32 = AtomicU32::new(0); // ค่านับของ timer ต่อ 1/100 วินาที

pub fn read_msr(register: u32) -> u64 {
    let (low, high): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags)) };
    (high as u64) << 32 | low as u64
}

pub fn write_msr(register: u32, value: u64) {
    unsafe { asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nostack, preserves_flags)) };
}

fn read(register: u32) -> u32 {
    if X2.load(Ordering::Relaxed) {
        read_msr(0x800 + (register >> 4)) as u32
    } else {
        // volatile = ห้ามคอมไพเลอร์ตัด/รวมการอ่านเขียนนี้ (ปลายทางเป็นอุปกรณ์ ไม่ใช่ RAM)
        unsafe { ((BASE.load(Ordering::Relaxed) + register as u64) as *const u32).read_volatile() }
    }
}

fn write(register: u32, value: u32) {
    if X2.load(Ordering::Relaxed) {
        write_msr(0x800 + (register >> 4), value as u64);
    } else {
        unsafe { ((BASE.load(Ordering::Relaxed) + register as u64) as *mut u32).write_volatile(value) };
    }
}

// หาว่ามี APIC ไหมและคุยแบบไหน (เรียกครั้งเดียวบนคอร์แรก) คืน false = ใช้ไม่ได้
pub fn detect() -> bool {
    let features = core::arch::x86_64::__cpuid(1);
    if features.edx & (1 << 9) == 0 {
        return false;
    }
    let base = read_msr(0x1B);
    if base & (1 << 11) == 0 || base & 0x000F_FFFF_FFFF_F000 >= 1 << 32 {
        return false; // firmware ปิดไว้ หรืออยู่นอกช่วงที่ map
    }
    X2.store(base & (1 << 10) != 0, Ordering::Relaxed);
    BASE.store(base & 0x000F_FFFF_FFFF_F000, Ordering::Relaxed);
    true
}

pub fn ready() -> bool {
    BASE.load(Ordering::Relaxed) != 0
}

pub fn id() -> u32 {
    if X2.load(Ordering::Relaxed) { read(ID) } else { read(ID) >> 24 }
}

// เปิด APIC ของคอร์ที่เรียก
pub fn enable(first_core: bool) {
    // คอร์อื่นตื่นมาในโหมด xAPIC ถ้าคอร์แรกใช้ x2APIC ต้องเปิดให้ตรงกัน
    if X2.load(Ordering::Relaxed) {
        write_msr(0x1B, read_msr(0x1B) | 1 << 10 | 1 << 11);
    }
    write(TASK_PRIORITY, 0); // รับทุกสัญญาณ
    write(TIMER, MASKED);
    // LINT0 ของคอร์แรก = สายจาก PIC (ExtINT) คอร์อื่นปิดไว้ ไม่งั้นรับคีย์บอร์ดซ้ำ, LINT1 = NMI (ฮาร์ดแวร์เสีย)
    write(LINT0, if first_core { 0x700 } else { MASKED });
    write(LINT1, 0x400);
    write(SPURIOUS, 1 << 8 | SPURIOUS_VECTOR as u32); // บิต 8 = เปิด
}

pub fn end_of_interrupt() {
    write(END_OF_INTERRUPT, 0);
}

// วัดว่า timer ของ APIC เดินเร็วแค่ไหน เทียบกับ PIT (แต่ละเครื่องไม่เท่ากัน) ใช้เวลา ~110 ms
pub fn measure_timer() -> u32 {
    // รอให้ขึ้น tick ใหม่พอดี จะได้จับเวลาตรงขอบ คืนหมายเลข tick นั้น
    let edge = |at_least: u64| {
        let before = crate::pic::ticks();
        loop {
            let now = crate::pic::ticks();
            if now > before && now >= at_least {
                return now;
            }
            core::hint::spin_loop();
        }
    };
    write(TIMER_DIVIDE, 0b0011); // หาร 16
    let start = edge(0);
    write(TIMER_START, u32::MAX);
    let end = edge(start + 10);
    let counted = u32::MAX - read(TIMER_NOW);
    write(TIMER_START, 0);
    // หารด้วยจำนวน tick ที่ผ่านไปจริง (ระหว่างวัดอาจถูกสลับไปทำงานอื่นจนเกิน 10)
    let per_slice = counted / (end - start) as u32;
    TICKS_PER_SLICE.store(per_slice, Ordering::Relaxed);
    per_slice
}

// ให้ timer ของคอร์นี้ขัดจังหวะ 100 ครั้งต่อวินาที
pub fn start_timer() {
    write(TIMER_DIVIDE, 0b0011);
    write(TIMER, 1 << 17 | TIMER_VECTOR as u32); // บิต 17 = วนซ้ำเอง
    write(TIMER_START, TICKS_PER_SLICE.load(Ordering::Relaxed));
}

// บิต 16 = ปิดเสียง
pub fn stop_timer() {
    write(TIMER, 1 << 16);
}

// ส่งคำสั่งถึงคอร์อื่น ต้องเรียกตอนปิด interrupt (แบบ xAPIC เขียนสองครั้ง ห้ามมีใครแทรก)
fn command(target: u32, low: u32) {
    if X2.load(Ordering::Relaxed) {
        // wrmsr ของ x2APIC ไม่รอการเขียนหน่วยความจำก่อนหน้า: mfence ให้คอร์ปลายทางเห็นข้อมูลก่อนได้สัญญาณ
        unsafe { asm!("mfence", options(nostack, preserves_flags)) };
        write_msr(0x830, (target as u64) << 32 | low as u64);
        return;
    }
    wait_sent();
    write(COMMAND_HIGH, target << 24);
    write(COMMAND_LOW, low);
}

fn wait_sent() {
    // บิต 12 = อันก่อนยังส่งไม่เสร็จ (มีเพดาน กันค้างถ้าฮาร์ดแวร์แปลก)
    for _ in 0..1_000_000 {
        if read(COMMAND_LOW) & (1 << 12) == 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

fn without_interrupts(f: impl FnOnce()) {
    let flags: u64;
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    f();
    if flags & (1 << 9) != 0 {
        unsafe { asm!("sti", options(nomem, nostack)) };
    }
}

pub fn kick(target: u32) {
    without_interrupts(|| command(target, 1 << 14 | KICK_VECTOR as u32));
}

pub fn send_flush(target: u32) {
    without_interrupts(|| command(target, 1 << 14 | FLUSH_VECTOR as u32));
}

// INIT = รีเซ็ตคอร์ปลายทางให้รอคำสั่งเริ่ม
pub fn send_init(target: u32) {
    without_interrupts(|| command(target, 0x0000_4500));
}

// STARTUP = เริ่มทำงานที่ address page * 4096 ในโหมด 16 บิต (page ต้องต่ำกว่า 1 MiB)
pub fn send_startup(target: u32, page: u8) {
    without_interrupts(|| command(target, 0x0000_4600 | page as u32));
}

// panic: หยุดทุกคอร์อื่น (3 << 18 = "ทุกคอร์ยกเว้นตัวเอง")
pub fn halt_others() {
    if ready() {
        without_interrupts(|| command(0, 3 << 18 | 1 << 14 | HALT_VECTOR as u32));
    }
}
