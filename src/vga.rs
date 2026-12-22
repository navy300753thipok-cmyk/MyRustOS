// vga.rs — ตัวเขียนข้อความลงจอ VGA text mode ที่จำตำแหน่งได้ ขึ้นบรรทัดใหม่ได้ และเลื่อนจอได้
//
// แนวคิด: จอ 80x25 คือ array ของ "ช่อง" 2000 ช่อง เริ่มที่ address 0xb8000
// แต่ละช่องเป็นเลข 16 บิต (u16): 8 บิตล่าง = ตัวอักษร (ASCII), 8 บิตบน = สี
// การ "เลื่อนจอ" ก็แค่ก๊อปทุกแถวขึ้นไปหนึ่งแถว แล้วล้างแถวล่างสุดให้ว่าง

use crate::port::{inb, outb};
use crate::spin::SpinLock;
use core::fmt;
use core::fmt::Write;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

// pub = ให้ไฟล์อื่น (main.rs) มองเห็นและใช้ได้ ถ้าไม่ใส่ จะใช้ได้แค่ในไฟล์นี้
pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;

// ชี้ไปที่หน่วยความจำจอ คราวนี้มองเป็นช่องละ u16 จึงไม่ต้องคูณ 2 เองแบบเดิม
const BUFFER: *mut u16 = 0xb8000 as *mut u16;

// โหมดข้อความเปิดอยู่ไหม: ถ้าจอเป็นโหมดกราฟิก การเขียน 0xb8000 ไม่มีประโยชน์และอาจไปทับอะไรเข้า
// จึงปิดทิ้งทั้งหมด (put/get/เคอร์เซอร์ กลายเป็นไม่ทำอะไร) ข้อความยังออก serial ได้ตามปกติ
static TEXT_MODE: AtomicBool = AtomicBool::new(true);

pub fn disable_text_mode() {
    TEXT_MODE.store(false, Ordering::Relaxed);
}

fn text_mode() -> bool {
    TEXT_MODE.load(Ordering::Relaxed)
}

// สีเริ่มต้น: เทาบนดำ
pub const DEFAULT_COLOR: u8 = 0x07;

// ---------- Writer ตัวกลางของทั้งเคอร์เนล ----------
// static = ตัวแปรที่มีอยู่ตัวเดียวตลอดอายุโปรแกรม ใช้ได้จากทุกไฟล์
// ห่อด้วย SpinLock เพื่อให้เขียนจอได้ทีละคน
pub static WRITER: SpinLock<Writer> = SpinLock::new(Writer::new(DEFAULT_COLOR));

// macro_rules! = สร้าง macro ของเราเอง (macro คือโค้ดที่ "เขียนโค้ดให้" ตอนคอมไพล์)
// $($arg:tt)* = รับอะไรก็ได้กี่ชิ้นก็ได้ แล้วส่งต่อไปให้ format_args! จัดรูปแบบ
// $crate = ชื่อโปรเจกต์ของเรา ใช้แทนเพื่อให้ macro หาฟังก์ชันเจอไม่ว่าจะถูกเรียกจากไฟล์ไหน
macro_rules! print {
    ($($arg:tt)*) => ($crate::vga::_print(format_args!($($arg)*)));
}

// println!() เปล่า ๆ = ขึ้นบรรทัดใหม่, println!("...", x) = พิมพ์แล้วขึ้นบรรทัดใหม่
macro_rules! println {
    () => (print!("\n"));
    ($($arg:tt)*) => (print!("{}\n", format_args!($($arg)*)));
}

// ฟังก์ชันที่ macro เรียก ล็อก WRITER แล้วเขียน
// guard ที่ได้จาก lock() หมดอายุตอนจบบรรทัด = ปลดล็อกทันที
pub fn _print(args: fmt::Arguments) {
    WRITER.lock().write_fmt(args).unwrap();
}

// เปลี่ยนสีตัวอักษรของ WRITER สำหรับข้อความถัด ๆ ไป
pub fn set_color(color: u8) {
    WRITER.lock().set_color(color);
}

// struct = กล่องที่รวมข้อมูลหลายอย่างไว้ด้วยกัน
// Writer จำว่าเคอร์เซอร์อยู่แถวไหน คอลัมน์ไหน และกำลังใช้สีอะไร
// top = แถวบนสุดที่ Writer ใช้ได้ แถวที่อยู่เหนือ top จะไม่ถูกล้างหรือเลื่อน (ไว้ทำแถบสถานะ)
pub struct Writer {
    row: usize,
    col: usize,
    color: u8,
    top: usize,
}

// impl = ที่เขียน "เมธอด" (ฟังก์ชันของ struct)
// &mut self = ยืม Writer มาแบบแก้ไขได้ เพราะเมธอดพวกนี้ต้องขยับเคอร์เซอร์
impl Writer {
    // const fn = ฟังก์ชันที่คำนวณได้ตั้งแต่ตอนคอมไพล์ (ตอนนี้ยังไม่จำเป็น แต่ขั้นหน้าจะได้ใช้)
    pub const fn new(color: u8) -> Writer {
        Writer { row: 0, col: 0, color, top: 0 }
    }

    // จองแถวด้านบนไว้ไม่ให้ Writer ใช้ เช่น set_top(1) = แถว 0 เป็นของแถบสถานะ
    pub fn set_top(&mut self, top: usize) {
        self.top = top;
    }

    pub fn set_color(&mut self, color: u8) {
        self.color = color;
    }

    // ล้างพื้นที่ของ Writer (ตั้งแต่แถว top ลงไป) แล้วพาเคอร์เซอร์กลับไปมุมซ้ายบนของพื้นที่
    pub fn clear(&mut self) {
        for row in self.top..HEIGHT {
            self.clear_row(row);
        }
        self.row = self.top;
        self.col = 0;
        enable_cursor();
        self.update_cursor();
    }

    // เขียนตัวอักษรทีละตัว
    fn put_char(&mut self, c: char) {
        // match = เลือกทางตามค่า คล้าย switch แต่ Rust บังคับให้ครอบคลุมทุกกรณี
        match c {
            '\n' => self.new_line(),
            // Backspace: ถอยกลับหนึ่งช่องแล้วลบตัวอักษรตรงนั้น
            // (ถ้าอยู่ต้นบรรทัดแล้วจะไม่ถอยขึ้นบรรทัดบน เพื่อให้ง่ายไว้ก่อน)
            '\u{8}' => {
                if self.col > 0 {
                    self.col -= 1;
                    put(self.row, self.col, cell(b' ', self.color));
                }
            }
            // Tab: เติมช่องว่างจนถึงคอลัมน์ที่หาร 8 ลงตัว
            '\t' => {
                self.put_char(' ');
                while self.col % 8 != 0 && self.col < WIDTH {
                    self.put_char(' ');
                }
            }
            c => {
                // เต็มบรรทัดแล้ว ให้ตัดขึ้นบรรทัดใหม่เอง (word wrap แบบง่ายที่สุด)
                if self.col >= WIDTH {
                    self.new_line();
                }
                put(self.row, self.col, cell(to_vga_byte(c), self.color));
                self.col += 1;
            }
        }
    }

    fn new_line(&mut self) {
        self.col = 0;
        if self.row + 1 < HEIGHT {
            self.row += 1; // ยังไม่ถึงแถวล่างสุด แค่ลงไปแถวถัดไป
        } else {
            self.scroll_up(); // ถึงแถวล่างสุดแล้ว เลื่อนจอขึ้น แล้วอยู่แถวล่างสุดต่อ
        }
    }

    // เลื่อนทุกแถวขึ้นหนึ่งแถว: แถว top+1 ไปแทนแถว top, แถว top+2 ไปแทนแถว top+1, ...
    // แถว top เดิมจึงหายไป แล้วล้างแถวล่างสุดให้ว่างไว้เขียนต่อ (แถวเหนือ top ไม่ถูกแตะ)
    fn scroll_up(&mut self) {
        for row in self.top + 1..HEIGHT {
            for col in 0..WIDTH {
                put(row - 1, col, get(row, col));
            }
        }
        self.clear_row(HEIGHT - 1);
    }

    fn clear_row(&mut self, row: usize) {
        for col in 0..WIDTH {
            put(row, col, cell(b' ', self.color));
        }
    }

    // ย้ายเคอร์เซอร์กะพริบ (ขีดล่างที่การ์ดจอวาดให้เอง) ไปไว้ตรงตำแหน่งที่จะเขียนตัวถัดไป
    // การ์ดจอรับคำสั่งแบบ "เลือกรีจิสเตอร์ที่พอร์ต 0x3D4 แล้วใส่ค่าที่พอร์ต 0x3D5"
    // ตำแหน่งเคอร์เซอร์เป็นเลขช่อง 0 ถึง 1999 แบ่งเก็บสองรีจิสเตอร์: 0x0F = 8 บิตล่าง, 0x0E = 8 บิตบน
    fn update_cursor(&self) {
        if !text_mode() {
            return;
        }
        let col = if self.col < WIDTH { self.col } else { WIDTH - 1 };
        let pos = (self.row * WIDTH + col) as u16;
        outb(0x3D4, 0x0F);
        outb(0x3D5, (pos & 0xFF) as u8);
        outb(0x3D4, 0x0E);
        outb(0x3D5, (pos >> 8) as u8);
    }
}

// เปิดเคอร์เซอร์กะพริบ (GRUB อาจปิดไว้) และตั้งให้เป็นขีดล่างที่แถวพิกเซล 14-15 ของช่อง
// รีจิสเตอร์ 0x0A = แถวเริ่มของเคอร์เซอร์ (บิต 5 = 1 คือปิดเคอร์เซอร์) และ 0x0B = แถวสุดท้าย
fn enable_cursor() {
    if !text_mode() {
        return;
    }
    outb(0x3D4, 0x0A);
    outb(0x3D5, (inb(0x3D5) & 0xC0) | 14);
    outb(0x3D4, 0x0B);
    outb(0x3D5, (inb(0x3D5) & 0xE0) | 15);
}

// เขียนข้อความลงแถวเดียวแบบไม่ขึ้นบรรทัด ไม่เลื่อนจอ ไม่ย้ายเคอร์เซอร์กะพริบ ใช้ทำแถบสถานะ
// ใช้แบบนี้: let mut bar = LineWriter::new(0, สี); write!(bar, ...); bar.finish();
pub struct LineWriter {
    row: usize,
    col: usize,
    color: u8,
}

impl LineWriter {
    pub const fn new(row: usize, color: u8) -> LineWriter {
        LineWriter { row, col: 0, color }
    }

    // เติมช่องว่างจนสุดแถว ลบข้อความเก่าที่ยาวกว่าออก
    pub fn finish(&mut self) {
        while self.col < WIDTH {
            put(self.row, self.col, cell(b' ', self.color));
            self.col += 1;
        }
    }
}

impl fmt::Write for LineWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if self.col < WIDTH {
                put(self.row, self.col, cell(to_vga_byte(c), self.color));
                self.col += 1;
            } // เกินสุดแถวก็ตัดทิ้ง
        }
        Ok(())
    }
}

// กลับสีของช่องหนึ่งช่อง (ใช้ทำตัวชี้เมาส์)
// ^ = XOR ระดับบิต: XOR กับ 0x77 สองครั้งจะได้ค่าเดิมกลับมา จึงใช้ทั้งแสดงและซ่อนได้
// 0x77 แตะแค่ 3 บิตล่างของสีพื้นหลังและสีตัวอักษร ไม่แตะบิต 7 (ตัวกะพริบ) และบิต 3 (ความสว่าง)
pub fn invert(row: usize, col: usize) {
    let value = get(row, col);
    put(row, col, value ^ 0x7700);
}

// VGA แสดงได้แค่ ASCII ตัวที่พิมพ์ได้ (0x20 ถึง 0x7e)
// ตัวอื่น เช่น ภาษาไทย ให้แสดงเป็น ■ (รหัส 0xfe) แทน
fn to_vga_byte(c: char) -> u8 {
    if (' '..='~').contains(&c) { c as u8 } else { 0xfe }
}

// รวมตัวอักษรกับสีเป็นช่องเดียว 16 บิต: สีอยู่ 8 บิตบน (<< 8 คือเลื่อนบิตไปทางซ้าย 8 ตำแหน่ง)
// | คือ OR ระดับบิต เอาสองส่วนมาประกบกัน
fn cell(byte: u8, color: u8) -> u16 {
    (color as u16) << 8 | byte as u16
}

// write_volatile / read_volatile = บอกคอมไพเลอร์ว่า "ห้ามตัดทิ้งหรือสลับลำดับนะ"
// เพราะหน่วยความจำจอไม่ใช่หน่วยความจำธรรมดา เขียนแล้วการ์ดจอเอาไปแสดงทันที
// ถ้าไม่ใช้ volatile คอมไพเลอร์อาจคิดว่า "เขียนแล้วไม่มีใครอ่าน" แล้วตัดทิ้งไปเลย
fn put(row: usize, col: usize, value: u16) {
    if !text_mode() {
        return;
    }
    unsafe { ptr::write_volatile(BUFFER.add(row * WIDTH + col), value) }
}

fn get(row: usize, col: usize) -> u16 {
    if !text_mode() {
        return 0;
    }
    unsafe { ptr::read_volatile(BUFFER.add(row * WIDTH + col)) }
}

// ทำให้ Writer รองรับ trait fmt::Write ของ Rust
// trait = "สัญญา" ว่า type นี้ทำอะไรได้บ้าง พอเราเขียน write_str ตามสัญญาแล้ว
// จะได้ใช้ write!/writeln! พร้อมจัดรูปแบบตัวเลข เช่น writeln!(w, "x = {}", 42) ฟรี ๆ
impl fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // .chars() = ไล่ทีละตัวอักษร (ภาษาไทยหนึ่งตัวกินหลายไบต์ จึงไม่ใช้ .bytes())
        for c in s.chars() {
            self.put_char(c);
        }
        self.update_cursor(); // ย้ายเคอร์เซอร์ครั้งเดียวตอนจบ ไม่ต้องย้ายทุกตัวอักษร
        Ok(()) // เขียนลงจอไม่มีทางล้มเหลว จึงตอบ Ok เสมอ
    }
}
