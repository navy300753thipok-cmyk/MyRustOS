// hello — โปรแกรมผู้ใช้ตัวแรก: ทักทาย บอก pid อ่านไฟล์ แล้วถามชื่อ
#![no_std]
use rt::{print, println};

#[no_mangle]
fn main() -> i32 {
    println!("Hello from user mode! I am process {}.", rt::getpid());
    println!("I run in ring 3 with my own page table. The kernel does my I/O.");
    let mut buffer = [0u8; 256];
    if let Some(n) = rt::read_file("todo.txt", &mut buffer) {
        let text = core::str::from_utf8(&buffer[..n]).unwrap_or("?");
        println!("todo.txt says: {}", text.lines().next().unwrap_or(""));
    }
    print!("What is your name? ");
    let mut name = [0u8; 32];
    let mut len = 0;
    loop {
        let mut key = [0u8; 4];
        let n = rt::read(&mut key);
        if n == 0 {
            rt::sleep(20);
            continue;
        }
        let c = key[0];
        if c == b'\n' {
            break;
        }
        if c == 8 {
            if len > 0 {
                len -= 1;
                print!("\u{8}");
            }
            continue;
        }
        if len < name.len() && c >= b' ' {
            name[len] = c;
            len += 1;
            print!("{}", c as char);
        }
    }
    let name = core::str::from_utf8(&name[..len]).unwrap_or("friend");
    println!();
    println!("Nice to meet you, {}!", name);
    let _ = rt::write_file("hello.txt", name.as_bytes());
    println!("(saved your name to hello.txt)");
    0
}
