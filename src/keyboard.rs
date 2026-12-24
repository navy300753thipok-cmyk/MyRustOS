// keyboard.rs — แปลง scancode จากคีย์บอร์ด PS/2 เป็นตัวอักษร
// (การอ่านไบต์จากชิปอยู่ใน ps2.rs ไฟล์นี้รับไบต์ที่แยกมาแล้วว่าเป็นของคีย์บอร์ด)
//
// แนวคิด OS:
// - คีย์บอร์ดไม่ได้ส่งตัวอักษรมา แต่ส่ง "scancode" = หมายเลขตำแหน่งแป้น
//   กดแป้น = ได้รหัส เช่น 0x1E (แป้น A), ปล่อยแป้น = ได้รหัสเดิมบวก 0x80 (0x9E)
//   การแปลงเป็นตัวอักษร และการจำว่ากด Shift อยู่หรือเปล่า เป็นหน้าที่ของ OS เอง
// - บางแป้น (ลูกศร, Home/End, Delete, Ctrl ขวา) ส่ง 0xE0 นำหน้าก่อน เรียกว่ารหัส "extended"
//   เช่น ลูกศรขึ้น = 0xE0 0x48 (ถ้าไม่มี 0xE0 นำ 0x48 คือแป้น 8 บนแป้นตัวเลข)

// สิ่งที่ได้จากการกดแป้นหนึ่งครั้ง: ตัวอักษร หรือแป้นพิเศษ
// #[derive(PartialEq)] = เอามาเทียบด้วย == ได้
use core::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Char(char), // ตัวอักษร รวม '\n' (Enter), '\u{8}' (Backspace), '\t' (Tab)
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Delete,
    PageUp,
    PageDown,
    Escape,
    Ctrl(char), // Ctrl + ตัวอักษร (เก็บเป็นตัวเล็ก) เช่น Ctrl+C = Ctrl('c')
    VolumeUp, // แป้นปรับเสียงบนคีย์บอร์ดแบบมัลติมีเดีย
    VolumeDown,
    VolumeMute,
    Media(u8),         // b'P' = เล่น/หยุด, b'N' = เพลงถัดไป, b'B' = เพลงก่อน
    F(u8),             // F1-F12
    PrintScreen(bool), // ถ่ายภาพหน้าจอ (true = กด Alt ด้วย: เฉพาะหน้าต่างที่ใช้อยู่)
    Lock,              // Windows + L
    LanguageChanged, // กด ` สลับภาษา (desktop วาดป้าย EN/TH ใหม่ แอปไม่ต้องทำอะไร)
    // แป้นของตัวจัดการหน้าต่าง (desktop รับเอง ไม่ส่งให้แอป)
    AltTab(bool),    // Alt+Tab (true = กด Shift ด้วย ถอยหลัง)
    AltReleased,     // ปล่อย Alt (จบการสลับหน้าต่าง)
    AltF4,           // ปิดหน้าต่าง
    Super,           // กดแล้วปล่อยแป้น Windows เปล่า ๆ = เปิด Start
    SuperArrow(u8),  // Windows + ลูกศร: b'L' b'R' b'U' b'D' = snap ซ้าย/ขวา, ขยาย, ย่อ
}

// ตารางแปลง scancode → ตัวอักษร (แป้นพิมพ์ภาษาอังกฤษแบบ US) ตำแหน่งที่ i คือ scancode i
// b"..." = ข้อความแบบไบต์ (u8) ไม่ใช่ str  \0 = แป้นที่ไม่ให้ตัวอักษร (Ctrl, Shift, Alt)
// \x08 = Backspace, \t = Tab, \n = Enter, \x1b = Esc
const NORMAL: &[u8; 58] =
    b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 58] =
    b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

// แป้นพิมพ์ภาษาไทยแบบเกษมณี (มาตรฐานที่ Windows ใช้): ตัวที่ i ของ THAI_FROM (ตัวที่แป้น US ให้)
// กลายเป็นตัวที่ i ของ THAI_TO เช่น แป้น d = ก, h = ้ (ไม้โท), Shift+f = โ
// สลับภาษาด้วยแป้น ` (grave ใต้ Esc) เหมือน Windows ในไทย หรือคลิก EN/TH บนแถบบน
const THAI_FROM: &str = "1234567890-=qwertyuiop[]\\asdfghjkl;'zxcvbnm,./~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:\"ZXCVBNM<>?";
const THAI_TO: &str = "ๅ/-ภถุึคตจขชๆไำพะัีรนยบลฃฟหกดเ้่าสวงผปแอิืทมใฝ%+๑๒๓๔ู฿๕๖๗๘๙๐\"ฎฑธํ๊ณฯญฐ,ฅฤฆฏโฌ็๋ษศซ.()ฉฮฺ์?ฒฬฦ";

static THAI_MODE: AtomicBool = AtomicBool::new(false);

// กด Shift/Ctrl ค้างอยู่ไหม (ให้เมาส์ใช้ด้วย: Shift+คลิก = เลือกช่วง, Ctrl+คลิก = เลือกเพิ่ม)
static SHIFT_HELD: AtomicBool = AtomicBool::new(false);
static CTRL_HELD: AtomicBool = AtomicBool::new(false);

static CAPS_ON: AtomicBool = AtomicBool::new(false);

pub fn caps_on() -> bool {
    CAPS_ON.load(Ordering::Relaxed)
}

// scancode ชุด 1 → รหัสแป้นของ Linux: แป้นทั่วไปเลขเดียวกันพอดี แป้น extended (0xE0) มีตารางของมัน
fn linux_code(code: u8, extended: bool) -> Option<u32> {
    if !extended {
        return (1..=0x58).contains(&code).then_some(code as u32);
    }
    Some(match code {
        0x1C => 96,  // Enter บนแป้นตัวเลข
        0x1D => 97,  // Ctrl ขวา
        0x35 => 98,  // / บนแป้นตัวเลข
        0x37 => 99,  // PrtSc
        0x38 => 100, // Alt ขวา
        0x47 => 102, // Home
        0x48 => 103, // ขึ้น
        0x49 => 104, // PageUp
        0x4B => 105, // ซ้าย
        0x4D => 106, // ขวา
        0x4F => 107, // End
        0x50 => 108, // ลง
        0x51 => 109, // PageDown
        0x52 => 110, // Insert
        0x53 => 111, // Delete
        0x5D => 127, // แป้นเมนู
        _ => return None, // Windows, เสียง, เล่นเพลง: เป็นของ desktop
    })
}

// ตัวอักษรของแป้น: [อังกฤษ, อังกฤษ+Shift, ไทย, ไทย+Shift] (linux_wayland.rs ทำผังแป้นให้โปรแกรม Linux จากตารางนี้)
pub fn letters(code: u8) -> Option<[char; 4]> {
    let (a, b) = (*NORMAL.get(code as usize)? as char, SHIFTED[code as usize] as char);
    if a < ' ' {
        return None;
    }
    Some([a, b, to_thai(a), to_thai(b)])
}

pub fn shift_held() -> bool {
    SHIFT_HELD.load(Ordering::Relaxed)
}

pub fn ctrl_held() -> bool {
    CTRL_HELD.load(Ordering::Relaxed)
}

pub fn thai_mode() -> bool {
    THAI_MODE.load(Ordering::Relaxed)
}

pub fn toggle_thai() {
    THAI_MODE.fetch_xor(true, Ordering::Relaxed); // fetch_xor(true) = กลับค่า true ↔ false
}

// แปลงตัวที่แป้น US ให้ เป็นตัวไทยตำแหน่งเดียวกัน (ไม่มีในตาราง = ใช้ตัวเดิม เช่นช่องว่าง)
fn to_thai(c: char) -> char {
    match THAI_FROM.chars().position(|f| f == c) {
        Some(i) => THAI_TO.chars().nth(i).unwrap_or(c),
        None => c,
    }
}

const GRAVE: u8 = 0x29; // แป้น ` ~

// scancode ของแป้นพิเศษที่ต้องจำสถานะไว้
const LEFT_SHIFT: u8 = 0x2A;
const RIGHT_SHIFT: u8 = 0x36;
const CAPS_LOCK: u8 = 0x3A;
const CONTROL: u8 = 0x1D; // Ctrl ซ้าย (Ctrl ขวา = 0xE0 0x1D)
const ALT: u8 = 0x38; // Alt ซ้าย (Alt ขวา = 0xE0 0x38)
const TAB: u8 = 0x0F;
const F4: u8 = 0x3E;
const SUPER_LEFT: u8 = 0x5B; // แป้น Windows (มาแบบ extended 0xE0 0x5B / 0x5C)
const SUPER_RIGHT: u8 = 0x5C;

pub struct Keyboard {
    shift: bool,     // ตอนนี้กด Shift ค้างอยู่ไหม
    caps_lock: bool, // Caps Lock เปิดอยู่ไหม
    ctrl: bool,      // กด Ctrl ค้างอยู่ไหม
    extended: bool,  // เพิ่งได้ 0xE0 มา แปลว่าไบต์ถัดไปเป็นรหัส extended
    alt: bool,       // กด Alt ค้างอยู่ไหม
    super_down: bool, // กดแป้น Windows ค้างอยู่ไหม
    raw: Option<(u32, bool)>, // แป้นดิบของรหัสล่าสุด (take_raw)
    super_used: bool, // ระหว่างกด Windows ค้าง ได้กดแป้นอื่นด้วย (ปล่อยแล้วไม่ต้องเปิด Start)
}

impl Keyboard {
    pub const fn new() -> Keyboard {
        Keyboard { shift: false, caps_lock: false, ctrl: false, extended: false, alt: false, super_down: false, raw: None, super_used: false }
    }

    // Alt กด/ปล่อย: ปล่อยแล้วแจ้ง desktop (ใช้จบ Alt+Tab)
    fn set_alt(&mut self, released: bool) -> Option<Key> {
        let was = self.alt;
        self.alt = !released;
        if was && released { Some(Key::AltReleased) } else { None }
    }

    // แป้นดิบของ scancode ที่เพิ่งส่งเข้ามา: (รหัสแบบ Linux evdev, กด/ปล่อย) โปรแกรม Linux แปลเป็นตัวอักษรเอง
    pub fn take_raw(&mut self) -> Option<(u32, bool)> {
        self.raw.take()
    }

    // แปลง scancode หนึ่งตัว
    // Option<Key> = อาจได้แป้น (Some(Key::Char('a'))) หรือไม่ได้อะไรเลย (None)
    // เช่น กด Shift หรือปล่อยแป้น จะคืน None เพราะไม่มีอะไรให้ทำ
    pub fn handle_scancode(&mut self, scancode: u8) -> Option<Key> {
        if scancode == 0xE0 {
            self.extended = true;
            return None;
        }

        let released = scancode & 0x80 != 0; // บิต 7 = 1 แปลว่าปล่อยแป้น
        let code = scancode & 0x7F; // ตัดบิต 7 ออก เหลือหมายเลขแป้น

        self.raw = linux_code(code, self.extended).map(|c| (c, !released));

        if self.extended {
            self.extended = false;
            if code == CONTROL {
                self.ctrl = !released; // Ctrl ขวา
                CTRL_HELD.store(self.ctrl, Ordering::Relaxed);
                return None;
            }
            if code == ALT {
                return self.set_alt(released); // Alt ขวา
            }
            if code == SUPER_LEFT || code == SUPER_RIGHT {
                if !released {
                    if !self.super_down {
                        self.super_used = false;
                    }
                    self.super_down = true;
                    return None;
                }
                self.super_down = false;
                return if self.super_used { None } else { Some(Key::Super) };
            }
            if released {
                return None;
            }
            if self.super_down {
                // Windows + ลูกศร = จัดหน้าต่าง (แบบ Windows)
                let dir = match code {
                    0x4B => b'L',
                    0x4D => b'R',
                    0x48 => b'U',
                    0x50 => b'D',
                    _ => 0,
                };
                if dir != 0 {
                    self.super_used = true;
                    return Some(Key::SuperArrow(dir));
                }
            }
            // match คืนค่าได้: แต่ละแขนให้ค่า Option<Key> ออกมา
            return match code {
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B => Some(Key::Left),
                0x4D => Some(Key::Right),
                0x47 => Some(Key::Home),
                0x4F => Some(Key::End),
                0x53 => Some(Key::Delete),
                0x49 => Some(Key::PageUp),
                0x51 => Some(Key::PageDown),
                0x30 => Some(Key::VolumeUp),
                0x2E => Some(Key::VolumeDown),
                0x20 => Some(Key::VolumeMute),
                0x22 => Some(Key::Media(b'P')),
                0x19 => Some(Key::Media(b'N')),
                0x10 => Some(Key::Media(b'B')),
                0x37 => Some(Key::PrintScreen(self.alt)),
                0x1C => Some(Key::Char('\n')), // Enter บนแป้นตัวเลข
                _ => None, // แป้นอื่น (เช่น Shift ปลอมที่ Print Screen ส่งมา) ไม่สนใจ
            };
        }

        match code {
            CONTROL => {
                self.ctrl = !released;
                CTRL_HELD.store(self.ctrl, Ordering::Relaxed);
                return None;
            }
            LEFT_SHIFT | RIGHT_SHIFT => {
                self.shift = !released; // กด = true, ปล่อย = false
                SHIFT_HELD.store(self.shift, Ordering::Relaxed);
                return None;
            }
            ALT => return self.set_alt(released),
            CAPS_LOCK => {
                if !released {
                    self.caps_lock = !self.caps_lock; // กดหนึ่งครั้ง = สลับเปิด/ปิด
                    CAPS_ON.store(self.caps_lock, Ordering::Relaxed);
                }
                return None;
            }
            _ => {} // _ = กรณีอื่นทั้งหมด ไม่ต้องทำอะไรตรงนี้
        }

        if released {
            return None;
        }

        if self.super_down {
            self.super_used = true; // Windows + แป้นอื่น: ปล่อยแล้วไม่เปิด Start
        }
        if self.alt && code == TAB {
            return Some(Key::AltTab(self.shift));
        }
        if self.alt && code == F4 {
            return Some(Key::AltF4);
        }

        match code {
            0x26 if self.super_down => return Some(Key::Lock),
            0x3B..=0x44 => return Some(Key::F(code - 0x3A)), // F1-F10
            0x57 | 0x58 => return Some(Key::F(code - 0x4C)), // F11 F12
            0x54 => return Some(Key::PrintScreen(true)),     // Alt+PrtSc ของ PS/2 ส่งรหัสของตัวเอง
            _ => {}
        }

        let index = code as usize;
        if index >= NORMAL.len() {
            return None; // แป้นที่อยู่นอกตาราง
        }

        // ` (ไม่กด Shift) = สลับภาษาไทย/อังกฤษ
        if code == GRAVE && !self.shift && !self.ctrl {
            toggle_thai();
            return Some(Key::LanguageChanged);
        }

        // Caps Lock มีผลกับตัวอักษร a-z เท่านั้น และกลับด้านกับ Shift (Caps + Shift = ตัวเล็ก)
        let mut use_shift = self.shift;
        if self.caps_lock && NORMAL[index].is_ascii_lowercase() {
            use_shift = !use_shift;
        }
        let byte = if use_shift { SHIFTED[index] } else { NORMAL[index] };

        match byte {
            0 => None, // แป้นที่ไม่มีตัวอักษร
            0x1b => Some(Key::Escape),
            b if self.ctrl && b.is_ascii_alphabetic() => Some(Key::Ctrl(b.to_ascii_lowercase() as char)),
            b if thai_mode() && !self.ctrl => Some(Key::Char(to_thai(b as char))),
            b => Some(Key::Char(b as char)),
        }
    }
}
