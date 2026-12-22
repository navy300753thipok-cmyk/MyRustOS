// rt — "runtime" เล็ก ๆ ของโปรแกรมผู้ใช้: system call + print! + จุดเริ่มโปรแกรม
//
// แนวคิด OS:
// - โปรแกรมผู้ใช้รันใน ring 3 (สิทธิ์ต่ำสุดของ CPU): สั่ง hlt/cli ไม่ได้, คุยกับอุปกรณ์ไม่ได้, แตะหน่วยความจำ
//   ของเคอร์เนลไม่ได้ (ทำแล้ว CPU โยน exception เคอร์เนลปิดโปรแกรมนั้นทิ้ง)
// - อยากได้อะไรต้อง "ขอ" เคอร์เนลด้วย system call: ใส่หมายเลขบริการใน rax พารามิเตอร์ใน rdi, rsi, rdx, r10
//   แล้วสั่ง int 0x80 CPU กระโดดเข้าเคอร์เนล (ring 0) เคอร์เนลทำให้แล้วใส่ผลใน rax กลับมา
//   (Linux ใช้หลักเดียวกัน หมายเลขบริการต่างกัน)
#![no_std]

pub const EXIT: u64 = 0;
pub const WRITE: u64 = 1;
pub const READ: u64 = 2;
pub const SLEEP: u64 = 3;
pub const GETPID: u64 = 4;
pub const UPTIME: u64 = 5;
pub const READ_FILE: u64 = 6;
pub const WRITE_FILE: u64 = 7;

// asm! = เขียนคำสั่งเครื่องตรง ๆ: inout("rax") = ใส่ค่าเข้าและรับผลกลับทาง rax
pub fn syscall(number: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let result: i64;
    unsafe {
        core::arch::asm!("int 0x80", inout("rax") number as i64 => result, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, options(nostack));
    }
    result
}

pub fn exit(code: i32) -> ! {
    syscall(EXIT, code as u64, 0, 0, 0);
    loop {}
}

pub fn write(text: &str) {
    syscall(WRITE, text.as_ptr() as u64, text.len() as u64, 0, 0);
}

// อ่านแป้นที่ผู้ใช้พิมพ์ (ไม่รอ: ไม่มีก็ได้ 0)
pub fn read(buffer: &mut [u8]) -> usize {
    syscall(READ, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, 0).max(0) as usize
}

pub fn sleep(ms: u64) {
    syscall(SLEEP, ms, 0, 0, 0);
}

pub fn getpid() -> u64 {
    syscall(GETPID, 0, 0, 0, 0) as u64
}

pub fn uptime_ms() -> u64 {
    syscall(UPTIME, 0, 0, 0, 0) as u64
}

// อ่านไฟล์ลง buffer คืนจำนวนไบต์ (None = ไม่มีไฟล์)
pub fn read_file(path: &str, buffer: &mut [u8]) -> Option<usize> {
    let n = syscall(READ_FILE, path.as_ptr() as u64, path.len() as u64, buffer.as_mut_ptr() as u64, buffer.len() as u64);
    if n < 0 { None } else { Some(n as usize) }
}

pub fn write_file(path: &str, data: &[u8]) -> bool {
    syscall(WRITE_FILE, path.as_ptr() as u64, path.len() as u64, data.as_ptr() as u64, data.len() as u64) == 0
}

// ให้ print!/println! ใช้ได้ (เขียนผ่าน core::fmt โดยไม่ต้องมี heap)
pub struct Out;

impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write(s);
        Ok(())
    }
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { { use core::fmt::Write; let _ = write!($crate::Out, $($arg)*); } };
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { { use core::fmt::Write; let _ = writeln!($crate::Out, $($arg)*); } };
}

// จุดเริ่มของทุกโปรแกรม: เคอร์เนลกระโดดมาที่นี่ (ENTRY ใน user.ld) แล้วเรียก main ของโปรแกรม
extern "Rust" {
    fn main() -> i32;
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let code = unsafe { main() };
    exit(code);
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("panic: {}", info.message());
    exit(101);
}

// ---------- ฟังก์ชันที่คอมไพเลอร์เรียกเอง (ไม่มี libc ให้) เหมือน src/mem.rs ของเคอร์เนล ----------

use core::arch::asm;
use core::ffi::c_void;

#[no_mangle]
pub unsafe extern "C" fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    asm!("rep movsb", inout("rcx") n => _, inout("rdi") dest => _, inout("rsi") src => _, options(nostack, preserves_flags));
    dest
}

#[no_mangle]
pub unsafe extern "C" fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    let (dest_bytes, src_bytes) = (dest as *mut u8, src as *const u8);
    if (dest as usize) <= (src as usize) || (dest as usize) >= (src as usize + n) {
        memcpy(dest, src, n)
    } else {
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

#[no_mangle]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    memcmp(a, b, n)
}

// core สำเร็จรูปอ้างถึงฟังก์ชันจัดการ unwind แต่เราใช้ panic = abort จึงไม่มีวันถูกเรียก
#[no_mangle]
pub extern "C" fn rust_eh_personality() {}

#[no_mangle]
pub extern "C" fn _Unwind_Resume() -> ! {
    loop {}
}
