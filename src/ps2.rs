// ps2.rs — คุยกับชิปควบคุม PS/2 ที่ต่อทั้งคีย์บอร์ดและเมาส์
//
// แนวคิด OS:
// - ชิปตัวเดียวมีสองช่อง: ช่องแรก = คีย์บอร์ด, ช่องที่สอง (เรียกว่า "aux") = เมาส์
// - ทั้งสองอุปกรณ์ส่งข้อมูลออกมาทางพอร์ต 0x60 เหมือนกัน ต้องดูบิต 5 ของสถานะ (0x64) ถึงจะรู้ว่ามาจากไหน
// - พอร์ต 0x64 ใช้สองทาง: อ่าน = สถานะ, เขียน = สั่งงานตัวชิป
//   บิตสถานะที่ใช้: บิต 0 = มีข้อมูลรอให้อ่าน, บิต 1 = ชิปยังไม่ว่างรับข้อมูลที่เราจะเขียน
// - เมาส์เริ่มต้นมาแบบ "ปิด" อยู่ OS ต้องสั่งเปิดช่อง aux แล้วสั่งเมาส์ให้เริ่มส่งข้อมูลเอง
// - หลังเปิด interrupt: ชิปส่ง IRQ 1 (คีย์บอร์ด) / IRQ 12 (เมาส์) ทุกครั้งที่มีไบต์ใหม่
//   handler อ่านไบต์ใส่ "คิว" ไว้ แล้ว main loop มาหยิบไปใช้ทีหลัง
//   handler ต้องสั้นและเร็ว เพราะระหว่างนั้น interrupt อื่นเข้าไม่ได้

use crate::port::{inb, outb};
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};

const DATA_PORT: u16 = 0x60;
const STATUS_PORT: u16 = 0x64; // อ่าน = สถานะ
const COMMAND_PORT: u16 = 0x64; // เขียน = คำสั่งถึงตัวชิป

const OUTPUT_FULL: u8 = 1 << 0; // มีข้อมูลรอให้อ่าน
const INPUT_FULL: u8 = 1 << 1; // ชิปยังไม่ว่างรับข้อมูล
const FROM_MOUSE: u8 = 1 << 5; // ข้อมูลที่รออยู่มาจากเมาส์

// รอได้ไม่เกินเท่านี้รอบ กันเคอร์เนลค้างตลอดไปถ้าเครื่องไม่มีเมาส์ PS/2
const TIMEOUT: u32 = 100_000; // _ ในตัวเลขช่วยให้อ่านง่าย ไม่มีผลกับค่า

// enum = type ที่เป็นได้ "อย่างใดอย่างหนึ่ง" ในหลายแบบ แต่ละแบบพกข้อมูลของตัวเองได้
// Data::Keyboard(0x1E) = ไบต์จากคีย์บอร์ด, Data::Mouse(0x08) = ไบต์จากเมาส์
pub enum Data {
    Keyboard(u8),
    Mouse(u8),
}

// ---------- คิวแบบวงแหวน (ring buffer) ----------
// array ขนาดคงที่ + ตัวชี้สองตัว: HEAD = ช่องที่จะเขียนถัดไป (interrupt เขียน), TAIL = ช่องที่จะอ่านถัดไป (main loop อ่าน)
// ถึงท้าย array ก็วนกลับไปต้น (% QUEUE_SIZE) คนเขียนกับคนอ่านแตะตัวชี้คนละตัว จึงไม่ต้องใช้ lock
// (ถ้าใช้ SpinLock แล้ว interrupt มาตอน main loop ถือ lock อยู่ handler จะรอตลอดไป = deadlock)
// แต่ละช่องเก็บ u16: 8 บิตล่าง = ไบต์ข้อมูล, บิต 8 = มาจากเมาส์
const QUEUE_SIZE: usize = 512;
// [const { ... }; N] = สร้าง array N ช่อง โดยแต่ละช่องสร้างจากนิพจน์ const นี้ (AtomicU16 ก๊อปไม่ได้ จึงเขียน [x; N] ธรรมดาไม่ได้)
static QUEUE: [AtomicU16; QUEUE_SIZE] = [const { AtomicU16::new(0) }; QUEUE_SIZE];
static HEAD: AtomicUsize = AtomicUsize::new(0);
static TAIL: AtomicUsize = AtomicUsize::new(0);
static IRQ_MODE: AtomicBool = AtomicBool::new(false);

// เรียกจาก interrupt handler: อ่านทุกไบต์ที่รออยู่ใส่คิว
pub fn handle_irq() {
    loop {
        let status = inb(STATUS_PORT);
        if status & OUTPUT_FULL == 0 {
            break;
        }
        let byte = inb(DATA_PORT) as u16;
        let entry = if status & FROM_MOUSE != 0 { byte | 0x100 } else { byte };
        let head = HEAD.load(Ordering::Relaxed);
        let next = (head + 1) % QUEUE_SIZE;
        if next == TAIL.load(Ordering::Acquire) {
            continue; // คิวเต็ม: ทิ้งไบต์นี้ (ไม่ควรเกิด ถ้า main loop ไม่ค้าง)
        }
        QUEUE[head].store(entry, Ordering::Relaxed);
        // Release = ให้ค่าที่เพิ่งเขียนลงช่องนั้น "มองเห็น" ก่อนที่ HEAD ใหม่จะมองเห็น
        HEAD.store(next, Ordering::Release);
    }
}

// มีข้อมูลค้างในคิวไหม (ใช้ตัดสินว่าจะให้ CPU หลับได้หรือยัง)
pub fn has_data() -> bool {
    HEAD.load(Ordering::Acquire) != TAIL.load(Ordering::Relaxed)
}

// เปิดสัญญาณ IRQ ของชิป PS/2 (บิต 0 = คีย์บอร์ด, บิต 1 = เมาส์ ใน configuration byte)
// เรียกตอน interrupt ของ CPU ยังปิดอยู่ จึงยังอ่านคำตอบแบบ polling ได้
// หลังจากนี้ poll() จะอ่านจากคิวแทนการถามชิปตรง ๆ
pub fn enable_irqs(mouse: bool) {
    flush();
    write_command(0x20);
    if let Some(config) = read_data() {
        let mut config = config | 1; // เปิด IRQ คีย์บอร์ด
        if mouse {
            config |= 1 << 1; // เปิด IRQ เมาส์
        }
        write_command(0x60);
        write_data(config);
    }
    flush();
    IRQ_MODE.store(true, Ordering::Release);
}

// หยิบข้อมูลหนึ่งชิ้นแบบไม่รอ: มีก็คืนให้ ไม่มีก็คืน None ทันที
pub fn poll() -> Option<Data> {
    if IRQ_MODE.load(Ordering::Acquire) {
        let tail = TAIL.load(Ordering::Relaxed);
        if tail == HEAD.load(Ordering::Acquire) {
            return None;
        }
        let entry = QUEUE[tail].load(Ordering::Relaxed);
        TAIL.store((tail + 1) % QUEUE_SIZE, Ordering::Release);
        let byte = entry as u8;
        return Some(if entry & 0x100 != 0 { Data::Mouse(byte) } else { Data::Keyboard(byte) });
    }

    // ก่อนเปิด interrupt: ถามชิปตรง ๆ (polling)
    let status = inb(STATUS_PORT);
    if status & OUTPUT_FULL == 0 {
        return None;
    }
    let byte = inb(DATA_PORT);
    if status & FROM_MOUSE != 0 {
        Some(Data::Mouse(byte))
    } else {
        Some(Data::Keyboard(byte))
    }
}

// เปิดเมาส์ คืน true ถ้าเมาส์ตอบรับ
pub fn init_mouse() -> bool {
    if inb(STATUS_PORT) == 0xFF {
        return false; // ไม่มีชิป PS/2 เลย (เครื่องใหม่ที่บูต UEFI) ใช้ USB แทน
    }
    // 1) เปิดช่อง aux (ช่องเมาส์) ของชิป
    write_command(0xA8);

    // 2) อ่าน "configuration byte" ของชิป แก้บิต แล้วเขียนกลับ
    //    บิต 5 = 1 คือปิดสัญญาณนาฬิกาของเมาส์ ต้องทำให้เป็น 0
    //    บิต 1 = เปิด interrupt ของเมาส์ (IRQ 12) ปล่อยเป็น 0 ไว้ก่อน แล้วค่อยเปิดใน enable_irqs()
    flush();
    write_command(0x20); // คำสั่ง "ขออ่าน configuration byte"
    let config = match read_data() {
        Some(value) => value,
        None => return false,
    };
    write_command(0x60); // คำสั่ง "จะเขียน configuration byte"
    write_data((config & !(1 << 5)) & !(1 << 1)); // !x = กลับบิตทุกบิต ใช้คู่กับ & เพื่อล้างบิต

    // 3) สั่งเมาส์: 0xF6 = กลับไปค่าเริ่มต้น, 0xF4 = เริ่มส่งข้อมูลการขยับ
    //    เมาส์ต้องตอบ 0xFA (ACK = "รับทราบ") ทุกคำสั่ง
    if !send_to_mouse(0xF6) {
        return false;
    }
    enable_wheel();
    send_to_mouse(0xF4)
}

// ล้อเมาส์ (โหมด IntelliMouse ของ Microsoft): เมาส์ PS/2 เริ่มต้นส่ง packet 3 ไบต์ไม่มีข้อมูลล้อ
// "เคาะรหัสลับ" = ตั้ง sample rate (0xF3) เป็น 200, 100, 80 ตามลำดับ แล้วถามรหัสเมาส์ (0xF2)
// ถ้าตอบ 3 = เมาส์มีล้อ และจะส่ง packet 4 ไบต์ (ไบต์ที่ 4 = ล้อหมุนไปเท่าไร)
// เมาส์ไม่มีล้อจะตอบ 0 และยังส่ง 3 ไบต์เหมือนเดิม ใช้ต่อได้ปกติ
fn enable_wheel() {
    for rate in [200, 100, 80] {
        if !(send_to_mouse(0xF3) && send_to_mouse(rate)) {
            return;
        }
    }
    if send_to_mouse(0xF2) {
        let id = read_data();
        crate::mouse::set_wheel(id == Some(3));
    }
    send_to_mouse(0xF3); // sample rate กลับเป็น 100 ครั้ง/วินาที (ค่าปกติ)
    send_to_mouse(100);
}

// ส่งไบต์ถึงเมาส์: ต้องสั่งชิปด้วย 0xD4 ก่อน ไม่งั้นไบต์จะไปที่คีย์บอร์ดแทน
fn send_to_mouse(byte: u8) -> bool {
    write_command(0xD4);
    write_data(byte);
    read_data() == Some(0xFA)
}

fn write_command(command: u8) {
    wait_input_empty();
    outb(COMMAND_PORT, command);
}

fn write_data(byte: u8) {
    wait_input_empty();
    outb(DATA_PORT, byte);
}

// รอให้ชิปว่างรับข้อมูล (บิต 1 เป็น 0)
fn wait_input_empty() {
    for _ in 0..TIMEOUT {
        if inb(STATUS_PORT) & INPUT_FULL == 0 {
            return;
        }
        core::hint::spin_loop();
    }
}

// รอจนมีข้อมูลแล้วอ่าน ถ้ารอนานเกินไปคืน None
fn read_data() -> Option<u8> {
    for _ in 0..TIMEOUT {
        if inb(STATUS_PORT) & OUTPUT_FULL != 0 {
            return Some(inb(DATA_PORT));
        }
        core::hint::spin_loop();
    }
    None
}

// ทิ้งข้อมูลเก่าที่ค้างอยู่ (เช่นแป้นที่กดระหว่างบูต) จะได้ไม่ปนกับคำตอบของชิป
fn flush() {
    // จำกัดรอบ: เครื่องที่ไม่มีชิป PS/2 (บูต UEFI) อ่านพอร์ตได้ 0xFF ตลอด = "มีข้อมูล" ไม่รู้จบ
    for _ in 0..256 {
        if inb(STATUS_PORT) & OUTPUT_FULL == 0 {
            return;
        }
        inb(DATA_PORT);
    }
}
