// avx.rs — เปิดรีจิสเตอร์กว้าง 256 บิต (ymm) ของ CPU: คำสั่ง AVX/AVX2 คำนวณทีละ 32 ไบต์ เท่ากับสองเท่าของ SSE2
//
// แนวคิด OS:
// - CPU ปิด AVX ไว้จนกว่า OS จะบอกว่า "ฉันเก็บรีจิสเตอร์ชุดนี้ให้ทุกงานตอนสลับงานได้" (CR4.OSXSAVE + XCR0)
//   เพราะถ้า OS เก็บแค่ xmm (ครึ่งล่าง) แบบเดิม งานอื่นจะเขียนทับครึ่งบนโดยไม่มีใครรู้ ข้อมูลเพี้ยนเงียบ ๆ
// - fxsave เก็บได้ 512 ไบต์ ไม่รู้จัก ymm จึงเปลี่ยนเป็น xsave: 512 เดิม + หัว 64 + ครึ่งบนของ ymm 256 = 832 ไบต์
//   หัวบอกว่าส่วนไหนมีข้อมูลจริง ตอน xrstor บิตที่สงวนไว้ในหัวต้องเป็นศูนย์ ไม่งั้นเกิด exception
// - CPU ที่ไม่มี AVX (หรือ QEMU แบบ TCG) ใช้ fxsave เหมือนเดิมทุกอย่าง
//
// กฎ: โค้ดเคอร์เนลทั่วไปคอมไพล์แบบไม่ใช้ AVX ใช้ได้เฉพาะในฟังก์ชัน #[target_feature] ที่เรียกหลังเช็ก avx2() แล้ว

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};
use core::sync::atomic::{AtomicBool, Ordering};

pub const AREA: usize = 832; // ขนาดที่เก็บต่อหนึ่งงาน
pub const STATE: u32 = 7; // x87 + SSE + AVX

// stub ใน interrupts.rs และ return_to_user อ่านตัวนี้ (1 = xsave, 0 = fxsave)
#[no_mangle]
static mut use_xsave: u8 = 0;
static AVX2: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    unsafe { (&raw const use_xsave).read_volatile() != 0 }
}

// ใช้ฟังก์ชัน AVX2 ได้ไหม
#[inline]
pub fn avx() -> bool {
    on()
}

// ชื่อผู้ผลิต, ชื่อรุ่น และความสามารถของ CPU (ให้ /proc/cpuinfo)
pub fn vendor() -> alloc::string::String {
    let v = __cpuid(0);
    let bytes: alloc::vec::Vec<u8> = [v.ebx, v.edx, v.ecx].iter().flat_map(|r| r.to_le_bytes()).collect();
    alloc::string::String::from_utf8_lossy(&bytes).into_owned()
}

pub fn brand() -> alloc::string::String {
    if __cpuid(0x8000_0000).eax < 0x8000_0004 {
        return "x86_64".into();
    }
    let bytes: alloc::vec::Vec<u8> = (0x8000_0002u32..=0x8000_0004).flat_map(|n| { let r = __cpuid(n); [r.eax, r.ebx, r.ecx, r.edx] }).flat_map(|r| r.to_le_bytes()).filter(|&b| b != 0).collect();
    alloc::string::String::from(alloc::string::String::from_utf8_lossy(&bytes).trim())
}

pub fn features() -> [(&'static str, bool); 12] {
    let (one, seven) = (__cpuid(1), if __cpuid(0).eax >= 7 { __cpuid_count(7, 0).ebx } else { 0 });
    let more = __cpuid(0x8000_0001).ecx;
    let c = |bit: u32| one.ecx >> bit & 1 != 0;
    [("pni", c(0)), ("pclmulqdq", c(1)), ("ssse3", c(9)), ("cx16", c(13)), ("sse4_1", c(19)), ("sse4_2", c(20)), ("movbe", c(22)), ("popcnt", c(23)), ("aes", c(25)), ("rdrand", c(30)), ("bmi1", seven >> 3 & 1 != 0), ("lahf_lm", more & 1 != 0)]
}

pub fn avx2() -> bool {
    AVX2.load(Ordering::Relaxed)
}

// ทุกคอร์เรียกก่อนเปิดรับ interrupt (คอร์แรกตัดสิน คอร์อื่นทำตาม)
#[allow(static_mut_refs)]
pub fn init_cpu(first: bool) {
    unsafe {
        if first {
            let info = __cpuid(1);
            let has = |bit: u32| info.ecx >> bit & 1 == 1;
            // 26 = xsave, 28 = AVX และขนาดที่ CPU จะเขียนต้องเท่าที่เราจองไว้ (ที่ของ ymm = ไบต์ 576)
            if !has(26) || !has(28) || __cpuid(0).eax < 0xD {
                return;
            }
            let high = __cpuid_count(0xD, 2);
            if __cpuid_count(0xD, 0).eax & STATE != STATE || (high.eax, high.ebx) != (256, 576) {
                return;
            }
        } else if !on() {
            return;
        }
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        cr4 |= 1 << 18; // OSXSAVE
        asm!("mov cr4, {}", in(reg) cr4, options(nostack, preserves_flags));
        asm!("xsetbv", in("ecx") 0, in("eax") STATE, in("edx") 0, options(nostack, preserves_flags));
        if first {
            let extended = __cpuid_count(7, 0);
            AVX2.store(extended.ebx & 1 << 5 != 0 && read_xcr0() & 6 == 6, Ordering::Relaxed);
            (&raw mut use_xsave).write_volatile(1); // ตั้งแต่ตรงนี้ทุก interrupt ใช้ xsave
        }
    }
}

// ก่อนส่งเครื่องให้เคอร์เนลรุ่นอื่น (takeover.rs): รุ่นที่ยังไม่รู้จัก xsave ต้องไม่บอกโปรแกรมว่าใช้ AVX ได้
// เรียกตอนปิด interrupt แล้วเท่านั้น
pub fn off() {
    unsafe {
        (&raw mut use_xsave).write_volatile(0);
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        asm!("mov cr4, {}", in(reg) cr4 & !(1 << 18), options(nostack, preserves_flags));
    }
}

#[target_feature(enable = "xsave")]
unsafe fn read_xcr0() -> u64 {
    _xgetbv(0)
}

// รีจิสเตอร์ของงานใหม่: x87 แบบที่ C คาดไว้ (0x37F), MXCSR มาตรฐาน, ที่เหลือเป็นศูนย์
pub const fn clean() -> [u8; AREA] {
    let mut fx = [0; AREA];
    (fx[0], fx[1]) = (0x7F, 0x03);
    (fx[24], fx[25]) = (0x80, 0x1F);
    fx
}

// ข้อมูลที่โปรแกรมแก้ได้ (signal frame): ทำให้ xrstor รับได้เสมอ
pub fn sanitize(fx: &mut [u8; AREA]) {
    (fx[26], fx[27]) = (0, 0); // บิตบนของ MXCSR ต้องเป็นศูนย์
    fx[512..576].fill(0);
    fx[512] = STATE as u8;
}
