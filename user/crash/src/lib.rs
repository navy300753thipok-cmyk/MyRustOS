// crash — ลองแตะหน่วยความจำของเคอร์เนล (ที่อยู่ 16 MiB ที่เคอร์เนลอยู่) ต้องโดนปิดทิ้ง แต่ OS ไม่เป็นไร
#![no_std]
use rt::println;

#[no_mangle]
fn main() -> i32 {
    println!("Trying to overwrite the kernel at 0x1000000 ...");
    unsafe { core::ptr::write_volatile(0x100_0000 as *mut u64, 0xDEAD) };
    println!("If you see this, memory protection is broken!");
    1
}
