// display.rs — ความละเอียดของจอ
//
// แนวคิด:
// - ปกติโหมดจอถูกตั้งครั้งเดียวตอนบูตโดย GRUB หรือ UEFI (เราขอ 1920x1080) หลังจากนั้นเปลี่ยนได้ต้องมีไดรเวอร์การ์ดจอ
//   ซึ่งการ์ดจอจริงแต่ละรุ่นสั่งงานไม่เหมือนกัน
// - การ์ดจอจำลองของ QEMU ("Bochs VBE") ง่ายมาก: เขียนความกว้าง/สูงลงรีจิสเตอร์ผ่านพอร์ตสองตัวก็เปลี่ยนทันที
//   เราจึงให้เลือกใน Settings > Display ได้เมื่อเจอการ์ดนี้ เครื่องอื่นใช้ขนาดที่ได้ตอนบูต

use crate::port::{inw, outw};
use crate::spin::SpinLock;
use core::sync::atomic::{AtomicBool, Ordering};

pub const RECOMMENDED: (usize, usize) = (1920, 1080);
pub const MODES: [(usize, usize); 6] = [RECOMMENDED, (1600, 900), (1440, 900), (1280, 1024), (1280, 720), (1024, 768)];

const INDEX: u16 = 0x1CE;
const VALUE: u16 = 0x1CF;

static CURRENT: SpinLock<(usize, usize)> = SpinLock::new((0, 0));
static REQUEST: SpinLock<Option<(usize, usize)>> = SpinLock::new(None);
static CHANGEABLE: AtomicBool = AtomicBool::new(false);

fn read(register: u16) -> u16 {
    outw(INDEX, register);
    inw(VALUE)
}

fn write(register: u16, value: u16) {
    outw(INDEX, register);
    outw(VALUE, value);
}

pub fn init(width: usize, height: usize) {
    *CURRENT.lock() = (width, height);
    // ต้องเป็นการ์ดของ QEMU/Bochs จริงและตอบหมายเลขรุ่นถูก ไม่งั้นห้ามเขียนพอร์ตพวกนี้
    let found = crate::pci::find(0x1234, 0x1111).is_some() && read(0) & 0xFFF0 == 0xB0C0;
    CHANGEABLE.store(found, Ordering::Relaxed);
    serial_println!("display: {} x {}, {}", width, height, if found { "can change while running" } else { "fixed until restart" });
}

pub fn can_change() -> bool {
    CHANGEABLE.load(Ordering::Relaxed)
}

pub fn current() -> (usize, usize) {
    *CURRENT.lock()
}

// ขอเปลี่ยน (ทำจริงใน take_request ระหว่างวาดสองเฟรม)
fn request(mode: (usize, usize)) {
    if can_change() && MODES.contains(&mode) && mode != current() {
        *REQUEST.lock() = Some(mode);
    }
}

// ผู้ใช้เลือกในหน้า Settings: เปลี่ยนและจำไว้
pub fn choose(width: usize, height: usize) {
    request((width, height));
    let path = crate::fs::join(&crate::users::home(), "display.cfg");
    let _ = crate::fs::FS.lock().write(&path, alloc::format!("{}x{}\n", width, height).as_bytes(), false);
}

// ตอนล็อกอิน: ใช้ขนาดที่คนนี้เลือกไว้ ไม่เคยเลือก = ขนาดแนะนำ
pub fn load() {
    let path = crate::fs::join(&crate::users::home(), "display.cfg");
    let text = crate::fs::FS.lock().read(&path).map(|d| alloc::string::String::from_utf8_lossy(&d).into_owned()).unwrap_or_default();
    let saved = text.trim().split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    request(saved.unwrap_or(RECOMMENDED));
}

// loop หลักเรียกก่อนวาด: เปลี่ยนโหมดของการ์ดจอแล้วคืนขนาดใหม่
pub fn take_request() -> Option<(usize, usize)> {
    let (width, height) = REQUEST.lock().take()?;
    write(4, 0); // ปิดจอก่อนเปลี่ยน
    write(1, width as u16);
    write(2, height as u16);
    write(3, 32);
    write(6, width as u16); // ความกว้างในหน่วยความจำ = ความกว้างจอ (ไม่มีช่องว่างท้ายแถว)
    write(8, 0);
    write(9, 0);
    write(4, 0x41); // เปิด + หน่วยความจำจอแบบต่อเนื่อง
    if (read(1) as usize, read(2) as usize, read(6) as usize) != (width, height, width) {
        // การ์ดไม่รับ (หน่วยความจำจอไม่พอ): กลับไปขนาดเดิม
        let (w, h) = current();
        serial_println!("display: {} x {} was refused", width, height);
        write(4, 0);
        write(1, w as u16);
        write(2, h as u16);
        write(3, 32);
        write(6, w as u16);
        write(4, 0x41);
        return Some((w, h));
    }
    *CURRENT.lock() = (width, height);
    Some((width, height))
}
