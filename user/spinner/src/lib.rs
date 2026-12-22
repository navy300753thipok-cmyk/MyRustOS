// loop — วนไม่รู้จบโดยไม่เรียก system call เลย: ทดสอบว่า timer interrupt ยังแย่ง CPU คืนได้ (preemptive)
// และ Ctrl+C ปิดโปรแกรมที่ไม่ยอมคุยกับเคอร์เนลได้ (หน้าจอต้องยังลื่น)
#![no_std]
use rt::println;

#[no_mangle]
fn main() -> i32 {
    println!("Spinning forever in ring 3 (Ctrl+C stops me)...");
    let mut n: u64 = 0;
    loop {
        n = n.wrapping_add(1);
        core::hint::black_box(n); // กันคอมไพเลอร์ตัดลูปทิ้ง
    }
}
