// mem.rs — ฟังก์ชันพื้นฐานจัดการหน่วยความจำ: memcpy, memmove, memset, memcmp, bcmp
//
// ทำไมต้องเขียนเอง:
// - คอมไพเลอร์ Rust (LLVM) แปลงงานอย่าง "ก๊อป array ก้อนใหญ่" หรือ "ใส่ 0 ทั้งก้อน" เป็นการเรียกฟังก์ชันชื่อเหล่านี้
// - ปกติฟังก์ชันพวกนี้มาจากไลบรารี C ของระบบปฏิบัติการ (libc) แต่ OS ของเราไม่มี libc เราคือ OS เอง
// - ห้ามเขียนเป็นลูป Rust ธรรมดา เพราะคอมไพเลอร์อาจ "ฉลาด" แปลงลูปนั้นกลับเป็นการเรียก memcpy อีก (เรียกตัวเองไม่รู้จบ)
//   จึงใช้คำสั่ง CPU ตรง ๆ: rep movsb = ก๊อปทีละไบต์ rcx ครั้ง จาก [rsi] ไป [rdi], rep stosb = เขียนค่า al ลง [rdi] rcx ครั้ง
//
// #[no_mangle] = ให้ชื่อฟังก์ชันในไฟล์ object เป็น "memcpy" ตรง ๆ ตัวลิงก์จะได้หาเจอ
// unsafe extern "C" fn = ฟังก์ชันที่ใช้รูปแบบการเรียกของภาษา C และผู้เรียกต้องรับรองว่า pointer ถูกต้อง

use core::arch::asm;
use core::ffi::c_void; // c_void = "ไม่ระบุชนิด" แบบ void* ของภาษา C (ชนิดตามมาตรฐานของฟังก์ชันพวกนี้)

#[no_mangle]
pub unsafe extern "C" fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    // inout("rcx") n => _ = ใส่ n ใน rcx ก่อนรัน ค่าหลังรันไม่สนใจ (rep ใช้ rcx นับถอยหลัง)
    asm!("rep movsb", inout("rcx") n => _, inout("rdi") dest => _, inout("rsi") src => _, options(nostack, preserves_flags));
    dest
}

// เหมือน memcpy แต่ต้นทางกับปลายทางซ้อนทับกันได้
#[no_mangle]
pub unsafe extern "C" fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (dest_bytes, src_bytes) = (dest as *mut u8, src as *const u8);
    if (dest as usize) <= (src as usize) || (dest as usize) >= (src as usize + n) {
        // ปลายทางอยู่ก่อนต้นทาง หรือไม่ซ้อนกันเลย: ก๊อปจากหน้าไปหลังได้ปลอดภัย
        memcpy(dest, src, n)
    } else {
        // ปลายทางซ้อนอยู่หลังต้นทาง: ต้องก๊อปจากท้ายย้อนมาหน้า ไม่งั้นจะเขียนทับข้อมูลที่ยังไม่ได้ก๊อป
        // std = ตั้ง direction flag ให้ rep movsb เดินถอยหลัง, cld = ตั้งกลับเป็นเดินหน้า (ค่าปกติที่ทุกคนคาดหวัง)
        asm!(
            "std",
            "rep movsb",
            "cld",
            inout("rcx") n => _,
            inout("rdi") dest_bytes.wrapping_add(n).wrapping_sub(1) => _,
            inout("rsi") src_bytes.wrapping_add(n).wrapping_sub(1) => _,
            options(nostack)
        );
        dest
    }
}

#[no_mangle]
pub unsafe extern "C" fn memset(dest: *mut c_void, value: i32, n: usize) -> *mut c_void {
    asm!("rep stosb", inout("rcx") n => _, inout("rdi") dest => _, in("al") value as u8, options(nostack, preserves_flags));
    dest
}

// เปรียบเทียบสองก้อน: 0 = เท่ากัน, ติดลบ/บวก = ก้อนแรกน้อยกว่า/มากกว่า
#[no_mangle]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a as *const u8, b as *const u8);
    let mut i = 0;
    while i < n {
        let (x, y) = (*a.add(i), *b.add(i));
        if x != y {
            return x as i32 - y as i32;
        }
        i += 1;
    }
    0
}

// แบบที่สนแค่ว่าเท่ากันหรือไม่ (คอมไพเลอร์ใช้ตอนเทียบ &str ด้วย ==)
#[no_mangle]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    memcmp(a, b, n)
}
