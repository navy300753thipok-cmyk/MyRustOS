// display.rs — ความละเอียดของจอ และการจัดหลายจอ
//
// แนวคิด:
// - ปกติโหมดจอถูกตั้งครั้งเดียวตอนบูตโดย GRUB หรือ UEFI (เราขอ 1920x1080) หลังจากนั้นเปลี่ยนได้ต้องมีไดรเวอร์การ์ดจอ
//   ซึ่งการ์ดจอจริงแต่ละรุ่นสั่งงานไม่เหมือนกัน เรามีสองตัว:
//     virtio-gpu (virtio_gpu.rs)       ขนาดไหนก็ได้ มีจอที่สองได้ และบอกเราเมื่อหน้าต่างของ QEMU เปลี่ยนขนาด
//     การ์ดจำลองแบบเก่า ("Bochs VBE")  เขียนความกว้าง/สูงลงรีจิสเตอร์ผ่านพอร์ตสองตัวก็เปลี่ยนทันที
//   เครื่องอื่นใช้ขนาดที่ได้ตอนบูต
// - หลายจอ = ฉากกว้างฉากเดียว จอหลักอยู่ซ้าย จอที่สองต่อทางขวา (Extend) หรือสองจอแสดงส่วนเดียวกัน (Mirror)
// - ใครอยากเปลี่ยนก็แค่บันทึกความต้องการไว้ loop หลักเป็นคนเปลี่ยนจริงระหว่างสองเฟรม (update)

use crate::framebuffer::{self, Screen};
use crate::gfx::Rect;
use crate::port::{inw, outw};
use crate::spin::SpinLock;
use crate::virtio_gpu;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

pub type Size = (usize, usize);

pub const RECOMMENDED: Size = (1920, 1080);
const MODES: [Size; 6] = [RECOMMENDED, (1600, 900), (1440, 900), (1280, 1024), (1280, 720), (1024, 768)];
const BIG_MODES: [Size; 1] = [(2560, 1440)]; // การ์ด virtio เท่านั้น (การ์ดแบบเก่าหน่วยความจำจอไม่พอ)

const INDEX: u16 = 0x1CE;
const VALUE: u16 = 0x1CF;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Second {
    Extend,
    Mirror,
    Off,
}

impl Second {
    pub const ALL: [(Second, &'static str, &'static str); 3] =
        [(Second::Extend, "extend", "Extend"), (Second::Mirror, "mirror", "Show the same picture"), (Second::Off, "off", "Do not use")];
}

// จอที่ desktop เห็น
#[derive(Clone, Copy, PartialEq)]
pub struct Layout {
    pub main: Size,
    pub second: Option<Size>, // ต่อทางขวาของจอหลัก
}

impl Layout {
    pub fn canvas(&self) -> Size {
        let (w, h) = self.second.unwrap_or((0, 0));
        (self.main.0 + w, self.main.1.max(h))
    }
}

struct State {
    layout: Layout,
    mirrored: bool,
    connected: Option<Size>, // จอที่สอง: ขนาดที่มันอยากได้
    window: Size,            // ขนาดหน้าต่างของจอหลัก
    // ความต้องการของผู้ใช้
    size: Option<Size>, // None = ตามขนาดหน้าต่าง
    second: Option<Second>, // None = ไม่เคยเลือก: เสียบเมื่อไรก็ใช้
    outputs: usize,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    layout: Layout { main: (0, 0), second: None },
    mirrored: false,
    connected: None,
    window: (0, 0),
    size: Some((0, 0)),
    second: None,
    outputs: 1,
});
static WANTED: AtomicBool = AtomicBool::new(false);
static VBE: AtomicBool = AtomicBool::new(false);
static ON_CARD: AtomicBool = AtomicBool::new(false);

fn read(register: u16) -> u16 {
    outw(INDEX, register);
    inw(VALUE)
}

fn write(register: u16, value: u16) {
    outw(INDEX, register);
    outw(VALUE, value);
}

// เลือกจอที่ดีที่สุดที่เครื่องนี้มี (boot = จอที่ได้ตอนบูต ถ้ามี)
pub fn start(boot: Option<Screen>) -> Option<Screen> {
    let size = boot.map_or(RECOMMENDED, |s| (s.width(), s.height()));
    let on_card = if virtio_gpu::init() { on_card_screen(size.0, size.1, &[Rect::new(0, 0, size.0 as i32, size.1 as i32)]) } else { None };
    if on_card.is_none() {
        virtio_gpu::let_go();
        boot?;
        // ต้องเป็นการ์ดของ QEMU/Bochs จริงและตอบหมายเลขรุ่นถูก ไม่งั้นห้ามเขียนพอร์ตพวกนี้
        VBE.store(crate::pci::find(0x1234, 0x1111).is_some() && read(0) & 0xFFF0 == 0xB0C0, Ordering::Relaxed);
    }
    ON_CARD.store(on_card.is_some(), Ordering::Relaxed);
    {
        let mut s = STATE.lock();
        s.layout = Layout { main: size, second: None };
        s.size = if on_card.is_some() { None } else { Some(size) };
        s.outputs = virtio_gpu::outputs();
    }
    look();
    serial_println!("display: {} x {}, {}", size.0, size.1, if on_card.is_some() { "virtio-gpu" } else if can_change() { "can change while running" } else { "fixed until restart" });
    on_card.or(boot)
}

pub fn can_change() -> bool {
    VBE.load(Ordering::Relaxed) || ON_CARD.load(Ordering::Relaxed)
}

pub fn on_card() -> bool {
    ON_CARD.load(Ordering::Relaxed)
}

pub fn modes() -> Vec<Size> {
    let mut modes = Vec::from(MODES);
    if on_card() {
        modes.extend(BIG_MODES);
    }
    modes
}

// ขนาดจอหลัก
pub fn current() -> Size {
    STATE.lock().layout.main
}

// ความกว้างของฉากในหน่วยความจำ (panic handler ใช้ ห้ามรอ)
pub fn canvas_width() -> usize {
    STATE.try_lock().map_or(0, |s| s.layout.canvas().0)
}

impl State {
    // ใช้จอที่สองยังไงตอนนี้ (ผู้ใช้สั่งใช้เองได้แม้ QEMU ยังไม่ได้เปิดหน้าต่างของจอนั้น: มันจะเปิดให้เมื่อมีภาพ)
    fn use_second(&self) -> Second {
        match self.second {
            _ if self.outputs < 2 || !on_card() => Second::Off,
            Some(choice) => choice,
            None if self.connected.is_some() => Second::Extend,
            None => Second::Off,
        }
    }
}

// (ขนาดที่เลือก, ใช้จอที่สองยังไง, การ์ดต่อจอที่สองได้ไหม) สำหรับหน้า Settings
pub fn choice() -> (Option<Size>, Second, bool) {
    let s = STATE.lock();
    (s.size, s.use_second(), s.outputs > 1)
}

// ผู้ใช้เลือกในหน้า Settings: เปลี่ยนและจำไว้ (size None = ตามขนาดหน้าต่าง)
pub fn choose(size: Option<Size>, second: Option<Second>) {
    let second = second.or(STATE.lock().second);
    want(size, second);
    let size = size.map_or(String::from("window"), |(w, h)| alloc::format!("{}x{}", w, h));
    let name = Second::ALL.iter().find(|a| Some(a.0) == second).map_or("auto", |a| a.1);
    let path = crate::fs::join(&crate::users::home(), "display.cfg");
    let _ = crate::fs::FS.lock().write(&path, alloc::format!("{}\nsecond={}\n", size, name).as_bytes(), false);
}

// ตอนล็อกอิน: ใช้แบบที่คนนี้เลือกไว้ ไม่เคยเลือก = เท่าหน้าต่าง (การ์ด virtio: ภาพคมเพราะไม่ต้องย่อขยาย) หรือขนาดแนะนำ
pub fn load() {
    let path = crate::fs::join(&crate::users::home(), "display.cfg");
    let text = crate::fs::FS.lock().read(&path).map(|d| String::from_utf8_lossy(&d).into_owned()).unwrap_or_default();
    let first = text.lines().next().unwrap_or("").trim();
    let size = first.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
    let size = match size.filter(|s| modes().contains(s)) {
        None if on_card() => None,
        size => Some(size.unwrap_or(RECOMMENDED)),
    };
    let second = Second::ALL.iter().find(|a| text.lines().any(|l| l.trim().strip_prefix("second=") == Some(a.1))).map(|a| a.0);
    want(size, second);
}

fn want(size: Option<Size>, second: Option<Second>) {
    if can_change() {
        let mut s = STATE.lock();
        s.size = size;
        s.second = second;
        WANTED.store(true, Ordering::Release);
    }
}

// ถามการ์ดว่าจอไหนเสียบอยู่ หน้าต่างใหญ่เท่าไร
fn look() {
    if !on_card() {
        return;
    }
    let found = virtio_gpu::displays();
    let mut s = STATE.lock();
    let second = found.get(1).copied().flatten();
    let window = found.first().copied().flatten().unwrap_or((0, 0));
    if (second, window) != (s.connected, s.window) {
        (s.connected, s.window) = (second, window);
        WANTED.store(true, Ordering::Release);
    }
}

// desktop เรียก 10 ครั้งต่อวินาที: มีคนเสียบ/ถอดจอหรือลากขอบหน้าต่างของ QEMU ไหม
pub fn watch() {
    if on_card() && virtio_gpu::displays_changed() {
        look();
    }
}

// loop หลักเรียกก่อนวาด: ทำตามความต้องการล่าสุด คืนจอใหม่ถ้ามีอะไรเปลี่ยน
pub fn update(screen: &Screen) -> Option<(Screen, Layout)> {
    if on_card() && !virtio_gpu::alive() {
        // การ์ดเลิกตอบกลางคัน
        crate::compose::stop();
        ON_CARD.store(false, Ordering::Relaxed);
        let screen = Screen::from_boot()?;
        let layout = Layout { main: (screen.width(), screen.height()), second: None };
        let mut s = STATE.lock();
        s.layout = layout;
        s.connected = None;
        s.mirrored = false;
        return Some((screen, layout));
    }
    if crate::compose::failed() {
        // การ์ดเริ่มปฏิเสธคำสั่งวาด: กลับไปให้ CPU วาด แล้วใช้การ์ดแค่แสดงภาพ
        serial_println!("compose: the card refused a command, the CPU draws from now on");
        crate::compose::stop();
        let (layout, mirrored) = {
            let s = STATE.lock();
            (s.layout, s.mirrored)
        };
        return change_card(layout, mirrored).map(|screen| (screen, layout));
    }
    if !WANTED.load(Ordering::Acquire) || !WANTED.swap(false, Ordering::AcqRel) {
        return None;
    }
    let (now, mirrored, new, mirror) = {
        let s = STATE.lock();
        let main = s.size.unwrap_or_else(|| fit(s.window));
        let second = if s.use_second() == Second::Extend {
            Some(if s.size.is_none() { s.connected.map_or(main, fit) } else { main })
        } else {
            None
        };
        (s.layout, s.mirrored, Layout { main, second }, s.use_second() == Second::Mirror)
    };
    if (now, mirrored) == (new, mirror) {
        return None;
    }
    let changed = if on_card() { change_card(new, mirror) } else { change_vbe(screen, new.main) };
    let Some(screen) = changed else {
        serial_println!("display: {} x {} was refused", new.main.0, new.main.1);
        let mut s = STATE.lock();
        if s.size.is_some() {
            s.size = Some(now.main);
        }
        return None;
    };
    let mut s = STATE.lock();
    s.layout = new;
    s.mirrored = mirror;
    let (w, h) = new.canvas();
    serial_println!("display: now {} x {}{}", w, h, if mirror { ", same picture on both" } else if new.second.is_some() { ", two displays" } else { "" });
    Some((screen, new))
}

// ขนาดหน้าต่างเป็นอะไรก็ได้ แต่ desktop ต้องมีที่พอให้ใช้ และการ์ดชอบความกว้างเป็นเลขคู่
fn fit(size: Size) -> Size {
    if size.0 == 0 {
        return RECOMMENDED;
    }
    (size.0.clamp(1024, 3840) & !7, size.1.clamp(700, 2160) & !1)
}

fn change_card(new: Layout, mirror: bool) -> Option<Screen> {
    let (w, h) = new.canvas();
    let main = Rect::new(0, 0, new.main.0 as i32, new.main.1 as i32);
    let mut places = alloc::vec![main];
    if mirror {
        places.push(main);
    } else if let Some((sw, sh)) = new.second {
        places.push(Rect::new(main.w, 0, sw as i32, sh as i32));
    }
    on_card_screen(w, h, &places)
}

// ให้การ์ดประกอบฉากเองถ้าทำได้ ไม่งั้น CPU วาดแล้วการ์ดแค่แสดง
fn on_card_screen(w: usize, h: usize, places: &[Rect]) -> Option<Screen> {
    match crate::compose::start(w, h, places) {
        Some(screen) => {
            framebuffer::release();
            Some(screen)
        }
        None => Screen::on_card(w, h, places),
    }
}

fn change_vbe(screen: &Screen, (width, height): Size) -> Option<Screen> {
    if !framebuffer::reserve(width, height) {
        return None;
    }
    set_vbe(width, height);
    if (read(1) as usize, read(2) as usize, read(6) as usize) == (width, height, width) {
        return Some(screen.resized(width, height));
    }
    // การ์ดไม่รับ (หน่วยความจำจอไม่พอ): กลับไปขนาดเดิม
    set_vbe(screen.width(), screen.height());
    None
}

fn set_vbe(width: usize, height: usize) {
    write(4, 0); // ปิดจอก่อนเปลี่ยน
    write(1, width as u16);
    write(2, height as u16);
    write(3, 32);
    write(6, width as u16); // ความกว้างในหน่วยความจำ = ความกว้างจอ (ไม่มีช่องว่างท้ายแถว)
    write(8, 0);
    write(9, 0);
    write(4, 0x41); // เปิด + หน่วยความจำจอแบบต่อเนื่อง
}
