// count — นับ 1 ถึง 10 ทีละครึ่งวินาที (โปรแกรมหลับได้ เครื่องทำงานอื่นต่อ: preemptive multitasking)
#![no_std]
use rt::println;

#[no_mangle]
fn main() -> i32 {
    let start = rt::uptime_ms();
    for i in 1..=10 {
        println!("count {} (at {} ms)", i, rt::uptime_ms() - start);
        rt::sleep(500);
    }
    0
}
