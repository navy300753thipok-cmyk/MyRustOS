// usergfx.rs — หน้าต่างของโปรแกรมผู้ใช้ (ring 3)
//
// แนวคิด OS:
// - โปรแกรม ring 3 แตะหน่วยความจำจอไม่ได้ (ไม่มีบิต U) และไม่ควรได้: ถ้าแตะได้ โปรแกรมเดียวพังก็เขียนทับจอทั้งจอ
//   ทุก OS จึงให้โปรแกรม "ส่งภาพ" ผ่านเคอร์เนล/ตัวจัดการหน้าต่าง (Windows = DWM, Linux = Wayland compositor)
// - เคอร์เนลเก็บภาพของแต่ละหน้าต่างไว้ใน `Surface` โปรแกรมวาดลงหน่วยความจำของตัวเองแล้วเรียก present
//   ให้ก๊อปเฉพาะส่วนที่เปลี่ยนมาไว้ที่นี่ desktop (อีกงานหนึ่ง) หยิบไปวาดบนจอเอง โปรแกรมกับ desktop ไม่ต้องรอกัน
// - เหตุการณ์ (เมาส์ แป้น ปรับขนาด ปิด) ไหลทางกลับ: desktop ใส่คิวของหน้าต่าง โปรแกรมขอทีละอัน (next_event)
//
// system call (เลขต่อจาก process.rs):
//   18 create(w, h, title, title_len) → id     19 present(id, pixels, x|y<<32, w|h<<32)
//   20 next_event(id, event*, timeout_ms) → 1/0  21 close(id)    22 resize(id, w, h)    23 set_title(id, title, len)
//   51 set_menus(id, text, len): เมนูของโปรแกรมบนแถบด้านบน ผู้ใช้เลือก = เหตุการณ์ MENU (key = เลขของรายการ)
//     ข้อความบรรทัดละอย่าง: "#Edit" เริ่มเมนูใหม่, "-" เส้นคั่น, "5\tCopy\tCtrl+C" = เลข ชื่อ แป้นลัด (เลขติดลบ = กดไม่ได้)

use crate::gfx::Rect;
use crate::keyboard::Key;
use crate::spin::SpinLock;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub const MAX_SIDE: i32 = 4096;

// เหตุการณ์ที่ส่งให้โปรแกรม (repr(C) = เรียงในหน่วยความจำแบบ struct ของภาษา C ตรงกับ myos.h ทุกไบต์)
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
    pub kind: u32, // 1 ขยับเมาส์ 2 กดปุ่ม 3 ปล่อยปุ่ม 4 ล้อ 5 แป้น 6 ปรับขนาด 7 ปิด 8 เลือกเมนู
    pub x: i32,
    pub y: i32,
    pub button: i32, // 1 ซ้าย 2 ขวา / ล้อ: บรรทัดที่เลื่อน (บวก = ลง)
    pub key: u32,    // Unicode หรือรหัสแป้นพิเศษ (KEY_* ใน myos.h)
    pub mods: u32,   // 1 = Ctrl, 2 = Shift
    pub w: i32,
    pub h: i32,
}

pub const MOVE: u32 = 1;
pub const DOWN: u32 = 2;
pub const UP: u32 = 3;
pub const WHEEL: u32 = 4;
pub const KEY: u32 = 5;
pub const RESIZE: u32 = 6;
pub const CLOSE: u32 = 7;
pub const MENU: u32 = 8;

// เมนูหนึ่งอันที่โปรแกรมส่งมา
pub struct Menu {
    pub title: String,
    pub items: Vec<Option<MenuLine>>, // None = เส้นคั่น
}

pub struct MenuLine {
    pub id: u32,
    pub label: String,
    pub hint: String,
    pub enabled: bool,
}

const MAX_MENUS: usize = 5;
const MAX_LINES: usize = 20;

// ข้อความมาจากโปรแกรม เชื่อไม่ได้: จำกัดจำนวนและความยาว บรรทัดที่อ่านไม่ออกข้ามไป
fn parse_menus(text: &str) -> Vec<Menu> {
    let short = |s: &str, n: usize| s.chars().filter(|c| !c.is_control()).take(n).collect::<String>();
    let mut menus: Vec<Menu> = Vec::new();
    for line in text.lines() {
        if let Some(title) = line.strip_prefix('#') {
            if menus.len() == MAX_MENUS {
                break;
            }
            menus.push(Menu { title: short(title, 16), items: Vec::new() });
            continue;
        }
        let Some(menu) = menus.last_mut().filter(|m| m.items.len() < MAX_LINES) else { continue };
        if line == "-" {
            menu.items.push(None);
            continue;
        }
        let mut parts = line.split('\t');
        let Some(id) = parts.next().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let label = short(parts.next().unwrap_or(""), 32);
        let hint = short(parts.next().unwrap_or(""), 14);
        menu.items.push(Some(MenuLine { id: id.unsigned_abs(), label, hint, enabled: id > 0 }));
    }
    menus.retain(|m| !m.items.is_empty() && !m.title.is_empty());
    menus
}

struct Surface {
    id: u32,
    pid: u32,
    w: i32,
    h: i32,
    pixels: Arc<Vec<u32>>, // desktop ยืมไปวาดได้โดยไม่ต้องถือกุญแจ (หลายคอร์วาดพร้อมกัน โปรแกรมไม่ต้องรอ)
    title: String,
    title_changed: bool,
    dirty: Rect, // ส่วนที่เปลี่ยนตั้งแต่ desktop วาดครั้งล่าสุด (พิกัดในหน้าต่าง)
    events: VecDeque<Event>,
    fixed: bool, // ผู้ใช้ปรับขนาดไม่ได้ (เช่นเครื่องคิดเลข)
    shown: bool, // desktop เปิดหน้าต่างให้แล้ว
    menus: Arc<Vec<Menu>>,
    menus_changed: bool,
}

static SURFACES: SpinLock<Vec<Surface>> = SpinLock::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
const MAX_EVENTS: usize = 256;

// ---------- ฝั่งโปรแกรม (เรียกจาก system call) ----------

pub fn create(pid: u32, w: i32, h: i32, title: &str, fixed: bool) -> i64 {
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return -22;
    }
    let mut surfaces = SURFACES.lock();
    if surfaces.iter().filter(|s| s.pid == pid).count() >= 8 {
        return -24;
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    surfaces.push(Surface {
        id,
        pid,
        w,
        h,
        pixels: Arc::new(vec![0xFFFFFF; (w * h) as usize]),
        title: String::from(title),
        title_changed: false,
        dirty: Rect::new(0, 0, w, h),
        events: VecDeque::new(),
        fixed,
        shown: false,
        menus: Arc::new(Vec::new()),
        menus_changed: false,
    });
    id as i64
}

// ก๊อปส่วน (x, y, w, h) จากภาพทั้งหน้าต่างของโปรแกรม (กว้าง surface.w ต่อแถว) มาเก็บ
pub fn present(pid: u32, id: u32, source: &[u32], area: Rect) -> i64 {
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id && s.pid == pid) else { return -9 };
    if source.len() < (s.w * s.h) as usize {
        return -22;
    }
    let r = area.intersect(Rect::new(0, 0, s.w, s.h));
    if r.is_empty() {
        return 0;
    }
    // make_mut = ขอแก้ของใน Arc: ถ้า desktop กำลังวาดภาพนี้อยู่ ได้สำเนาใหม่แทน (ภาพที่กำลังวาดไม่เปลี่ยนกลางคัน)
    let width = s.w;
    let pixels = Arc::make_mut(&mut s.pixels);
    for y in r.y..r.bottom() {
        let start = (y * width + r.x) as usize;
        let end = start + r.w as usize;
        pixels[start..end].copy_from_slice(&source[start..end]);
    }
    s.dirty = if s.dirty.is_empty() { r } else { s.dirty.union(r) };
    0
}

pub fn size(pid: u32, id: u32) -> Option<(i32, i32)> {
    SURFACES.lock().iter().find(|s| s.id == id && s.pid == pid).map(|s| (s.w, s.h))
}

// เหตุการณ์ถัดไป (ไม่มี = None) โปรแกรมรอเองได้ผ่าน process.rs ที่หลับทีละ tick
pub fn next_event(pid: u32, id: u32) -> Result<Option<Event>, ()> {
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id && s.pid == pid) else { return Err(()) };
    Ok(s.events.pop_front())
}

pub fn resize(pid: u32, id: u32, w: i32, h: i32) -> i64 {
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return -22;
    }
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id && s.pid == pid) else { return -9 };
    if (w, h) != (s.w, s.h) {
        // ภาพเดิมคงไว้ตรงมุมซ้ายบน ส่วนใหม่เป็นสีขาวจนโปรแกรมวาด
        let mut pixels = vec![0xFFFFFF; (w * h) as usize];
        for y in 0..h.min(s.h) {
            let n = w.min(s.w) as usize;
            let (dst, src) = ((y * w) as usize, (y * s.w) as usize);
            pixels[dst..dst + n].copy_from_slice(&s.pixels[src..src + n]);
        }
        s.pixels = Arc::new(pixels);
        s.w = w;
        s.h = h;
        s.dirty = Rect::new(0, 0, w, h);
    }
    0
}

pub fn set_title(pid: u32, id: u32, title: &str) -> i64 {
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id && s.pid == pid) else { return -9 };
    s.title = title.chars().take(80).collect();
    s.title_changed = true;
    0
}

pub fn set_menus(pid: u32, id: u32, text: &str) -> i64 {
    let menus = Arc::new(parse_menus(text));
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id && s.pid == pid) else { return -9 };
    s.menus = menus;
    s.menus_changed = true;
    0
}

// เมนูของหน้าต่างนี้ (Arc = ยืมกันโดยไม่ก๊อป แถบเมนูถามบ่อย)
pub fn menus(id: u32) -> Arc<Vec<Menu>> {
    SURFACES.lock().iter().find(|s| s.id == id).map(|s| s.menus.clone()).unwrap_or_default()
}

pub fn close(pid: u32, id: u32) -> i64 {
    SURFACES.lock().retain(|s| !(s.id == id && s.pid == pid));
    0
}

// โปรแกรมจบ: หน้าต่างทั้งหมดของมันหายไป (desktop เห็นใน tick ถัดไปแล้วปิดกรอบ)
pub fn forget(pid: u32) {
    SURFACES.lock().retain(|s| s.pid != pid);
}

// ---------- ฝั่ง desktop ----------

// หน้าต่างที่โปรแกรมสร้างแต่ desktop ยังไม่ได้เปิด
pub struct NewWindow {
    pub id: u32,
    pub pid: u32,
    pub w: i32,
    pub h: i32,
    pub title: String,
    pub fixed: bool,
}

pub fn take_new() -> Vec<NewWindow> {
    let mut out = Vec::new();
    for s in SURFACES.lock().iter_mut().filter(|s| !s.shown) {
        s.shown = true;
        out.push(NewWindow { id: s.id, pid: s.pid, w: s.w, h: s.h, title: s.title.clone(), fixed: s.fixed });
    }
    out
}

pub enum Change {
    Gone,                          // โปรแกรมปิดหน้าต่าง/จบไปแล้ว
    Update(Rect, Option<String>, bool), // ส่วนที่ต้องวาดใหม่ (ว่าง = ไม่มี) + ชื่อใหม่ + เมนูเปลี่ยน
}

pub fn take_change(id: u32) -> Change {
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id) else { return Change::Gone };
    let title = if core::mem::take(&mut s.title_changed) { Some(s.title.clone()) } else { None };
    Change::Update(core::mem::replace(&mut s.dirty, Rect::new(0, 0, 0, 0)), title, core::mem::take(&mut s.menus_changed))
}

pub fn push(id: u32, event: Event) {
    let mut surfaces = SURFACES.lock();
    let Some(s) = surfaces.iter_mut().find(|s| s.id == id) else { return };
    // ขยับเมาส์ติดกันหลายครั้ง = เก็บแค่ตำแหน่งล่าสุด (โปรแกรมช้าก็ไม่ค้างคิว)
    if event.kind == MOVE {
        if let Some(last) = s.events.back_mut() {
            if last.kind == MOVE && last.button == event.button {
                *last = event;
                return;
            }
        }
    }
    if s.events.len() < MAX_EVENTS {
        s.events.push_back(event);
    }
}

// วาดภาพของหน้าต่างลงจอที่ (x, y) ไม่เกินกรอบ limit (ส่วนในของหน้าต่าง)
pub fn draw(id: u32, c: &mut crate::gfx::Canvas, x: i32, y: i32, limit: Rect) {
    let found = SURFACES.lock().iter().find(|s| s.id == id).map(|s| (s.w, s.h, s.pixels.clone()));
    match found {
        Some((w, h, pixels)) => {
            c.blit(x, y, w, h, &pixels, limit);
            // หน้าต่างใหญ่กว่าภาพ (เพิ่งขยาย โปรแกรมยังวาดไม่ทัน): ส่วนที่เหลือเป็นสีขาว
            let right = Rect::new(x + w, y, limit.right() - (x + w), limit.h);
            let below = Rect::new(x, y + h, limit.w, limit.bottom() - (y + h));
            for r in [right, below] {
                if r.w > 0 && r.h > 0 {
                    c.fill_rect(r, crate::gfx::Rgb(255, 255, 255));
                }
            }
        }
        None => c.fill_rect(limit, crate::gfx::Rgb(255, 255, 255)),
    }
}

// แป้นของ desktop → รหัสที่โปรแกรมเข้าใจ (ตรงกับ KEY_* ใน myos.h)
pub fn key_event(key: Key, shift: bool) -> Option<Event> {
    let (code, ctrl) = match key {
        Key::Char('\n') => (13, false),
        Key::Char(c) => (c as u32, false),
        Key::Ctrl(c) => (c as u32, true),
        Key::Escape => (27, false),
        Key::Delete => (127, false),
        Key::Left => (0x1001, false),
        Key::Right => (0x1002, false),
        Key::Up => (0x1003, false),
        Key::Down => (0x1004, false),
        Key::Home => (0x1005, false),
        Key::End => (0x1006, false),
        Key::PageUp => (0x1007, false),
        Key::PageDown => (0x1008, false),
        _ => return None,
    };
    Some(Event { kind: KEY, key: code, mods: (ctrl as u32) | ((shift as u32) << 1), ..Event::default() })
}

// ---------- หน้าต่างบน desktop ----------

// สิ่งที่ desktop ถือไว้ในหน้าต่าง: แค่เลขของ surface (ภาพจริงอยู่ใน SURFACES)
pub struct UserWin {
    pub id: u32,
    pub pid: u32,
    width: i32,
    height: i32,
}

impl UserWin {
    pub fn new(id: u32, pid: u32, width: i32, height: i32) -> UserWin {
        UserWin { id, pid, width, height }
    }

    // ผู้ใช้ลากขอบหน้าต่าง: บอกโปรแกรม (โปรแกรมเรียก resize แล้ววาดใหม่ตามขนาดใหม่)
    pub fn resize(&mut self, w: i32, h: i32) {
        if (w, h) != (self.width, self.height) {
            self.width = w;
            self.height = h;
            push(self.id, Event { kind: RESIZE, w, h, ..Event::default() });
        }
    }

    pub fn mouse(&self, kind: u32, x: i32, y: i32, button: i32) {
        push(self.id, Event { kind, x, y, button, mods: (crate::keyboard::ctrl_held() as u32) | ((crate::keyboard::shift_held() as u32) << 1), ..Event::default() });
    }

    pub fn menu(&self, item: u32) {
        push(self.id, Event { kind: MENU, key: item, ..Event::default() });
    }

    pub fn key(&self, key: Key) {
        if let Some(event) = key_event(key, crate::keyboard::shift_held()) {
            push(self.id, event);
        }
    }

    pub fn draw(&self, c: &mut crate::gfx::Canvas, x: i32, y: i32) {
        draw(self.id, c, x, y, Rect::new(x, y, self.width, self.height));
    }
}

impl Drop for UserWin {
    // ผู้ใช้กด ✕: บอกโปรแกรมให้ปิดตัวเอง (หน้าต่างหายจากจอทันที โปรแกรมจบเองตามมา)
    fn drop(&mut self) {
        push(self.id, Event { kind: CLOSE, ..Event::default() });
    }
}
