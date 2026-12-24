// wallpaper.rs — ภาพพื้นหลัง desktop ที่เลือกได้ จำค่าไว้ในไฟล์ settings.cfg (จึงอยู่รอดหลังปิดเครื่องเพราะไฟล์อยู่บนดิสก์)

use crate::fs::FS;
use crate::gfx::{Canvas, Rect, Rgb};
use alloc::format;

pub struct Wallpaper {
    pub name: &'static str,
    top: Rgb,
    bottom: Rgb,
    stars: bool,
}

// ตัวแรก = ค่าเริ่มต้น เป็นภาพ (art.rs) สีที่ให้ไว้ใช้ระหว่างรอถอดภาพ
pub const WALLPAPERS: [Wallpaper; 6] = [
    Wallpaper { name: "lake", top: Rgb(58, 92, 158), bottom: Rgb(46, 74, 122), stars: false },
    Wallpaper { name: "ocean", top: Rgb(28, 42, 74), bottom: Rgb(70, 110, 160), stars: false },
    Wallpaper { name: "sunset", top: Rgb(60, 30, 90), bottom: Rgb(235, 130, 80), stars: false },
    Wallpaper { name: "forest", top: Rgb(16, 40, 30), bottom: Rgb(70, 130, 80), stars: false },
    Wallpaper { name: "night", top: Rgb(4, 6, 18), bottom: Rgb(24, 32, 70), stars: true },
    Wallpaper { name: "graphite", top: Rgb(40, 40, 46), bottom: Rgb(90, 90, 100), stars: false },
];

const SETTINGS_FILE: &str = "settings.cfg";

pub fn find(name: &str) -> Option<usize> {
    WALLPAPERS.iter().position(|w| w.name == name)
}

// อ่านค่าที่บันทึกไว้ ("wallpaper=night") ไม่มีไฟล์หรืออ่านไม่ออกใช้ตัวแรก
pub fn load() -> usize {
    let path = crate::fs::join(&crate::users::home(), SETTINGS_FILE); // แต่ละคนมีพื้นหลังของตัวเอง
    let fs = FS.lock();
    let Ok(data) = fs.read(&path) else { return 0 };
    let text = core::str::from_utf8(&data).unwrap_or("");
    text.lines()
        .filter_map(|line| line.strip_prefix("wallpaper=")) // strip_prefix = ตัดคำนำหน้าออก ถ้าไม่ได้ขึ้นต้นแบบนั้นได้ None
        .find_map(|name| find(name.trim()))
        .unwrap_or(0)
}

pub fn save(index: usize) {
    let text = format!("wallpaper={}\n", WALLPAPERS[index].name);
    let path = crate::fs::join(&crate::users::home(), SETTINGS_FILE);
    let _ = FS.lock().write(&path, text.as_bytes(), false);
}

// ตัวอย่างย่อในหน้า Settings
pub fn preview(c: &mut Canvas, index: usize, r: Rect) {
    let w = &WALLPAPERS[index % WALLPAPERS.len()];
    if index == 0 && crate::art::draw_lake(c, r) {
        return;
    }
    c.fill_gradient(r, w.top, w.bottom);
    if w.stars {
        for i in 0..24 {
            c.put_pixel(r.x + (i * 53 + 11) % r.w, r.y + (i * 29 + 7) % (r.h * 2 / 3), Rgb(220, 220, 230));
        }
    }
}

// พื้นหลังของจอหนึ่งใบ (area = จอนั้นอยู่ตรงไหนของฉาก)
pub fn draw(c: &mut Canvas, index: usize, area: Rect) {
    let w = &WALLPAPERS[index % WALLPAPERS.len()];
    let (width, height) = (area.w, area.h);
    if area.intersect(c.clip()).is_empty() || index == 0 && crate::art::draw_lake(c, area) {
        return;
    }
    c.fill_gradient(area, w.top, w.bottom);
    if w.stars {
        // ดาว: ตำแหน่ง "สุ่ม" ที่ได้เท่าเดิมทุกครั้ง (คำนวณจากเลขลำดับ) วาดใหม่กี่รอบดาวก็ไม่ขยับ
        let mut seed: u32 = 12345;
        for _ in 0..160 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let x = (seed >> 8) as i32 % width;
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let y = (seed >> 8) as i32 % (height * 2 / 3);
            let bright = 150 + (seed % 100) as u8;
            let size = if seed % 7 == 0 { 2 } else { 1 };
            c.fill_rect(Rect::new(area.x + x, area.y + y, size, size), Rgb(bright, bright, bright));
        }
    }
}
