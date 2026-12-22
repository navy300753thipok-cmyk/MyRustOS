// browser.rs — แอป Web Browser: ช่องพิมพ์ที่อยู่ ปุ่ม Back/Home/Reload หน้าเว็บที่เลื่อนได้ คลิกลิงก์ได้
//
// แนวคิด:
// - การโหลดหน้าเว็บช้า (DNS + TCP + TLS + ดาวน์โหลด อาจหลายวินาที) จึงทำใน "งานเบื้องหลัง" (task)
//   หน้าต่างไม่ค้าง ระหว่างนั้นเลื่อน/พิมพ์/กด Esc ยกเลิกได้
// - งานเบื้องหลังส่งผล (หน้าที่จัดแล้ว) กลับมาทาง "ตู้จดหมาย" (MAILBOX) ที่ล็อกไว้
//   แล้ว browser มาเช็กเป็นระยะใน update() ← รูปแบบ "message passing" ระหว่างงาน
// - ประวัติ (history) = stack ของที่อยู่ที่เคยเปิด ปุ่ม Back = ดึงตัวบนสุดออกแล้วเปิดใหม่

use crate::font::{GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::gfx::{byte_at_cell, next_cluster, prev_char, prev_cluster, str_cells, Canvas, Rect, Rgb};
use crate::html::{self, Page, Style};
use crate::http::{self, Url};
use crate::keyboard::Key;
use crate::spin::SpinLock;
use crate::tasks::{self, Exit, Outcome};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PIXEL_WIDTH: i32 = 800;
pub const PIXEL_HEIGHT: i32 = 600;

const TOOLBAR: i32 = 36;
const STATUS: i32 = 22;
const MARGIN: i32 = 8;
const SCROLLBAR: i32 = 12;
const LINE_HEIGHT: i32 = 18;
const PAGE_TOP: i32 = TOOLBAR;
const SELECTED: Rgb = Rgb(186, 212, 250);

// ตำแหน่งในหน้าเว็บ: (บรรทัดที่เท่าไรของทั้งหน้า, ช่องบนจอนับจากขอบซ้าย) ไม่ขึ้นกับการเลื่อนหน้า
type PagePos = (usize, usize);
// จำนวนตัวอักษรต่อบรรทัดของหน้าเว็บ (ฟอนต์กว้าง 8 พิกเซลทุกตัว)
const COLS: usize = ((PIXEL_WIDTH - 2 * MARGIN - SCROLLBAR) / GLYPH_WIDTH as i32) as usize; // ตอนเปิด (ปรับตามขนาดหน้าต่าง)

const BACK: Rect = Rect { x: 6, y: 6, w: 28, h: 24 };
const HOME: Rect = Rect { x: 38, y: 6, w: 28, h: 24 };
const RELOAD: Rect = Rect { x: 70, y: 6, w: 28, h: 24 };

const TOOLBAR_BG: Rgb = Rgb(232, 234, 238);
const BUTTON: Rgb = Rgb(250, 250, 252);
const BUTTON_EDGE: Rgb = Rgb(180, 184, 192);
const PAGE_BG: Rgb = Rgb(255, 255, 255);
const TEXT: Rgb = Rgb(28, 28, 32);
const HEADING: Rgb = Rgb(20, 40, 90);
const LINK: Rgb = Rgb(20, 70, 200);
const CODE: Rgb = Rgb(150, 40, 40);
const ITALIC: Rgb = Rgb(70, 70, 110);
const DIM: Rgb = Rgb(130, 130, 140);
const STATUS_BG: Rgb = Rgb(240, 240, 242);
const ERROR: Rgb = Rgb(190, 30, 30);
const ACCENT: Rgb = Rgb(53, 132, 228);

pub const HOME_PAGE: &str = "about:home";

// หน้าแรกที่ฝังมาในตัว OS (ไม่ต้องใช้เน็ต)
const HOME_HTML: &str = r#"<title>Home</title>
<h1>My Rust OS Browser</h1>
<p>Type an address in the bar above and press <b>Enter</b>. Typing plain words searches the web with
FrogFind (a search engine made for old computers). Click a blue link to follow it.</p>
<h2>Try these</h2>
<ul>
<li><a href="http://info.cern.ch/hypertext/WWW/TheProject.html">The first website ever</a> - CERN, 1991 (HTTP)</li>
<li><a href="https://en.wikipedia.org/wiki/Operating_system">Wikipedia: Operating system</a> (HTTPS)</li>
<li><a href="https://en.wikipedia.org/wiki/Rust_(programming_language)">Wikipedia: Rust (programming language)</a></li>
<li><a href="http://frogfind.com/">FrogFind</a> - search the web, pages come back as simple text</li>
<li><a href="https://example.com/">example.com</a></li>
<li><a href="http://neverssl.com/">neverssl.com</a></li>
</ul>
<h2>Keys</h2>
<ul>
<li><b>Up/Down, PageUp/PageDown, Space, Home/End</b> - scroll</li>
<li><b>Backspace</b> - go back,  <b>Ctrl+L</b> - type an address,  <b>Ctrl+R</b> - reload,  <b>Esc</b> - stop loading</li>
<li>Saved files open too: type <code>file:NAME.html</code> (save pages with <code>wget</code> in the Terminal)</li>
</ul>
<h2>What works</h2>
<p>HTTP and HTTPS (TLS 1.2/1.3 with certificate checks, using the rustls library), redirects, headings, bold,
lists, links, simple tables. No JavaScript, CSS or pictures, so modern sites look plain and some do not work.</p>
"#;

// ---------- ตู้จดหมายระหว่างงานโหลดกับหน้าต่าง ----------

struct Loaded {
    url: String,
    page: Page,
    info: String,
    source: Arc<Source>,
}

// ต้นฉบับของหน้า เก็บไว้จัดหน้าใหม่ตอนหน้าต่างเปลี่ยนความกว้าง
// Arc = ตัวชี้ที่นับจำนวนผู้ใช้ (Atomic Reference Count): ส่งให้งานเบื้องหลังใช้ร่วมได้โดยไม่ต้องก๊อปข้อความ 2 MB
enum Source {
    Html(String, Option<Url>),
    Text(String),
}

impl Source {
    fn len(&self) -> usize {
        match self {
            Source::Html(t, _) | Source::Text(t) => t.len(),
        }
    }

    fn lay_out(&self, cols: usize) -> Page {
        match self {
            Source::Html(text, base) => html::layout_html(text, base.as_ref(), cols),
            Source::Text(text) => html::layout_text(text, cols),
        }
    }
}

static MAILBOX: SpinLock<Vec<(u32, Result<Loaded, String>)>> = SpinLock::new(Vec::new());
static NEXT_TICKET: AtomicU32 = AtomicU32::new(1);

// งานเบื้องหลัง: ดึงหน้าเว็บแล้วจัดหน้าให้เสร็จ (การจัดหน้าก็ใช้เวลา จึงทำในงานนี้ด้วย)
fn load(address: &str, cols: usize) -> Result<Loaded, String> {
    let start = crate::pic::ticks();
    let response = http::get(address)?;
    let base = Url::parse(&response.url).ok();
    let content_type = response.content_type().to_ascii_lowercase();
    let text = String::from_utf8_lossy(&response.body).into_owned();
    let source = if content_type.contains("html") || content_type.is_empty() && text.trim_start().starts_with('<') {
        Source::Html(text, base)
    } else if content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") {
        Source::Text(text)
    } else {
        let note = format!(
            "<h2>Cannot show this file</h2><p>It is <b>{}</b> ({} bytes). This browser shows only text and HTML. \
             Use <code>wget {}</code> in the Terminal to save it.</p>",
            content_type,
            response.body.len(),
            response.url
        );
        Source::Html(note, None)
    };
    let page = source.lay_out(cols);
    let seconds = (crate::pic::ticks() - start) as f32 / 100.0;
    let mut info = format!("{} {} - {} KB - {:.1} s", response.status, response.reason, (response.body.len() + 1023) / 1024, seconds);
    if response.url.starts_with("https://") {
        info.push_str(" - secure (TLS)");
    }
    if response.truncated {
        info.push_str(" - page cut at 4 MB");
    }
    Ok(Loaded { url: response.url, page, info, source: Arc::new(source) })
}

struct Loading {
    task: u32,
    ticket: u32,
    address: String,
    remember: bool, // เปิดเสร็จแล้วต้องเก็บหน้าปัจจุบันลงประวัติไหม (Back ไม่ต้อง)
    started: u64,
    cols: usize,    // จัดหน้าด้วยความกว้างเท่าไร
}

pub struct Browser {
    address: String, // ข้อความในช่องที่อยู่
    cursor: usize,
    editing: bool,     // กำลังพิมพ์ในช่องที่อยู่
    select_all: bool,  // พิมพ์ตัวแรกแล้วแทนที่ทั้งหมด (หลังคลิกช่อง/Ctrl+L)
    current: String,   // ที่อยู่ของหน้าที่แสดงอยู่
    page: Page,
    scroll: usize,     // บรรทัดบนสุดที่เห็น
    history: Vec<String>,
    loading: Option<Loading>,
    status: String,
    status_error: bool,
    shown_seconds: u64,
    source: Arc<Source>,
    cols: usize,              // ความกว้างที่ควรเป็นตามขนาดหน้าต่าง (ช่องตัวอักษร)
    page_cols: usize,         // ความกว้างที่หน้าปัจจุบันจัดไว้จริง
    width: i32,               // ขนาดพื้นที่วาด (พิกเซล)
    height: i32,
    resized_at: Option<u64>,  // เพิ่งเปลี่ยนความกว้าง: รอนิ่ง 0.15 วินาทีค่อยจัดหน้าใหม่
    relayout: Option<(u32, u32)>, // งานจัดหน้าใหม่ที่กำลังทำ (task, ticket)
    selection: Option<(PagePos, PagePos)>, // ลากเมาส์เลือกข้อความในหน้าเว็บ: (จุดกด, จุดปัจจุบัน)
    image_task: Option<u32>, // งานเบื้องหลังที่กำลังโหลดรูปของหน้านี้
    image_gen: u32,          // รุ่นของที่เก็บรูปตอนจัดหน้าล่าสุด (มีรูปใหม่ = จัดหน้าใหม่)
    image_layout_at: u64,
}

impl Browser {
    pub fn new(address: Option<String>) -> Browser {
        let mut browser = Browser {
            address: String::new(),
            cursor: 0,
            editing: true,
            select_all: false,
            current: String::new(),
            page: html::layout_html("", None, COLS),
            scroll: 0,
            history: Vec::new(),
            loading: None,
            status: String::new(),
            status_error: false,
            shown_seconds: 0,
            source: Arc::new(Source::Text(String::new())),
            cols: COLS,
            page_cols: COLS,
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
            resized_at: None,
            relayout: None,
            selection: None,
            image_task: None,
            image_gen: crate::image::generation(),
            image_layout_at: 0,
        };
        browser.navigate(address.as_deref().unwrap_or(HOME_PAGE), false);
        if address.is_some() {
            browser.editing = false;
        } else {
            browser.select_all = true; // หน้าแรก: พิมพ์ได้เลย ตัวแรกแทนที่ "about:home"
        }
        browser
    }

    // ---------- เปิดหน้า ----------

    fn navigate(&mut self, input: &str, remember: bool) {
        let input = input.trim();
        self.stop();
        // หน้าในตัว
        if input.is_empty() || input.eq_ignore_ascii_case(HOME_PAGE) {
            let source = Source::Html(String::from(HOME_HTML), None);
            let page = source.lay_out(self.cols);
            self.show(String::from(HOME_PAGE), page, String::from("built-in page"), remember, Arc::new(source));
            return;
        }
        // ไฟล์ในเครื่อง: file:ชื่อ หรือพิมพ์ชื่อไฟล์ที่มีอยู่ตรง ๆ
        let file = input.strip_prefix("file:").map(|n| n.trim_start_matches('/'));
        let file = file.or_else(|| if crate::fs::FS.lock().exists(input) { Some(input) } else { None });
        if let Some(name) = file {
            let data = crate::fs::read_any(name);
            match data {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let source = if name.ends_with(".html") || name.ends_with(".htm") { Source::Html(text, None) } else { Source::Text(text) };
                    let page = source.lay_out(self.cols);
                    let info = format!("local file, {} bytes", bytes.len());
                    self.show(format!("file:{}", name), page, info, remember, Arc::new(source));
                }
                Err(e) => self.fail(format!("file:{}: {}", name, e)),
            }
            return;
        }
        // คำธรรมดา (มีช่องว่าง หรือไม่มีจุดเลย) = ค้นหาด้วย FrogFind
        let looks_like_address = input.contains("://") || (input.contains('.') && !input.contains(' ')) || input.starts_with("localhost");
        let target = if looks_like_address { String::from(input) } else { format!("http://frogfind.com/?q={}", url_encode(input)) };
        if let Err(e) = crate::net::require_ready() {
            self.fail(String::from(e));
            return;
        }
        let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
        let job_target = target.clone();
        let cols = self.cols;
        let spawned = tasks::spawn("browser", true, move || {
            let result = load(&job_target, cols);
            let mut mailbox = MAILBOX.lock();
            if mailbox.len() >= 8 {
                let _ = mailbox.remove(0); // ไม่มีใครมารับ (หน้าต่างปิดไปแล้ว) ทิ้งของเก่า
            }
            mailbox.push((ticket, result));
            String::new()
        });
        match spawned {
            Some(task) => {
                self.loading = Some(Loading { task, ticket, address: target.clone(), remember, started: crate::pic::ticks(), cols });
                self.address = http::display_url(&target);
                self.cursor = self.address.len();
                self.editing = false;
                self.status = format!("Loading {} ...", self.address);
                self.status_error = false;
            }
            None => self.fail(String::from("too many tasks running, close something first")),
        }
    }

    fn show(&mut self, url: String, page: Page, info: String, remember: bool, source: Arc<Source>) {
        self.source = source;
        self.relayout = None;
        self.page_cols = self.cols;
        if remember && !self.current.is_empty() {
            self.history.push(core::mem::take(&mut self.current));
        }
        self.address = http::display_url(&url); // ช่องที่อยู่แสดงภาษาไทยแทน %E0%B8...
        self.current = url;
        self.cursor = self.address.len();
        self.page = page;
        self.selection = None;
        self.scroll = 0;
        self.start_images();
        self.status = if self.page.title.is_empty() { info } else { format!("{}  |  {}", self.page.title, info) };
        self.status_error = false;
    }

    fn fail(&mut self, message: String) {
        self.status = message;
        self.status_error = true;
        self.loading = None;
    }

    // หยุดการโหลดที่ค้างอยู่ (ถ้ามี)
    fn stop(&mut self) {
        if let Some(loading) = self.loading.take() {
            tasks::detach(loading.task); // บอกงานให้หยุด และให้ระบบล้างเองเมื่อจบ
        }
    }

    fn back(&mut self) {
        if let Some(previous) = self.history.pop() {
            self.navigate(&previous, false);
        }
    }

    fn reload(&mut self) {
        let current = self.current.clone();
        if !current.is_empty() {
            let keep = self.scroll;
            self.navigate(&current, false);
            if self.loading.is_none() {
                self.scroll = keep.min(self.max_scroll());
            }
        }
    }

    // desktop เรียกทุกรอบ: งานโหลด/จัดหน้าเสร็จหรือยัง คืน true ถ้าต้องวาดใหม่
    pub fn update(&mut self, now: u64) -> bool {
        let relaid = self.update_relayout(now);
        let pictures = self.update_images(now);
        self.update_loading(now) || relaid || pictures
    }

    // ---------- เปลี่ยนขนาดหน้าต่าง ----------

    fn page_bottom(&self) -> i32 {
        self.height - STATUS
    }

    fn address_rect(&self) -> Rect {
        Rect::new(104, 6, self.width - 104 - 48, 24)
    }

    fn go_rect(&self) -> Rect {
        Rect::new(self.width - 42, 6, 36, 24)
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w.max(280);
        self.height = h.max(140);
        let cols = (((self.width - 2 * MARGIN - SCROLLBAR) / GLYPH_WIDTH as i32).max(20)) as usize;
        if cols != self.cols {
            self.cols = cols;
            self.resized_at = Some(crate::pic::ticks());
        }
        self.scroll = self.scroll.min(self.max_scroll());
    }

    fn update_relayout(&mut self, now: u64) -> bool {
        let mut changed = false;
        if let Some(at) = self.resized_at {
            // รอให้หยุดลากก่อน (0.15 วินาที) ไม่งั้นจัดหน้าซ้ำทุกพิกเซลที่ลาก
            if now - at >= 15 && self.relayout.is_none() {
                self.resized_at = None;
                self.start_relayout();
                changed = true;
            }
        }
        if let Some((task, ticket)) = self.relayout {
            match tasks::collect(task) {
                Outcome::Running => {}
                _ => {
                    self.relayout = None;
                    let result = {
                        let mut mailbox = MAILBOX.lock();
                        mailbox.iter().position(|(t, _)| *t == ticket).map(|i| mailbox.remove(i).1)
                    };
                    // ผลของหน้าเดิมเท่านั้น (ระหว่างนั้นผู้ใช้อาจเปิดหน้าอื่นไปแล้ว)
                    if let Some(Ok(loaded)) = result {
                        if Arc::ptr_eq(&loaded.source, &self.source) {
                            self.set_page(loaded.page);
                        }
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    // จัดหน้าใหม่ตามความกว้างปัจจุบัน: หน้าเล็กทำเลย หน้าใหญ่ (เช่น Wikipedia 2 MB) ส่งไปทำในงานเบื้องหลัง
    // จะได้ไม่ทำให้ desktop สะดุด
    fn start_relayout(&mut self) {
        if self.page_cols == self.cols {
            return;
        }
        self.relayout_now();
    }

    // จัดหน้าใหม่แม้ความกว้างเท่าเดิม (เช่น รูปโหลดเสร็จ ต้องจองที่ให้รูป)
    fn relayout_now(&mut self) {
        if self.source.len() < 64 * 1024 {
            let page = self.source.lay_out(self.cols);
            self.set_page(page);
            return;
        }
        let source = self.source.clone(); // clone ของ Arc = เพิ่มตัวนับ ไม่ได้ก๊อปข้อความ
        let cols = self.cols;
        let url = self.current.clone();
        let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
        let spawned = tasks::spawn("layout", true, move || {
            let page = source.lay_out(cols);
            let loaded = Loaded { url, page, info: String::new(), source };
            let mut mailbox = MAILBOX.lock();
            if mailbox.len() >= 8 {
                let _ = mailbox.remove(0);
            }
            mailbox.push((ticket, Ok(loaded)));
            String::new()
        });
        if let Some(task) = spawned {
            self.relayout = Some((task, ticket));
        }
    }

    // ---------- รูปในหน้าเว็บ ----------

    // โหลดรูปที่หน้านี้ต้องการในงานเบื้องหลัง "images" (ทีละรูป ถอดแล้วย่อไม่เกิน 800x800 ใส่ที่เก็บรูป)
    fn start_images(&mut self) {
        if let Some(task) = self.image_task.take() {
            tasks::detach(task); // รูปของหน้าก่อน: เลิกโหลด
        }
        if self.page.images.is_empty() {
            return;
        }
        let urls = self.page.images.clone();
        self.image_task = tasks::spawn("images", true, move || {
            let mut loaded = 0;
            for url in &urls {
                if tasks::should_stop() {
                    break;
                }
                if crate::image::cached(url).is_some() {
                    continue;
                }
                let picture = match http::get(url) {
                    Ok(response) if response.status == 200 => crate::image::decode(&response.body).ok(),
                    _ => None,
                };
                let picture = picture.map(|p| crate::image::shrink(p, 800, 800));
                loaded += picture.is_some() as usize;
                crate::image::remember(url.clone(), picture);
            }
            format!("{} of {} pictures", loaded, urls.len())
        });
    }

    // มีรูปใหม่เข้าที่เก็บ: จัดหน้าใหม่ (ไม่เกินครั้งละ 0.5 วินาที ไม่งั้นหน้ากระตุกทุกรูป)
    fn update_images(&mut self, now: u64) -> bool {
        if let Some(task) = self.image_task {
            if !matches!(tasks::collect(task), Outcome::Running) {
                self.image_task = None;
            }
        }
        let generation = crate::image::generation();
        if generation == self.image_gen || self.loading.is_some() || self.relayout.is_some() {
            return false;
        }
        if self.image_task.is_some() && now - self.image_layout_at < 50 {
            return false;
        }
        self.image_gen = generation;
        self.image_layout_at = now;
        self.relayout_now();
        true
    }

    // เปลี่ยนเป็นหน้าที่จัดใหม่ พยายามให้อยู่ตำแหน่งเดิม (สัดส่วนเดิมของความยาวหน้า)
    fn set_page(&mut self, page: Page) {
        let old_total = self.page.lines.len().max(1);
        let fraction = self.scroll as f32 / old_total as f32;
        self.page = page;
        self.selection = None; // บรรทัดเปลี่ยนหมดแล้ว ส่วนที่เลือกไว้ไม่ตรงอีก
        self.page_cols = self.cols;
        self.scroll = ((fraction * self.page.lines.len() as f32) as usize).min(self.max_scroll());
    }

    fn update_loading(&mut self, now: u64) -> bool {
        let Some(loading) = &self.loading else { return false };
        let (task, ticket) = (loading.task, loading.ticket);
        match tasks::collect(task) {
            Outcome::Running => {
                // นับวินาทีบนแถบสถานะระหว่างรอ
                let seconds = (now - loading.started) / 100;
                if seconds != self.shown_seconds {
                    self.shown_seconds = seconds;
                    self.status = format!("Loading {} ... {} s  (Esc stops)", loading.address, seconds);
                    return true;
                }
                false
            }
            Outcome::Ended { exit, note, .. } => {
                let loading = self.loading.take().unwrap();
                let result = {
                    let mut mailbox = MAILBOX.lock();
                    mailbox.iter().position(|(t, _)| *t == ticket).map(|i| mailbox.remove(i).1)
                };
                match (exit, result) {
                    (_, Some(Ok(loaded))) => {
                        let laid_out = loading.cols;
                        self.show(loaded.url, loaded.page, loaded.info, loading.remember, loaded.source);
                        self.page_cols = laid_out;
                        if laid_out != self.cols {
                            self.resized_at = Some(now); // หน้าต่างเปลี่ยนขนาดระหว่างโหลด: จัดหน้าใหม่
                        }
                    }
                    (_, Some(Err(e))) => self.fail(e),
                    (Exit::Crashed, None) => self.fail(format!("the loader crashed: {}", note.as_str())),
                    (_, None) => self.fail(String::from("stopped")),
                }
                true
            }
            Outcome::NotFound => {
                self.loading = None;
                true
            }
        }
    }

    // ---------- เลื่อนหน้า ----------

    fn visible_lines(&self) -> usize {
        ((self.page_bottom() - PAGE_TOP - 8) / LINE_HEIGHT) as usize
    }

    fn max_scroll(&self) -> usize {
        self.page.lines.len().saturating_sub(self.visible_lines() / 2)
    }

    // ล้อเมาส์ (desktop เรียก) ลบ = ขึ้น
    pub fn wheel(&mut self, lines: isize) {
        self.scroll_by(lines);
    }

    fn scroll_by(&mut self, lines: isize) {
        let target = (self.scroll as isize + lines).max(0) as usize;
        self.scroll = target.min(self.max_scroll());
    }

    // ---------- แป้นพิมพ์ ----------

    pub fn key(&mut self, key: Key) {
        let page = self.visible_lines() as isize - 2;
        match key {
            Key::Up => self.scroll_by(-3),
            Key::Down => self.scroll_by(3),
            Key::PageUp => self.scroll_by(-page),
            Key::PageDown => self.scroll_by(page),
            Key::Ctrl('l') => {
                self.editing = true;
                self.select_all = true;
                self.cursor = self.address.len();
            }
            Key::Ctrl('r') => self.reload(),
            Key::Ctrl('c') if !self.editing && self.selected_text().is_some() => {
                // มีข้อความที่เลือกในหน้าเว็บ: คัดลอกข้อความนั้น
                let text = self.selected_text().unwrap_or_default();
                self.status = format!("Copied {} characters", text.chars().count());
                self.status_error = false;
                crate::clipboard::set(&text);
            }
            Key::Ctrl('a') if !self.editing => {
                // เลือกทั้งหน้า
                let last = self.page.lines.len().saturating_sub(1);
                self.selection = Some(((0, 0), (last, usize::MAX)));
            }
            Key::Ctrl('c') => {
                // คัดลอกที่อยู่ (กำลังพิมพ์ = ข้อความในช่อง, ดูหน้าเว็บ = ที่อยู่ของหน้านี้)
                let text = if self.editing { self.address.clone() } else { http::display_url(&self.current) };
                crate::clipboard::set(&text);
                self.status = String::from("Address copied");
                self.status_error = false;
            }
            Key::Ctrl('v') => {
                // วางลงช่องที่อยู่ (บรรทัดแรก ไม่เอาช่องว่างหัวท้าย)
                let text = crate::clipboard::get();
                let text = text.lines().next().unwrap_or("").trim();
                if !self.editing || self.select_all {
                    self.address.clear();
                    self.cursor = 0;
                    self.select_all = false;
                }
                self.editing = true;
                for c in text.chars().filter(|c| !c.is_control()) {
                    if self.address.len() >= 500 {
                        break;
                    }
                    self.address.insert(self.cursor, c);
                    self.cursor += c.len_utf8();
                }
            }
            Key::Ctrl('a') if self.editing => {
                self.select_all = true;
                self.cursor = self.address.len();
            }
            Key::Escape => {
                if self.loading.is_some() {
                    self.stop();
                    self.status = String::from("stopped");
                    self.status_error = true;
                } else {
                    self.editing = false;
                    self.address = self.current.clone();
                    self.cursor = self.address.len();
                }
            }
            _ if self.editing => self.edit_address(key),
            Key::Char(' ') => self.scroll_by(page),
            Key::Char('\u{8}') => self.back(),
            Key::Home => self.scroll = 0,
            Key::End => self.scroll = self.max_scroll(),
            Key::Char(c) if !c.is_control() && !c.is_whitespace() => {
                // เริ่มพิมพ์ตอนดูหน้าเว็บ = พิมพ์ที่อยู่ใหม่ (หรือคำค้น ภาษาไทยก็ได้)
                self.editing = true;
                self.address.clear();
                self.address.push(c);
                self.cursor = c.len_utf8();
            }
            _ => {}
        }
    }

    fn edit_address(&mut self, key: Key) {
        if self.select_all {
            self.select_all = false;
            if let Key::Char(c) = key {
                if c != '\n' {
                    self.address.clear();
                    self.cursor = 0;
                }
            }
        }
        match key {
            Key::Char('\n') => {
                let address = self.address.clone();
                self.navigate(&address, true);
            }
            Key::Char('\u{8}') => {
                if self.cursor > 0 {
                    self.cursor = prev_char(&self.address, self.cursor);
                    self.address.remove(self.cursor);
                }
            }
            Key::Delete => {
                if self.cursor < self.address.len() {
                    let end = next_cluster(&self.address, self.cursor);
                    self.address.replace_range(self.cursor..end, "");
                }
            }
            Key::Left => self.cursor = prev_cluster(&self.address, self.cursor),
            Key::Right => self.cursor = next_cluster(&self.address, self.cursor),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.address.len(),
            Key::Char(c) if !c.is_control() && self.address.len() < 500 => {
                self.address.insert(self.cursor, c);
                self.cursor += c.len_utf8(); // cursor เป็นเลขไบต์ ตัวไทยกิน 3 ไบต์
            }
            _ => {}
        }
    }

    // ---------- เมาส์ ----------

    // คืน true = กดลงบนเนื้อหน้าเว็บ (ไม่ใช่ลิงก์) desktop จะส่งการลากมาที่ drag_to เพื่อเลือกข้อความ
    pub fn click(&mut self, x: i32, y: i32) -> bool {
        self.selection = None;
        if y >= PAGE_TOP && y < self.page_bottom() && x < self.width - SCROLLBAR && self.link_at(x, y).is_none() {
            self.editing = false;
            if let Some(pos) = self.page_pos(x, y) {
                self.selection = Some((pos, pos));
            }
            return true;
        }
        self.click_controls(x, y);
        false
    }

    // ลากเลือก: ลากเลยขอบบน/ล่างของหน้า = เลื่อนหน้าตามไปด้วย
    pub fn drag_to(&mut self, x: i32, y: i32) {
        let Some((anchor, _)) = self.selection else { return };
        if y < PAGE_TOP {
            self.scroll_by(-1);
        } else if y >= self.page_bottom() {
            self.scroll_by(1);
        }
        let y = y.clamp(PAGE_TOP + 4, self.page_bottom() - 1);
        if let Some(pos) = self.page_pos(x, y) {
            self.selection = Some((anchor, pos));
        }
    }

    // ตำแหน่งบนจอ → (บรรทัด, ช่อง) ในหน้า ไล่บรรทัดที่เห็นแบบเดียวกับตอนวาด
    fn page_pos(&self, x: i32, y: i32) -> Option<PagePos> {
        let mut line_y = PAGE_TOP + 4;
        let mut last = None;
        for (i, line) in self.page.lines.iter().enumerate().skip(self.scroll) {
            let height = LINE_HEIGHT * line.scale;
            if line_y + height > self.page_bottom() {
                break;
            }
            // ปัดครึ่งช่อง: กดค่อนไปทางขวาของตัวอักษร = เริ่มหลังตัวนั้น (แบบโปรแกรมทั่วไป)
            let col = ((x - MARGIN + GLYPH_WIDTH as i32 / 2) / GLYPH_WIDTH as i32).max(0) as usize;
            if y < line_y + height {
                return Some((i, col));
            }
            last = Some((i, usize::MAX)); // ใต้บรรทัดสุดท้าย = ท้ายบรรทัดนั้น
            line_y += height;
        }
        last
    }

    // ส่วนที่เลือก (ต้น, ท้าย) เรียงแล้ว ว่าง = None
    fn selected(&self) -> Option<(PagePos, PagePos)> {
        let (a, b) = self.selection?;
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if start == end { None } else { Some((start, end)) }
    }

    // ช่วงช่องที่เลือกในบรรทัด i (ซ้าย, ขวา) ขวาเป็น usize::MAX ได้ = ถึงท้ายบรรทัด
    fn selected_cols(&self, i: usize) -> Option<(usize, usize)> {
        let (start, end) = self.selected()?;
        if i < start.0 || i > end.0 {
            return None;
        }
        let left = if i == start.0 { start.1 } else { 0 };
        let right = if i == end.0 { end.1 } else { usize::MAX };
        Some((left, right))
    }

    fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selected()?;
        let mut out = String::new();
        for i in start.0..=end.0.min(self.page.lines.len().saturating_sub(1)) {
            let (left, right) = self.selected_cols(i)?;
            let line = &self.page.lines[i];
            let mut at = left; // ช่องที่เขียนถึงแล้ว (ช่องว่างระหว่าง span = เติมเว้นวรรค)
            let mut spans: Vec<&html::Span> = line.spans.iter().collect();
            spans.sort_by_key(|s| s.col);
            for span in spans {
                let scale = if span.style.heading == 1 { line.scale as usize } else { 1 };
                let mut col = span.col;
                for &g in &span.text {
                    if crate::gfx::is_combining(g) {
                        // สระบน/ล่าง วรรณยุกต์: ไปกับตัวก่อนหน้า (ถ้าตัวนั้นถูกเลือก)
                        if col > left && col <= right {
                            out.push(crate::gfx::glyph_char(g));
                        }
                        continue;
                    }
                    if col >= left && col < right {
                        while at < col {
                            out.push(' ');
                            at += 1;
                        }
                        out.push(crate::gfx::glyph_char(g));
                        at = col + scale;
                    }
                    col += scale;
                }
            }
            if i != end.0 {
                out.push('\n');
            }
        }
        if out.trim().is_empty() { None } else { Some(out) }
    }

    fn click_controls(&mut self, x: i32, y: i32) {
        if BACK.contains(x, y) {
            self.back();
        } else if HOME.contains(x, y) {
            self.navigate(HOME_PAGE, true);
        } else if RELOAD.contains(x, y) {
            self.reload();
        } else if self.go_rect().contains(x, y) {
            let address = self.address.clone();
            self.navigate(&address, true);
        } else if self.address_rect().contains(x, y) {
            self.editing = true;
            self.select_all = true;
            self.cursor = self.address.len();
        } else if y >= PAGE_TOP && y < self.page_bottom() {
            self.editing = false;
            if x >= self.width - SCROLLBAR {
                // คลิกที่แถบเลื่อน: เหนือปุ่มเลื่อน = ขึ้นหนึ่งหน้า, ใต้ = ลงหนึ่งหน้า
                let (thumb_top, thumb_height) = self.thumb();
                let page = self.visible_lines() as isize - 2;
                if y < thumb_top {
                    self.scroll_by(-page);
                } else if y > thumb_top + thumb_height {
                    self.scroll_by(page);
                }
            } else if let Some(link) = self.link_at(x, y) {
                self.selection = None;
                match self.page.links.get(link as usize).cloned().flatten() {
                    Some(target) => self.navigate(&target, true),
                    None => {
                        self.status = String::from("this kind of link cannot be opened here");
                        self.status_error = true;
                    }
                }
            }
        }
    }

    // หาลิงก์ใต้ตำแหน่งที่คลิก: ไล่บรรทัดที่เห็นแบบเดียวกับตอนวาด
    fn link_at(&self, x: i32, y: i32) -> Option<u32> {
        let mut line_y = PAGE_TOP + 4;
        for line in self.page.lines.iter().skip(self.scroll) {
            let height = LINE_HEIGHT * line.scale;
            if line_y + height > self.page_bottom() {
                break;
            }
            if y >= line_y && y < line_y + height {
                let col = ((x - MARGIN) / GLYPH_WIDTH as i32).max(0) as usize;
                let scale = line.scale as usize;
                return line.spans.iter().find_map(|span| {
                    let end = span.col + crate::gfx::cells(&span.text) * if span.style.heading == 1 { scale } else { 1 };
                    if col >= span.col && col < end { span.style.link } else { None }
                });
            }
            line_y += height;
        }
        None
    }

    fn thumb(&self) -> (i32, i32) {
        let track = self.page_bottom() - PAGE_TOP;
        let total = self.page.lines.len().max(1) as i32;
        let visible = self.visible_lines() as i32;
        if total <= visible {
            return (PAGE_TOP, track);
        }
        let height = (track * visible / total).max(20);
        let top = PAGE_TOP + (track - height) * self.scroll as i32 / self.max_scroll().max(1) as i32;
        (top, height)
    }

    // ---------- วาด ----------

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, focused: bool) {
        // แถบเครื่องมือ
        c.fill_rect(Rect::new(x, y, self.width, TOOLBAR), TOOLBAR_BG);
        let can_back = !self.history.is_empty();
        button(c, x, y, BACK, &[0x11], if can_back { TEXT } else { DIM }); // ◄
        button(c, x, y, HOME, &[0x7F], TEXT); // ⌂ (รูปบ้านในฟอนต์ CP437)
        button(c, x, y, RELOAD, b"R", TEXT);
        button(c, x, y, self.go_rect(), b"Go", TEXT);

        let field = Rect::new(x + self.address_rect().x, y + self.address_rect().y, self.address_rect().w, self.address_rect().h);
        c.fill_rect(field, PAGE_BG);
        c.stroke_rect(field, if self.editing && focused { ACCENT } else { BUTTON_EDGE });
        let room = ((self.address_rect().w - 12) / GLYPH_WIDTH as i32) as usize;
        // ที่อยู่ยาวกว่าช่อง: เลื่อนให้เห็นตำแหน่งเคอร์เซอร์
        let cursor_cell = str_cells(&self.address[..self.cursor]);
        let first = cursor_cell.saturating_sub(room);
        let shown = &self.address[byte_at_cell(&self.address, first)..byte_at_cell(&self.address, first + room)];
        let text_y = field.y + (field.h - GLYPH_HEIGHT as i32) / 2;
        if self.select_all && self.editing {
            c.fill_rect(Rect::new(field.x + 5, text_y, crate::gfx::text_width(shown), GLYPH_HEIGHT as i32), Rgb(190, 215, 250));
        }
        let secure = self.address.starts_with("https://");
        c.draw_text(field.x + 6, text_y, shown, if secure && !self.editing { Rgb(20, 120, 50) } else { TEXT });
        if self.editing && focused {
            let cx = field.x + 6 + ((cursor_cell - first) * GLYPH_WIDTH) as i32;
            c.fill_rect(Rect::new(cx, text_y, 2, GLYPH_HEIGHT as i32), TEXT);
        }

        // หน้าเว็บ
        let area = Rect::new(x, y + PAGE_TOP, self.width, self.page_bottom() - PAGE_TOP);
        let page_bg = self.page.background.unwrap_or(PAGE_BG);
        c.fill_rect(area, page_bg);
        let mut line_y = y + PAGE_TOP + 4;
        let last_selected = self.selected().map(|(_, end)| end.0);
        for (index, line) in self.page.lines.iter().enumerate().skip(self.scroll) {
            let height = LINE_HEIGHT * line.scale;
            if line_y + height > y + self.page_bottom() {
                break;
            }
            if line.rule {
                c.fill_rect(Rect::new(x + MARGIN, line_y + height / 2, self.width - 2 * MARGIN - SCROLLBAR, 1), BUTTON_EDGE);
            }
            // พื้นสีฟ้าใต้ข้อความที่เลือก (ถึงท้ายข้อความของบรรทัด +1 ช่องแทนขึ้นบรรทัดใหม่ ไม่เลยไปทั้งจอ)
            if let Some((left, right)) = self.selected_cols(index) {
                let line_end = line.spans.iter().map(|s| s.col + crate::gfx::cells(&s.text) * if s.style.heading == 1 { line.scale as usize } else { 1 }).max().unwrap_or(0);
                let right = right.min(line_end + if Some(index) != last_selected { 1 } else { 0 });
                if right > left {
                    c.fill_rect(Rect::new(x + MARGIN + (left * GLYPH_WIDTH) as i32, line_y, ((right - left) * GLYPH_WIDTH) as i32, height), SELECTED);
                }
            }
            // รูป: วาดทั้งรูปครั้งเดียวจากบรรทัดแรกของรูปที่มองเห็น (clip ตัดส่วนนอกหน้าทิ้ง)
            if let Some(im) = &line.image {
                if im.row == 0 || index == self.scroll {
                    let top = line_y - (im.row * html::IMAGE_ROW) as i32;
                    let dest = Rect::new(x + MARGIN + (im.col * GLYPH_WIDTH) as i32, top, im.width as i32, im.height as i32);
                    let old = c.clip();
                    c.set_clip(old.intersect(Rect::new(x, y + PAGE_TOP, self.width - SCROLLBAR, self.page_bottom() - PAGE_TOP)));
                    c.draw_image(dest, im.picture.width, im.picture.height, &im.picture.pixels);
                    c.set_clip(old);
                }
            }
            for span in &line.spans {
                draw_span(c, x + MARGIN, line_y, line.scale, span.col, &span.text, span.style, page_bg);
            }
            line_y += height;
        }

        // แถบเลื่อน
        let track = Rect::new(x + self.width - SCROLLBAR, y + PAGE_TOP, SCROLLBAR, self.page_bottom() - PAGE_TOP);
        c.fill_rect(track, Rgb(238, 238, 240));
        let (thumb_top, thumb_height) = self.thumb();
        c.fill_rect(Rect::new(track.x + 2, y + thumb_top, SCROLLBAR - 4, thumb_height), Rgb(170, 172, 180));

        // แถบสถานะ
        let bar = Rect::new(x, y + self.page_bottom(), self.width, STATUS);
        c.fill_rect(bar, STATUS_BG);
        c.fill_rect(Rect::new(x, y + self.page_bottom(), self.width, 1), BUTTON_EDGE);
        let max = ((self.width - 16) / GLYPH_WIDTH as i32) as usize;
        let mut status_glyphs = Vec::new();
        for ch in self.status.chars() {
            html::font_bytes(ch, &mut status_glyphs);
        }
        status_glyphs.truncate(crate::gfx::split_at_cells(&status_glyphs, max));
        c.draw_glyphs(x + 8, y + self.page_bottom() + 3, &status_glyphs, if self.status_error { ERROR } else { DIM }, 1);
    }
}

// Drop: ปิดหน้าต่างระหว่างโหลด → หยุดงานโหลดด้วย
impl Drop for Browser {
    fn drop(&mut self) {
        self.stop();
        if let Some(task) = self.image_task.take() {
            tasks::detach(task);
        }
    }
}

fn button(c: &mut Canvas, x: i32, y: i32, r: Rect, label: &[u8], color: Rgb) {
    let r = Rect::new(x + r.x, y + r.y, r.w, r.h);
    c.fill_rect(r, BUTTON);
    c.stroke_rect(r, BUTTON_EDGE);
    let w = (label.len() * GLYPH_WIDTH) as i32;
    let mut cx = r.x + (r.w - w) / 2;
    for &b in label {
        c.draw_char(cx, r.y + (r.h - GLYPH_HEIGHT as i32) / 2, b, color, None);
        cx += GLYPH_WIDTH as i32;
    }
}

fn draw_span(c: &mut Canvas, left: i32, line_y: i32, line_scale: i32, col: usize, text: &[crate::gfx::Glyph], style: Style, page_bg: Rgb) {
    let scale = if style.heading == 1 { line_scale } else { 1 };
    // พื้นหลังของข้อความ (CSS background-color)
    let behind = style.background.unwrap_or(page_bg);
    if let Some(bg) = style.background {
        let width = (crate::gfx::cells(text) * GLYPH_WIDTH) as i32 * scale;
        c.fill_rect(Rect::new(left + (col * GLYPH_WIDTH) as i32, line_y, width, LINE_HEIGHT * line_scale), bg);
    }
    // พื้นมืด (CSS) แต่ไม่ได้กำหนดสีตัวอักษร: ใช้ตัวอักษรสีอ่อนแทนสีเข้มปกติ
    let dark_page = !crate::css::readable(TEXT, behind);
    let color = if let Some(css) = style.color.filter(|&c| crate::css::readable(c, behind)) {
        css
    } else if dark_page {
        Rgb(235, 235, 240)
    } else if style.link.is_some() {
        LINK
    } else if style.dim {
        DIM
    } else if style.heading > 0 {
        HEADING
    } else if style.code {
        CODE
    } else if style.italic {
        ITALIC
    } else {
        TEXT
    };
    // ตัวเล็กในบรรทัดตัวใหญ่: วางชิดล่าง
    let base_y = line_y + (LINE_HEIGHT * line_scale - LINE_HEIGHT * scale);
    let cx = left + (col * GLYPH_WIDTH) as i32;
    c.draw_glyphs(cx, base_y, text, color, scale);
    if style.bold && scale == 1 {
        c.draw_glyphs(cx + 1, base_y, text, color, 1); // ตัวหนา = วาดซ้ำเลื่อนขวา 1 พิกเซล
    }
    if style.link.is_some() {
        let width = (crate::gfx::cells(text) * GLYPH_WIDTH) as i32 * scale;
        c.fill_rect(Rect::new(left + (col * GLYPH_WIDTH) as i32, base_y + GLYPH_HEIGHT as i32 * scale, width, 1), LINK);
    }
}

// เข้ารหัสคำค้นให้ใส่ใน URL ได้: ตัวอักษร/ตัวเลขคงเดิม ช่องว่าง → + ที่เหลือ → %XX
pub fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ให้ desktop รู้ชื่อหน้าปัจจุบัน (ยังไม่ได้ใช้ใน title bar แต่เผื่อไว้)
impl Browser {
    pub fn title(&self) -> String {
        if self.page.title.is_empty() { self.current.to_string() } else { self.page.title.clone() }
    }
}
