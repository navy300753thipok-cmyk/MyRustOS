// smooth.rs — ตัวหนังสือแบบเรียบ: Inter (อังกฤษ) + Noto Sans Thai (ไทย) สัญญาอนุญาต OFL อยู่ใน third_party/fonts
//
// แนวคิด:
// - ฟอนต์พิกเซลมีแค่ "ระบาย/ไม่ระบาย" ฟอนต์เรียบเก็บว่าแต่ละจุดถูกตัวอักษรทับกี่ส่วน (0-15) แล้วผสมสีตามส่วน ขอบจึงไม่หยัก
// - แต่ละตัวกว้างไม่เท่ากัน ตำแหน่งจึงเป็นเศษพิกเซลได้: นับเป็น 1/64 พิกเซล และมีภาพ 4 แบบต่อตัว (เลื่อนทีละ 1/4 พิกเซล)
// - สระบน/ล่างและวรรณยุกต์ไทย: ตารางบอกว่าพยัญชนะแต่ละตัวขยับตัวซ้อนไปเท่าไร (วัดจากฟอนต์จริงตอนสร้างไฟล์)
//
// font_smooth.bin (สร้างด้วย python tools/make_art.py fonts) = 3 หน้าฟอนต์ขนาดเท่ากัน ตามด้วยจุดภาพ (4 บิตต่อจุด):
//   จำนวนตัว u32, ตัวละ 36 ไบต์ {รหัส u16, กว้าง u16, 4 x (x i8, y i8, กว้าง u8, สูง u8, ที่อยู่ u32)}, พยัญชนะ 46 x 6 i8, สระบน 7 x 2 i8

use crate::gfx::{self, Canvas, Rgb};
use core::sync::atomic::{AtomicBool, Ordering};

static DATA: &[u8] = include_bytes!("font_smooth.bin");
const COUNT: usize = DATA[0] as usize | (DATA[1] as usize) << 8;
const ENTRY: usize = 36;
const BASES: usize = 4 + COUNT * ENTRY; // ตารางพยัญชนะ
const VOWELS: usize = BASES + 46 * 6; // ตารางสระบน
const FACE: usize = (VOWELS + 7 * 2 + 3) / 4 * 4;

#[derive(Clone, Copy)]
pub enum Face {
    Text, // 13.5 พิกเซล
    Bold,
    Big, // 22 พิกเซล หัวข้อใหญ่
}

static ON: AtomicBool = AtomicBool::new(true);
const FILE: &str = "font.cfg";

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

// แต่ละคนเลือกของตัวเอง
pub fn load() {
    let path = crate::fs::join(&crate::users::home(), FILE);
    let pixel = matches!(crate::fs::FS.lock().read(&path), Ok(data) if data.starts_with(b"pixel"));
    set(!pixel);
}

pub fn choose(smooth: bool) {
    set(smooth);
    let path = crate::fs::join(&crate::users::home(), FILE);
    let _ = crate::fs::FS.lock().write(&path, if smooth { b"smooth\n" } else { b"pixel\n" }, false);
}

fn letter(face: Face, code: u32) -> Option<&'static [u8]> {
    let table = &DATA[face as usize * FACE + 4..][..COUNT * ENTRY];
    let at = |i: usize| &table[i * ENTRY..][..ENTRY];
    let code_at = |i: usize| u16::from_le_bytes([table[i * ENTRY], table[i * ENTRY + 1]]) as u32;
    if (0x20..0x7F).contains(&code) {
        return Some(at(code as usize - 0x20)); // ASCII อยู่ต้นตารางเรียงกันครบ
    }
    // ค้นแบบแบ่งครึ่ง: ตารางเรียงตามรหัส
    let (mut low, mut high) = (0, COUNT);
    while low < high {
        let middle = (low + high) / 2;
        match code_at(middle).cmp(&code) {
            core::cmp::Ordering::Equal => return Some(at(middle)),
            core::cmp::Ordering::Less => low = middle + 1,
            core::cmp::Ordering::Greater => high = middle,
        }
    }
    None
}

// ค่าในตารางขยับ: 1/8 พิกเซล
fn moves(face: Face, at: usize) -> (i32, i32) {
    let i = face as usize * FACE + at;
    (DATA[i] as i8 as i32, DATA[i + 1] as i8 as i32)
}

fn upper_index(c: char) -> Option<usize> {
    ['\u{e31}', '\u{e34}', '\u{e35}', '\u{e36}', '\u{e37}', '\u{e47}', '\u{e4d}'].iter().position(|&u| u == c)
}

fn is_lower(c: char) -> bool {
    matches!(c, '\u{e38}'..='\u{e3a}')
}

fn is_mark(c: char) -> bool {
    is_lower(c) || matches!(c, '\u{e31}' | '\u{e34}'..='\u{e37}' | '\u{e47}'..='\u{e4e}')
}

struct Pen<'a, 'b> {
    canvas: Option<&'a mut Canvas<'b>>, // None = แค่วัดความกว้าง
    x: i32,
    base: i32, // เส้นฐานของตัวอักษร
    top: i32,
    pen: i32, // ตำแหน่งจาก x เป็น 1/64 พิกเซล
    fg: Rgb,
    face: Face,
}

impl Pen<'_, '_> {
    // วางตัว code ห่างจากปากกา (dx, dy) หน่วย 1/8 พิกเซล คืนความกว้างของตัว (1/64 พิกเซล)
    fn put(&mut self, code: u32, (dx, dy): (i32, i32)) -> Option<i32> {
        let g = letter(self.face, code)?;
        if let Some(c) = &mut self.canvas {
            let at = self.pen + dx * 8;
            let p = &g[4 + ((at & 63) / 16) as usize * 8..][..8];
            let (w, h) = (p[2] as i32, p[3] as i32);
            let start = COUNT_ALL + u32::from_le_bytes([p[4], p[5], p[6], p[7]]) as usize;
            // >> ปัดลงเสมอแม้เป็นลบ (ตัวซ้อนที่เลื่อนไปทางซ้ายของต้นข้อความ)
            let (x, y) = (self.x + (at >> 6) + p[0] as i8 as i32, self.base + ((dy + 4) >> 3) + p[1] as i8 as i32);
            c.cover(x, y, w, h, &DATA[start..start + ((w * h + 1) / 2) as usize], self.fg);
        }
        Some(u16::from_le_bytes([g[2], g[3]]) as i32)
    }

    fn run(&mut self, text: &str) -> i32 {
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            // มองไปข้างหน้า: ตัวนี้มีสระล่างไหม และจบด้วยสระอำไหม (อำ = วงกลมบนพยัญชนะ + สระอา)
            let mut look = chars.clone();
            let (mut low, mut next) = (false, look.next());
            while let Some(m) = next.filter(|&m| is_mark(m)) {
                low |= is_lower(m);
                next = look.next();
            }
            let am = next == Some('\u{e33}');
            let code = match c {
                '\u{e0d}' | '\u{e10}' if low => 0xF780 | (c as u32 & 0x7F), // ญ ฐ แบบไม่มีเชิง
                _ => c as u32,
            };
            let consonant = matches!(c, '\u{e01}'..='\u{e2e}');
            let table = |i: usize| if consonant { moves(self.face, BASES + (c as usize - 0xE01) * 6 + i * 2) } else { (0, 0) };
            let (vowel, tone, under) = (table(0), table(1), table(2));
            let wide = match self.put(code, (0, 0)) {
                Some(w) => w,
                None => self.pixel(c),
            };
            let mut above = if am { upper_index('\u{e4d}') } else { None };
            if am {
                self.put(0xE4D, vowel);
            }
            while let Some(m) = chars.clone().next().filter(|&m| is_mark(m)) {
                chars.next();
                if let Some(i) = upper_index(m) {
                    above = Some(i);
                    self.put(m as u32, vowel);
                } else if is_lower(m) {
                    self.put(m as u32, under);
                } else if let Some(i) = above {
                    // วรรณยุกต์เหนือสระบน: ใช้ภาพแบบสูง
                    let v = moves(self.face, VOWELS + i * 2);
                    self.put(0xF700 | (m as u32 & 0x7F), (vowel.0 + v.0, vowel.1 + v.1));
                } else {
                    self.put(m as u32, tone);
                }
            }
            self.pen += wide;
            if am {
                chars.next();
                self.pen += self.put(0xE32, (0, 0)).unwrap_or(0);
            }
        }
        (self.pen + 32) >> 6
    }

    // ตัวที่ฟอนต์เรียบไม่มี (สัญลักษณ์แปลก ๆ): ใช้ตัวพิกเซล
    fn pixel(&mut self, c: char) -> i32 {
        let scale = if matches!(self.face, Face::Big) { 2 } else { 1 };
        let x = self.x + ((self.pen + 32) >> 6);
        if let Some(canvas) = &mut self.canvas {
            canvas.draw_glyph_scaled(x, self.top, gfx::to_glyph(c), self.fg, scale);
        }
        8 * 64 * scale
    }
}

const COUNT_ALL: usize = 3 * FACE; // จุดภาพเริ่มหลังตารางของทั้งสามหน้าฟอนต์

// วาดโดยให้ (x, y) เป็นมุมซ้ายบนของช่องสูง 16 (หรือ 32) พิกเซลแบบเดียวกับฟอนต์พิกเซล คืนความกว้าง
pub fn draw(c: &mut Canvas, x: i32, y: i32, text: &str, fg: Rgb, face: Face) -> i32 {
    let base = y + if matches!(face, Face::Big) { 24 } else { 13 };
    Pen { canvas: Some(c), x, base, top: y, pen: 0, fg, face }.run(text)
}

pub fn width(text: &str, face: Face) -> i32 {
    Pen { canvas: None, x: 0, base: 0, top: 0, pen: 0, fg: Rgb(0, 0, 0), face }.run(text)
}
