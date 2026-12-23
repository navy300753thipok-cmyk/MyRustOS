// power.rs — ปิดเครื่องและเริ่มใหม่ โดยรอให้ไฟล์ลงดิสก์ครบก่อนเสมอ
//
// แนวคิด OS: ไฟล์อยู่ใน RAM ก่อน งาน disksync ค่อยบันทึกลงดิสก์ทีหลัง (จอจึงไม่ต้องรอดิสก์)
// ถ้าตัดไฟทันทีที่ผู้ใช้สั่ง ของที่เพิ่งเซฟอาจยังไม่ถึงดิสก์ ทุก OS จึงมีข้อความ "กำลังปิดเครื่อง..." ช่วงสั้น ๆ
// ทำในงานเบื้องหลัง: desktop ยังวาดข้อความนั้นได้ระหว่างรอ

use crate::port::{outb, outw};
use core::sync::atomic::{AtomicU8, Ordering};

const IDLE: u8 = 0;
const SAVING: u8 = 1;
const FAILED: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(IDLE);

pub fn restart() {
    ask(true);
}

pub fn off() {
    ask(false);
}

fn ask(again: bool) {
    if STATE.swap(SAVING, Ordering::Relaxed) == SAVING {
        return; // กดซ้ำระหว่างรอ
    }
    let work = move || {
        let saved = crate::fs::close(); // รอการบันทึกที่กำลังทำอยู่ บันทึกของที่ใหม่กว่านั้น แล้วจดว่าดิสก์ปิดเรียบร้อย
        serial_println!("power: files are {}, {}", if saved { "saved" } else { "NOT all saved" }, if again { "restarting" } else { "turning off" });
        if saved {
            crate::nvme::sleep();
        }
        if again {
            outb(0x64, 0xFE); // สั่งชิปคีย์บอร์ดให้ส่งสัญญาณรีเซ็ต CPU (วิธีดั้งเดิมของเครื่อง PC)
        } else {
            outw(0x604, 0x2000); // พอร์ตปิดเครื่องของ QEMU (เครื่องจริงต้องใช้ ACPI ซึ่งยังไม่มี)
        }
        crate::tasks::sleep(50);
        STATE.store(FAILED, Ordering::Relaxed); // ยังอยู่ตรงนี้ = สั่งแล้วไม่เกิดอะไร
        alloc::string::String::new()
    };
    match crate::tasks::spawn("power", false, work) {
        Some(task) => crate::tasks::release(task),
        None => STATE.store(FAILED, Ordering::Relaxed),
    }
}

// ข้อความที่ desktop ต้องแสดงตอนนี้
pub fn message() -> Option<&'static str> {
    match STATE.load(Ordering::Relaxed) {
        SAVING => Some("Saving your files, please wait..."),
        FAILED => {
            STATE.store(IDLE, Ordering::Relaxed);
            Some("Your files are saved. This PC can't turn itself off yet: use its power button")
        }
        _ => None,
    }
}
