// webview.rs — แอป "Web": เว็บหน้าตาเหมือนต้นฉบับ 100% ด้วยการวาดจากเครื่องอื่น (remote rendering)
//
// แนวคิด (แบบเดียวกับ Opera Mini, Amazon Silk, เบราว์เซอร์ในตู้คีออสก์บางรุ่น):
//   เครื่อง Windows รัน tools/webhost.py ซึ่งเปิด Edge แบบซ่อนหน้าต่าง (headless) ให้ Edge วาดเว็บจริง
//   แอปนี้ขอ "ภาพหน้าเว็บ" (JPEG) มาแสดง และส่งการคลิก/พิมพ์/เลื่อนกลับไปให้ Edge ทำแทน
//   ข้อดี: เว็บหน้าตาเหมือนบน Windows เป๊ะ ใช้ได้ทุกอย่าง (JavaScript, YouTube, ล็อกอิน, ฟอร์ม)
//   ข้อเสีย: ต้องมีเครื่องที่รัน webhost อยู่ในเครือข่าย (บน QEMU คือเครื่อง Windows ตัวเอง 10.0.2.2)
//
// งานเบื้องหลังสองตัวต่อหน้าต่าง (desktop ไม่ต้องรออะไรเลย ตามกฎ "ลื่นที่สุด"):
//   "webframes" ขอภาพใหม่แบบ long poll (/frame?seq=N เซิร์ฟเวอร์รอจนภาพเปลี่ยน) แล้วถอด JPEG
//   "webinput"  ส่งคำสั่งจากคิว (คลิก พิมพ์ ล้อ ฯลฯ) ทีละคำสั่ง

use crate::font::GLYPH_HEIGHT;
use crate::gfx::{self, text_width, Canvas, Rect, Rgb};
use crate::image::{self, Image};
use crate::keyboard::Key;
use crate::spin::SpinLock;
use crate::tasks;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const PIXEL_WIDTH: i32 = 920;
pub const PIXEL_HEIGHT: i32 = 560;
const BAR: i32 = 32; // แถบปุ่ม + ช่องที่อยู่ด้านบน
const DEFAULT_HOST: &str = "10.0.2.2:8765"; // QEMU: 10.0.2.2 = เครื่อง Windows ที่รัน QEMU
const BAR_BG: Rgb = Rgb(243, 243, 243);
const FIELD_BG: Rgb = Rgb(255, 255, 255);
const FIELD_LINE: Rgb = Rgb(200, 200, 206);
const FOCUS_LINE: Rgb = Rgb(0, 120, 212);
const TEXT: Rgb = Rgb(30, 30, 30);
const DIM: Rgb = Rgb(120, 120, 128);
const PAGE_BG: Rgb = Rgb(255, 255, 255);

// คำสั่งที่รอส่ง (เก็บเป็นโครงสร้าง ไม่ใช่ข้อความ: จะได้รวมคำสั่งที่ต่อกันได้ เช่น ตัวอักษรหลายตัว → ส่งครั้งเดียว)
enum Command {
    Text(String),
    Move(i32, i32, bool), // ตำแหน่ง, กดปุ่มค้างไหม
    Other(String),        // path + query สำเร็จรูป เช่น "/click?x=1&y=2"
}

struct Frame {
    image: Image,
    url: String,
    title: String,
}

// ข้อมูลที่หน้าต่างกับงานเบื้องหลังใช้ร่วมกัน: Arc = นับคนถือ, ตัวสุดท้ายปล่อยแล้วค่อยคืนหน่วยความจำ
struct Shared {
    host: String,
    commands: SpinLock<Vec<Command>>,
    frame: SpinLock<Option<Frame>>, // ภาพล่าสุดที่ถอดเสร็จแล้ว (desktop หยิบไป)
    status: SpinLock<String>,        // ข้อความสถานะ/ข้อผิดพลาด ("" = ปกติ)
}

pub struct WebView {
    shared: Arc<Shared>,
    tasks: [Option<u32>; 2],
    image: Option<Image>, // ภาพที่กำลังแสดง
    url: String,
    title: String,
    status: String,
    editing: Option<String>, // Some = กำลังพิมพ์ในช่องที่อยู่
    fresh: bool,             // เพิ่งคลิกช่องที่อยู่: ทั้งข้อความถูกเลือกไว้ พิมพ์ตัวแรก = แทนทั้งหมด (แบบ Edge/Chrome)
    width: i32,
    height: i32,
    last_move: u64,
    pressed: bool,
}

impl WebView {
    pub fn new(address: Option<String>) -> WebView {
        // ที่อยู่ของ webhost: ไฟล์ webhost.cfg (บรรทัดแรก เช่น 192.168.1.20:8765) ไม่มี = ค่ามาตรฐานของ QEMU
        let host = crate::fs::read_any(&crate::fs::join(&crate::users::home(), "webhost.cfg"))
            .ok()
            .and_then(|d| String::from_utf8(d).ok())
            .map(|s| String::from(s.lines().next().unwrap_or("").trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| String::from(DEFAULT_HOST));
        let shared = Arc::new(Shared {
            host,
            commands: SpinLock::new(Vec::new()),
            frame: SpinLock::new(None),
            status: SpinLock::new(String::from("Connecting...")),
        });
        let mut view = WebView {
            shared,
            tasks: [None, None],
            image: None,
            url: String::new(),
            title: String::new(),
            status: String::from("Connecting..."),
            editing: None,
            fresh: false,
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
            last_move: 0,
            pressed: false,
        };
        view.start();
        view.send_size();
        // ไม่ระบุที่อยู่ = แสดงหน้าที่ค้างอยู่ใน webhost (ภาพแรกโผล่มาเอง)
        if let Some(a) = address {
            view.open(&a);
        }
        view
    }

    fn start(&mut self) {
        // move = ย้ายสำเนา Arc เข้าไปใน closure (งานเบื้องหลังเป็นเจ้าของสำเนานั้น)
        let shared = self.shared.clone();
        self.tasks[0] = tasks::spawn("webframes", true, move || {
            frame_loop(&shared);
            String::new()
        });
        let shared = self.shared.clone();
        self.tasks[1] = tasks::spawn("webinput", true, move || {
            input_loop(&shared);
            String::new()
        });
    }

    pub fn title(&self) -> String {
        if self.title.is_empty() { String::from("Web") } else { self.title.clone() }
    }

    fn push(&self, command: Command) {
        let mut queue = self.shared.commands.lock();
        // รวมคำสั่งที่ต่อกัน: พิมพ์รัวหลายตัว = ส่งครั้งเดียว, ลากเมาส์ = ส่งแค่ตำแหน่งล่าสุด
        match (queue.last_mut(), &command) {
            (Some(Command::Text(old)), Command::Text(new)) => {
                old.push_str(new);
                return;
            }
            (Some(Command::Move(..)), Command::Move(..)) => {
                *queue.last_mut().unwrap() = command;
                return;
            }
            _ => {}
        }
        if queue.len() < 256 {
            queue.push(command);
        }
    }

    fn open(&mut self, address: &str) {
        self.push(Command::Other(format!("/open?u={}", crate::browser::url_encode(address))));
        self.url = String::from(address);
    }

    fn send_size(&self) {
        self.push(Command::Other(format!("/size?w={}&h={}", self.width, self.height - BAR)));
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        let (w, h) = (w.max(320), h.max(200));
        if (w, h) != (self.width, self.height) {
            self.width = w;
            self.height = h;
            self.send_size();
        }
    }

    // desktop เรียกทุก tick: มีภาพใหม่ไหม (true = วาดใหม่)
    pub fn update(&mut self, _now: u64) -> bool {
        let mut changed = false;
        if let Some(frame) = self.shared.frame.lock().take() {
            self.image = Some(frame.image);
            self.url = frame.url;
            self.title = frame.title;
            changed = true;
        }
        let status = self.shared.status.lock().clone();
        if status != self.status {
            self.status = status;
            changed = true;
        }
        changed
    }

    // ตำแหน่งบนหน้าต่าง → ตำแหน่งบนหน้าเว็บ (ภาพอาจคนละขนาดกับหน้าต่างชั่วครู่ระหว่างปรับขนาด)
    fn page_point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        if y < BAR {
            return None;
        }
        let (dw, dh) = self.page_size();
        let (iw, ih) = self.image.as_ref().map_or((dw, dh), |i| (i.width as i32, i.height as i32));
        Some((x * iw / dw.max(1), (y - BAR) * ih / dh.max(1)))
    }

    fn page_size(&self) -> (i32, i32) {
        (self.width, self.height - BAR)
    }

    // ปุ่มบนแถบ: กรอบของปุ่มที่ i (0 = Back, 1 = Forward, 2 = Reload)
    fn button(i: i32) -> Rect {
        Rect::new(6 + i * 30, 4, 26, 24)
    }

    fn field(&self) -> Rect {
        Rect::new(100, 4, self.width - 106, 24)
    }

    // กดเมาส์: คืน true = desktop ส่งการลากมาให้ (drag_to) จนปล่อย (release)
    pub fn click(&mut self, x: i32, y: i32) -> bool {
        if y < BAR {
            if self.field().contains(x, y) {
                if self.editing.is_none() {
                    self.editing = Some(crate::http::display_url(&self.url));
                    self.fresh = true;
                }
            } else {
                self.editing = None;
                for (i, cmd) in ["/back", "/forward", "/reload"].iter().enumerate() {
                    if WebView::button(i as i32).contains(x, y) {
                        self.push(Command::Other(String::from(*cmd)));
                    }
                }
            }
            return false;
        }
        self.editing = None;
        let Some((px, py)) = self.page_point(x, y) else { return false };
        self.push(Command::Other(format!("/down?x={}&y={}", px, py)));
        self.pressed = true;
        true
    }

    pub fn drag_to(&mut self, x: i32, y: i32) {
        let now = crate::pic::ticks();
        if !self.pressed || now == self.last_move {
            return; // ไม่ส่งเกิน 1 ครั้งต่อ tick (100 ครั้ง/วินาที)
        }
        self.last_move = now;
        if let Some((px, py)) = self.page_point(x, y.max(BAR)) {
            self.push(Command::Move(px, py, true));
        }
    }

    pub fn release(&mut self, x: i32, y: i32) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        if let Some((px, py)) = self.page_point(x, y.max(BAR)) {
            self.push(Command::Other(format!("/up?x={}&y={}", px, py)));
        }
    }

    // ล้อเมาส์: lines บวก = เลื่อนลง (1 บรรทัด ≈ 40 พิกเซล แบบ Windows)
    pub fn wheel(&mut self, x: i32, y: i32, lines: i32) {
        if let Some((px, py)) = self.page_point(x, y.max(BAR)) {
            self.push(Command::Other(format!("/wheel?x={}&y={}&dy={}", px, py, lines * 40)));
        }
    }

    pub fn key(&mut self, key: Key) {
        if let Some(text) = &mut self.editing {
            // ข้อความยังถูกเลือกทั้งหมดอยู่: พิมพ์/วาง/ลบ = ล้างของเดิมก่อน, ลูกศร = ยกเลิกการเลือกเฉย ๆ
            let fresh = core::mem::replace(&mut self.fresh, false);
            if fresh && matches!(key, Key::Char(_) | Key::Ctrl('v')) && key != Key::Char('\n') {
                text.clear();
            }
            match key {
                Key::Char('\n') => {
                    let target = text.clone();
                    self.editing = None;
                    if !target.trim().is_empty() {
                        self.open(target.trim());
                    }
                }
                Key::Escape => self.editing = None,
                Key::Char('\u{8}') => {
                    let at = gfx::prev_char(text, text.len());
                    text.truncate(at);
                }
                Key::Ctrl('a') => text.clear(),
                Key::Ctrl('v') => text.push_str(crate::clipboard::get().lines().next().unwrap_or("")),
                Key::Char(c) if c >= ' ' => text.push(c),
                _ => {}
            }
            return;
        }
        let special = |name: &str| Command::Other(format!("/key?k={}", name));
        let command = match key {
            Key::Ctrl('l') => {
                self.editing = Some(crate::http::display_url(&self.url));
                self.fresh = true;
                return;
            }
            Key::Ctrl('r') => Command::Other(String::from("/reload")),
            Key::Ctrl(c) => Command::Other(format!("/key?k={}&m=2", c)),
            Key::Char('\n') => special("Enter"),
            Key::Char('\u{8}') => special("Backspace"),
            Key::Char('\t') => special("Tab"),
            Key::Char(c) => Command::Text(String::from(c)),
            Key::Escape => special("Escape"),
            Key::Delete => special("Delete"),
            Key::Left => special("Left"),
            Key::Right => special("Right"),
            Key::Up => special("Up"),
            Key::Down => special("Down"),
            Key::Home => special("Home"),
            Key::End => special("End"),
            Key::PageUp => special("PageUp"),
            Key::PageDown => special("PageDown"),
            _ => return,
        };
        self.push(command);
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        // แถบบน: ปุ่ม < > ⟳ + ช่องที่อยู่
        c.fill_rect(Rect::new(x, y, self.width, BAR), BAR_BG);
        c.fill_rect(Rect::new(x, y + BAR - 1, self.width, 1), FIELD_LINE);
        for (i, label) in ["<", ">", "R"].iter().enumerate() {
            let b = WebView::button(i as i32);
            let b = Rect::new(x + b.x, y + b.y, b.w, b.h);
            c.fill_rect(b, Rgb(232, 232, 236));
            c.draw_text(b.x + (b.w - 8) / 2, b.y + 4, label, TEXT);
        }
        let f = self.field();
        let f = Rect::new(x + f.x, y + f.y, f.w, f.h);
        c.fill_rect(f, FIELD_BG);
        c.stroke_rect(f, if self.editing.is_some() { FOCUS_LINE } else { FIELD_LINE });
        let shown = match &self.editing {
            Some(text) => format!("{}_", text),
            None if self.url.is_empty() => String::from("Type an address or search words, then Enter"),
            None => crate::http::display_url(&self.url),
        };
        let color = if self.editing.is_none() && self.url.is_empty() { DIM } else { TEXT };
        let shown = if self.fresh && self.editing.is_some() { String::from(shown.trim_end_matches('_')) } else { shown };
        // ยาวเกินช่อง = แสดงท้ายข้อความ (ตอนพิมพ์ต้องเห็นตัวที่พิมพ์ล่าสุด)
        let room = ((f.w - 12) / 8).max(1) as usize;
        let cells = gfx::str_cells(&shown);
        let visible = if cells <= room {
            &shown[..]
        } else if self.editing.is_some() && !self.fresh {
            &shown[gfx::byte_at_cell(&shown, cells - room)..] // ยาวเกินช่องตอนพิมพ์: เห็นท้ายข้อความ (ตัวที่เพิ่งพิมพ์)
        } else {
            &shown[..gfx::byte_at_cell(&shown, room)] // ไม่ได้พิมพ์: เห็นต้นที่อยู่ (ชื่อเว็บ) แบบเบราว์เซอร์ทั่วไป
        };
        if self.fresh && self.editing.is_some() {
            // ทั้งข้อความถูกเลือก: พื้นสีฟ้า ตัวอักษรขาว
            let w = (gfx::str_cells(visible) as i32 * 8).min(f.w - 8);
            c.fill_rect(Rect::new(f.x + 5, f.y + 3, w + 2, 18), FOCUS_LINE);
            c.draw_text(f.x + 6, f.y + 4, visible, Rgb(255, 255, 255));
        } else {
            c.draw_text(f.x + 6, f.y + 4, visible, color);
        }

        // หน้าเว็บ
        let page = Rect::new(x, y + BAR, self.width, self.height - BAR);
        match &self.image {
            // ปกติภาพขนาดเท่าหน้าต่างพอดี (1:1) ถ้าเพิ่งปรับหน้าต่าง draw_image ยืด/หดให้เต็มชั่วคราวจนภาพใหม่มา
            Some(img) => c.draw_image(page, img.width, img.height, &img.pixels),
            None => {
                c.fill_rect(page, PAGE_BG);
                let lines = [
                    format!("Web: pages are drawn by Edge on a helper PC ({})", self.shared.host),
                    String::new(),
                    format!("Status: {}", if self.status.is_empty() { "waiting for the first picture" } else { &self.status }),
                    String::new(),
                    String::from("On the Windows PC run:   python tools\\webhost.py"),
                    String::from("Another PC on your network: run it with --lan and put its address"),
                    String::from("(for example 192.168.1.20:8765) in the file webhost.cfg"),
                ];
                for (i, line) in lines.iter().enumerate() {
                    c.draw_text(page.x + 24, page.y + 24 + i as i32 * (GLYPH_HEIGHT as i32 + 4), line, if i == 0 { TEXT } else { DIM });
                }
            }
        }
        // ปัญหาการเชื่อมต่อระหว่างที่มีภาพแล้ว: แถบเล็กมุมล่าง
        if self.image.is_some() && !self.status.is_empty() {
            let w = text_width(&self.status) + 16;
            let r = Rect::new(page.x, page.bottom() - 22, w.min(page.w), 22);
            c.fill_rect(r, Rgb(255, 244, 206));
            c.draw_text(r.x + 8, r.y + 3, &self.status, TEXT);
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        // ปิดหน้าต่าง = สั่งงานเบื้องหลังหยุด (มันเช็ก should_stop เองแล้วจบ)
        for task in self.tasks.iter().flatten() {
            tasks::detach(*task);
        }
    }
}

// ---------- งานเบื้องหลัง ----------

fn set_status(shared: &Shared, text: &str) {
    let mut status = shared.status.lock();
    if *status != text {
        *status = String::from(text);
    }
}

// ขอภาพใหม่วนไปเรื่อย ๆ: เซิร์ฟเวอร์ตอบ 204 ถ้าภาพไม่เปลี่ยนใน 1 วินาที
fn frame_loop(shared: &Shared) {
    let mut seq: i64 = -1;
    while !tasks::should_stop() {
        let started = crate::pic::ticks();
        match crate::http::get(&format!("http://{}/frame?seq={}", shared.host, seq)) {
            Ok(response) if response.status == 200 => {
                set_status(shared, "");
                if let Some(s) = response.header("x-seq").and_then(|s| s.parse().ok()) {
                    seq = s;
                }
                let url = percent_decode(response.header("x-url").unwrap_or(""));
                let title = percent_decode(response.header("x-title").unwrap_or(""));
                match image::decode(&response.body) {
                    Ok(picture) => *shared.frame.lock() = Some(Frame { image: picture, url, title }),
                    Err(e) => set_status(shared, &format!("bad picture: {}", e)),
                }
                // ไม่เกิน ~12 ภาพต่อวินาที: เว็บที่มีภาพเคลื่อนไหวจะไม่กิน CPU ทั้งหมด
                let spent = crate::pic::ticks() - started;
                if spent < 8 {
                    tasks::sleep(8 - spent);
                }
            }
            Ok(_) => set_status(shared, ""), // 204 = ไม่มีอะไรเปลี่ยน
            Err(e) => {
                set_status(shared, &format!("cannot reach webhost {}: {}", shared.host, e));
                tasks::sleep(100); // ลองใหม่ทุก 1 วินาที
            }
        }
    }
}

fn input_loop(shared: &Shared) {
    while !tasks::should_stop() {
        // ข้างในนี้ถือกุญแจตารางงานอยู่: ห้ามรอกุญแจอื่น และห้ามเรียก tasks:: ใด ๆ (ขอกุญแจเดิมซ้ำ = ค้างทั้งเครื่อง)
        // ไม่ต้องเช็กคำสั่งหยุดตรงนี้ เพราะตื่นทุก tick แล้ววนไปเช็กข้างบนอยู่แล้ว
        tasks::wait_for_work(|| shared.commands.try_lock().map_or(true, |c| !c.is_empty()));
        let command = {
            let mut queue = shared.commands.lock();
            if queue.is_empty() {
                continue;
            }
            queue.remove(0)
        };
        let path = match command {
            Command::Text(t) => format!("/text?t={}", crate::browser::url_encode(&t)),
            Command::Move(x, y, held) => format!("/move?x={}&y={}{}", x, y, if held { "&b=1" } else { "" }),
            Command::Other(p) => p,
        };
        if let Err(e) = crate::http::get(&format!("http://{}{}", shared.host, path)) {
            set_status(shared, &format!("cannot reach webhost {}: {}", shared.host, e));
        }
    }
}

// %E0%B8%81 → ก  (ถอด %XX ทั้งหมด แล้วตีความเป็น UTF-8)
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(core::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
