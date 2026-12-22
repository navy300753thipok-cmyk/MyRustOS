// port.rs — คุยกับฮาร์ดแวร์ผ่าน "I/O port"
//
// แนวคิด: นอกจากหน่วยความจำแล้ว CPU x86 ยังมีช่องทางแยกอีกชุดเรียกว่า I/O port (หมายเลข 0 ถึง 65535)
// อุปกรณ์แต่ละตัวจองหมายเลขไว้ เช่น serial = 0x3F8, คีย์บอร์ด = 0x60/0x64, การ์ดจอ = 0x3D4/0x3D5
// ใช้คำสั่ง assembly สองตัว: out = ส่งค่าออกไปที่พอร์ต, in = อ่านค่าจากพอร์ต

use core::arch::asm;

// ส่งค่า 1 ไบต์ (u8) ออกไปที่พอร์ตหมายเลข port (u16)
pub fn outb(port: u16, value: u8) {
    // in("dx") port = ใส่ค่า port ลงรีจิสเตอร์ dx ก่อนรันคำสั่ง
    // options(...) = บอกคอมไพเลอร์ว่าคำสั่งนี้ไม่แตะหน่วยความจำและ stack ช่วยให้ปรับโค้ดได้ดีขึ้น
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) }
}

// ส่งค่า 2 ไบต์ (u16) ออกไปที่พอร์ต
pub fn outw(port: u16, value: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags)) }
}

// อ่านค่า 1 ไบต์จากพอร์ต
pub fn inb(port: u16) -> u8 {
    let value: u8;
    // out("al") value = หลังรันเสร็จ ให้เอาค่าในรีจิสเตอร์ al มาใส่ตัวแปร value
    unsafe { asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags)) }
    value // บรรทัดสุดท้ายที่ไม่มี ; คือค่าที่ฟังก์ชันคืนกลับ
}

// อ่านค่า 2 ไบต์ (u16) จากพอร์ต (ดิสก์ส่งข้อมูลมาทีละ 2 ไบต์)
pub fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe { asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack, preserves_flags)) }
    value
}

// อ่าน/เขียนหลายคำติดกันด้วยคำสั่งเดียว (rep insw / rep outsw): CPU วนให้เอง
// ใน QEMU เร็วกว่าวนเองมาก เพราะทุกคำสั่ง I/O ต้องออกจาก CPU จริงไปหา QEMU หนึ่งรอบ
pub fn read_words(port: u16, buffer: &mut [u8]) {
    unsafe {
        asm!("rep insw", in("dx") port, inout("rdi") buffer.as_mut_ptr() => _, inout("rcx") buffer.len() / 2 => _, options(nostack, preserves_flags))
    }
}

pub fn write_words(port: u16, buffer: &[u8]) {
    unsafe {
        asm!("rep outsw", in("dx") port, inout("rsi") buffer.as_ptr() => _, inout("rcx") buffer.len() / 2 => _, options(nostack, preserves_flags, readonly))
    }
}

pub fn outl(port: u16, value: u32) {
    // SAFETY: เหมือน outb แต่ส่งทีละ 4 ไบต์
    unsafe {
        core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack, preserves_flags));
    }
}
