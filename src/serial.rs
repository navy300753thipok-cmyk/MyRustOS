// serial.rs — ส่งข้อความออกพอร์ตอนุกรม (COM1 ที่พอร์ต 0x3F8)
//
// ใช้ส่งข้อความออกไปให้เครื่องมือทดสอบอ่าน (QEMU -serial stdio) หรือดู log ตอนจอพัง
// ใช้ได้จากทุกที่ด้วย serial_print! / serial_println! แบบเดียวกับ print! / println!

use crate::port::outb;
use core::fmt;
use core::fmt::Write;

const COM1: u16 = 0x3F8;

macro_rules! serial_print {
    ($($arg:tt)*) => ($crate::serial::_print(format_args!($($arg)*)));
}

macro_rules! serial_println {
    () => (serial_print!("\n"));
    ($($arg:tt)*) => (serial_print!("{}\n", format_args!($($arg)*)));
}

// struct ที่ไม่มีข้อมูลข้างในเลย มีไว้ให้ใช้ระบบจัดรูปแบบข้อความ (fmt::Write) ของ Rust
struct SerialWriter;

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            outb(COM1, byte);
        }
        Ok(())
    }
}

pub fn _print(args: fmt::Arguments) {
    // serial ไม่มีสถานะต้องจำ (ไม่มีแถว ไม่มีคอลัมน์) จึงยังไม่ต้องล็อก
    // แต่ถ้าสองที่ส่งพร้อมกัน ตัวอักษรอาจสลับกันได้ ค่อยเพิ่มกุญแจตอนทำ interrupt ถ้าจำเป็น
    let _ = SerialWriter.write_fmt(args);
}
