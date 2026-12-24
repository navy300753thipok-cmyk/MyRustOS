// art.rs — ไอคอนภาพและพื้นหลังของ desktop (วาดเองทั้งหมดด้วย tools/make_art.py)
//
// แนวคิด:
// - ไอคอนแต่ละตัวเก็บเป็นภาพโปร่งแสงห้าขนาด: จุดหนึ่งมีสีกับ "ความทึบ" (alpha) ขอบไอคอนจึงกลืนกับพื้นทุกสี
//   สีคูณ alpha ไว้แล้ว (premultiplied) ตอนวาดเหลือแค่ สีใหม่ = ไอคอน + พื้น x (1 - alpha)
// - พื้นหลังเป็น JPEG ถอดในงานเบื้องหลังครั้งเดียว แล้วเก็บเป็นภาพขนาดเท่าจอ: วาดใหม่ = ก๊อปแถว ไม่ต้องคำนวณ
// - ทุกคอร์วาดพร้อมกัน ภาพจึงต้องอยู่นิ่งตลอดไป (leak) และประกาศว่าพร้อมด้วยตัวแปร atomic

use crate::gfx::{Canvas, Rect, Rgb};
use crate::image::Image;
use crate::spin::SpinLock;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

const SIZES: [usize; 5] = [18, 28, 44, 56, 88]; // ตัวสุดท้ายเป็นต้นแบบของไอคอนที่กำลังขยายใน Dock
const EACH: usize = (18 * 18 + 28 * 28 + 44 * 44 + 56 * 56 + 88 * 88) * 4;
const COUNT: usize = Icon::Video as usize + 1; // Video = ตัวสุดท้ายใน enum
const FIRST: u32 = 0xE800; // ไอคอนภาพแทนด้วยตัวอักษรช่วงนี้ (ช่วง "ใช้ส่วนตัว" ของ Unicode) ส่งผ่าน (Rgb, char) เดิมได้เลย

// ลำดับต้องตรงกับ tools/art/icons.html
#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
pub enum Icon {
    Files, Terminal, NetSurf, Editor, Store, Tasks, Settings, Viewer, Music, Program, Trash, TrashFull, Start,
    Network, Sound, Bluetooth, Display, Palette, Keyboard, Storage, Accounts, About, Folder, File, Page,
    Calculator, Calendar, Clock, Zip, Video,
}

impl Icon {
    pub const fn look(self) -> (Rgb, char) {
        let c = match char::from_u32(FIRST + self as u32) {
            Some(c) => c,
            None => '?',
        };
        (Rgb(90, 96, 112), c)
    }

    pub fn draw(self, c: &mut Canvas, x: i32, y: i32, size: i32) {
        draw(c, x, y, size, self.look().1);
    }
}

static ICONS: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());

pub fn init() {
    match crate::image::inflate_zlib(include_bytes!("art/icons.bin"), COUNT * EACH) {
        Ok(data) if data.len() == COUNT * EACH => ICONS.store(Box::leak(data.into_boxed_slice()).as_mut_ptr(), Ordering::Release),
        _ => serial_println!("art: icons.bin does not match art.rs"),
    }
}

// วาดไอคอนกลางกรอบ size x size (ขนาดที่มีใกล้ที่สุดที่ไม่ล้น) คืน false = ตัวอักษรนี้ไม่ใช่ไอคอนภาพ
pub fn draw(c: &mut Canvas, x: i32, y: i32, size: i32, letter: char) -> bool {
    let which = SIZES.iter().rposition(|&s| s as i32 <= size).unwrap_or(0);
    let Some(pixels) = picture(letter, which) else { return false };
    let side = SIZES[which] as i32;
    let inset = (size - side) / 2;
    c.draw_rgba(x + inset, y + inset, side, pixels);
    true
}

// ขนาดไหนก็ได้ถึง 88: ย่อจากภาพใหญ่สุด (Dock ขยายไอคอนทีละพิกเซล)
pub fn draw_scaled(c: &mut Canvas, x: i32, y: i32, size: i32, letter: char) -> bool {
    let Some(pixels) = picture(letter, SIZES.len() - 1) else { return false };
    c.draw_rgba_scaled(x, y, size, SIZES[SIZES.len() - 1], pixels);
    true
}

fn picture(letter: char, which: usize) -> Option<&'static [u8]> {
    let index = (letter as u32).wrapping_sub(FIRST) as usize;
    let data = ICONS.load(Ordering::Acquire);
    if index >= COUNT || data.is_null() {
        return None;
    }
    let side = SIZES[which];
    let start = index * EACH + SIZES[..which].iter().map(|s| s * s * 4).sum::<usize>();
    // SAFETY: init เก็บก้อนยาว COUNT * EACH ไว้ตลอดไปและไม่มีใครแก้ start + ภาพนี้อยู่ในก้อนเสมอ
    Some(unsafe { core::slice::from_raw_parts(data.add(start), side * side * 4) })
}

// ---------- พื้นหลัง ----------

// Arc: คนที่กำลังวาดถือภาพเดิมไว้ได้จนวาดเสร็จ แม้เพิ่งมีภาพขนาดใหม่มาแทน (แล้วภาพเก่าคืน RAM เอง)
static LAKE: SpinLock<Option<Arc<Image>>> = SpinLock::new(None);
static LOADING: AtomicBool = AtomicBool::new(false);
static CHANGED: AtomicBool = AtomicBool::new(false);

pub fn lake() -> Option<Arc<Image>> {
    LAKE.lock().clone()
}

// มีภาพใหม่ตั้งแต่ถามครั้งก่อนไหม
pub fn take_changed() -> bool {
    CHANGED.load(Ordering::Relaxed) && CHANGED.swap(false, Ordering::AcqRel)
}

// เตรียมภาพให้พอดีจอ w x h ในงานเบื้องหลัง (ระหว่างนั้น wallpaper.rs วาดไล่สีแทน)
pub fn load_lake(w: usize, h: usize) {
    if lake().is_some_and(|i| (i.width, i.height) == (w, h)) || LOADING.swap(true, Ordering::AcqRel) {
        return;
    }
    // ถอดภาพใช้ ~25 MB ชั่วคราว: เครื่อง RAM น้อยใช้พื้นหลังไล่สีไป
    if crate::heap::free_bytes() < 72 << 20 {
        LOADING.store(false, Ordering::Release);
        return;
    }
    let task = crate::tasks::spawn("wallpaper", false, move || {
        match crate::image::decode(include_bytes!("art/lake.jpg")) {
            Ok(image) => {
                let image = Arc::new(cover(image, w, h));
                let old = LAKE.lock().replace(image);
                drop(old); // คืนหลังปล่อยกุญแจแล้ว
            }
            Err(_) => serial_println!("art: lake.jpg cannot be read"),
        }
        LOADING.store(false, Ordering::Release);
        CHANGED.store(true, Ordering::Release); // หลัง LOADING: ถ้าจอเปลี่ยนขนาดไปอีกแล้ว desktop จะสั่งทำใหม่ได้ทันที
        String::new()
    });
    match task {
        Some(id) => crate::tasks::release(id),
        None => LOADING.store(false, Ordering::Release),
    }
}

// ย่อ/ขยายให้เต็ม w x h พอดี ส่วนที่เกินตัดออกเท่ากันสองข้าง แต่ละจุด = เฉลี่ยจุดต้นทางที่มันทับอยู่
fn cover(image: Image, w: usize, h: usize) -> Image {
    if (image.width, image.height) == (w, h) {
        return image;
    }
    // ส่วนของภาพเดิมที่ใช้ (สัดส่วนเท่าจอ)
    let (cw, ch) = if image.width * h > image.height * w { (image.height * w / h, image.height) } else { (image.width, image.width * h / w) };
    let (left, top) = ((image.width - cw) / 2, (image.height - ch) / 2);
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        let (y0, y1) = (top + y * ch / h, top + ((y + 1) * ch / h).max(y * ch / h + 1));
        for x in 0..w {
            let (x0, x1) = (left + x * cw / w, left + ((x + 1) * cw / w).max(x * cw / w + 1));
            let (mut r, mut g, mut b, mut n) = (0, 0, 0, 0);
            for sy in y0..y1.min(image.height) {
                for &p in &image.pixels[sy * image.width + x0..sy * image.width + x1.min(image.width)] {
                    (r, g, b, n) = (r + (p >> 16 & 255), g + (p >> 8 & 255), b + (p & 255), n + 1);
                }
            }
            let n: u32 = n.max(1);
            pixels.push((r / n) << 16 | (g / n) << 8 | b / n);
        }
    }
    Image { width: w, height: h, pixels }
}

pub fn draw_lake(c: &mut Canvas, r: Rect) -> bool {
    let Some(image) = lake() else { return false };
    c.draw_image(r, image.width, image.height, &image.pixels);
    true
}
