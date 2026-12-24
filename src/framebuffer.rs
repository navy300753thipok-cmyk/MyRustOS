// framebuffer.rs — จอกราฟิกจริง + back buffer
//
// แนวคิด:
// - ถ้าวาดลงจอจริงทีละชั้น (พื้นหลัง → หน้าต่าง → ตัวหนังสือ) คนดูจะเห็นจอกะพริบ เพราะเห็นตอนวาดค้างครึ่ง ๆ
// - วิธีแก้มาตรฐานคือ "double buffering": วาดทุกอย่างลง back buffer ในหน่วยความจำปกติก่อน
//   เสร็จแล้วค่อยก๊อปเฉพาะส่วนที่เปลี่ยนไปที่จอจริงในครั้งเดียว
// - ฉากใหญ่แบ่งเป็นแถบแนวนอน ให้หลายคอร์ช่วยกันวาดคนละแถบลง back buffer (render_bands)
//   แล้วคอร์แรกก๊อปไปจอจริงคนเดียวหลังทุกแถบเสร็จ ภาพจึงขึ้นพร้อมกัน ไม่เห็นเป็นท่อน
// - ลูกศรเมาส์วาดบนจอจริงทับไว้อีกชั้น จะได้ขยับเมาส์โดยไม่ต้องวาดทั้งฉากใหม่
// - "จอจริง" มีสองแบบ: หน่วยความจำจอที่ CPU เขียนเอง (ทุกเครื่อง) กับการ์ด virtio ที่มาดึงภาพจาก back buffer ไปเอง
//   (virtio_gpu.rs) ส่วนอื่นของระบบเรียกเหมือนกันทั้งสองแบบ: render → restore/draw_pointer → show

use crate::gfx::{Canvas, PixelFormat, Rect, Rgb};
use crate::multiboot::FramebufferInfo;
use crate::spin::SpinLock;
use crate::{gfx, paging, tasks, virtio_gpu};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// จอที่ใหญ่กว่านี้ใช้แค่มุมซ้ายบน (4K: back buffer 33 MB)
const MAX_WIDTH: usize = 3840;
const MAX_HEIGHT: usize = 2160;
// ขนาดพอดีกับจอที่ใช้อยู่ บนการ์ดมีแถวเพิ่มข้างท้ายไว้เตรียมภาพลูกศร
static BACK_BUFFER: SpinLock<Vec<u32>> = SpinLock::new(Vec::new());
const POINTER_ROWS: usize = 64;

// จอที่ได้ตอนบูต: panic handler ใช้วาดข้อความ error ได้ แม้ส่วนอื่นของระบบจะพังแล้ว
static PANIC_SCREEN: SpinLock<Option<Screen>> = SpinLock::new(None);

fn blank(pixels: usize) -> Option<Vec<u32>> {
    let mut v = Vec::new();
    v.try_reserve_exact(pixels).ok()?; // RAM ไม่พอ = บอกคนเรียก ไม่ใช่ล้มทั้งเครื่อง
    v.resize(pixels, 0);
    Some(v)
}

// Copy ได้เพราะข้างในมีแต่ตัวเลข (address เก็บเป็น usize ไม่ใช่ pointer จึงใส่ใน static ได้)
#[derive(Clone, Copy)]
pub struct Screen {
    base: usize,   // address ของพิกเซลแรกบนจอจริง (0 = จอของการ์ด virtio)
    stride: usize, // พิกเซลต่อแถวในหน่วยความจำจอ = pitch / 4
    width: usize,
    height: usize,
    format: PixelFormat,
}

impl Screen {
    // สร้างจากข้อมูลที่ GRUB ให้มา รองรับแค่แบบ RGB 32 บิต
    pub fn new(info: &FramebufferInfo) -> Option<Screen> {
        if info.kind != 1 || info.bpp != 32 {
            return None;
        }
        let screen = Screen {
            base: info.addr as usize,
            stride: info.pitch as usize / 4,
            width: (info.width as usize).min(MAX_WIDTH),
            height: (info.height as usize).min(MAX_HEIGHT),
            format: PixelFormat {
                red_shift: info.red_shift,
                green_shift: info.green_shift,
                blue_shift: info.blue_shift,
            },
        };
        *BACK_BUFFER.lock() = blank(screen.width * screen.height)?;
        paging::setup_pat();
        screen.use_write_combining(true);
        *PANIC_SCREEN.lock() = Some(screen);
        Some(screen)
    }

    // ฉากขนาดนี้บนการ์ด virtio: places = จอแต่ละใบแสดงส่วนไหนของฉาก None = การ์ดไม่รับหรือ RAM ไม่พอ (ใช้ของเดิมต่อได้)
    pub fn on_card(width: usize, height: usize, places: &[Rect]) -> Option<Screen> {
        let buffer = blank(width * (height + POINTER_ROWS))?;
        if !virtio_gpu::set_scene(&buffer, width, height, places) {
            return None;
        }
        *BACK_BUFFER.lock() = buffer;
        Some(Screen { base: 0, stride: width, width, height, format: PixelFormat { red_shift: 16, green_shift: 8, blue_shift: 0 } })
    }

    // การ์ด virtio เลิกตอบ: กลับไปใช้หน่วยความจำจอที่ได้ตอนบูต
    pub fn from_boot() -> Option<Screen> {
        let screen = (*PANIC_SCREEN.lock())?;
        *BACK_BUFFER.lock() = blank(screen.width * screen.height)?;
        Some(screen)
    }

    // ฉากที่การ์ดประกอบเองจากหลายภาพ (compose.rs): ไม่มี back buffer
    pub fn layered(width: usize, height: usize) -> Screen {
        Screen { base: 0, stride: 0, width, height, format: crate::compose::FORMAT }
    }

    pub fn is_card(&self) -> bool {
        self.base == 0
    }

    pub fn is_layered(&self) -> bool {
        self.stride == 0
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    // เปลี่ยนความละเอียดระหว่างใช้งาน (เฉพาะการ์ดจอที่ display.rs เปลี่ยนโหมดได้) ที่อยู่ของหน่วยความจำจอเท่าเดิม
    // คนเรียกต้องเรียก reserve ก่อนเปลี่ยนโหมด (จะได้ไม่เปลี่ยนไปขนาดที่วาดไม่ได้)
    pub fn resized(&self, width: usize, height: usize) -> Screen {
        let screen = Screen { stride: width, width: width.min(MAX_WIDTH), height: height.min(MAX_HEIGHT), ..*self };
        screen.use_write_combining(true); // ภาพใหญ่ขึ้น = ใช้หน่วยความจำจอมากขึ้น
        *PANIC_SCREEN.lock() = Some(screen);
        screen
    }

    // Canvas ที่วาดลงจอจริงตรง ๆ
    // unsafe: สร้าง slice จาก address ดิบ เรารับรองว่าหน่วยความจำจอมีอยู่จริงและ map ไว้แล้ว (boot.s map 4 GiB)
    pub fn format(&self) -> crate::gfx::PixelFormat {
        self.format
    }

    // (จอของการ์ดไม่มีแบบนี้ ใช้ draw_pointer)
    pub fn front(&self) -> Canvas<'static> {
        assert!(self.base != 0);
        let pixels = unsafe { core::slice::from_raw_parts_mut(self.base as *mut u32, self.stride * self.height) };
        Canvas::new(pixels, self.width, self.height, self.stride, self.format)
    }

    fn use_write_combining(&self, on: bool) {
        let size = (self.stride * self.height * 4) as u64;
        COMBINING.store(paging::set_write_combining(self.base as u64, size, on), Ordering::Relaxed);
    }

    // เรียก draw ให้วาดลง back buffer แล้วก๊อปส่วน dirty ไปจอจริง
    // draw อาจถูกเรียกหลายครั้งพร้อมกันจากหลายคอร์ (คนละแถบ) จึงต้องเป็น Fn (อ่านอย่างเดียว) และ Sync (ใช้ข้ามคอร์ได้)
    // คอมไพเลอร์ตรวจให้: ถ้า closure แก้ข้อมูลหรือถือของที่แชร์ไม่ได้ จะคอมไพล์ไม่ผ่าน
    pub fn render(&self, dirty: Rect, draw: &(dyn Fn(&mut Canvas) + Sync)) {
        if self.is_card() {
            virtio_gpu::settle(); // การ์ดอาจยังอ่านภาพของเฟรมก่อนอยู่ ห้ามวาดทับ
        }
        let mut back = BACK_BUFFER.lock();
        let back = &mut back[..self.width * self.height];
        self.draw_scene(back, dirty, draw);
        self.copy_to_front(back, dirty);
    }

    // วาดลูกศรทับฉากบนจอ (ฉากใน back buffer ไม่เปลี่ยน จึงลบได้ด้วย restore)
    pub fn draw_pointer(&self, area: Rect, bitmap: &[&str], dark: Rgb, light: Rgb) {
        if !self.is_card() {
            self.front().draw_bitmap(area.x, area.y, bitmap, dark, light);
            gfx::finish_stream();
            return;
        }
        // การ์ดดึงภาพจาก RAM เท่านั้น: ประกอบ "ฉากตรงนั้น + ลูกศร" ในแถวที่จองไว้ท้าย back buffer แล้วให้มันดึงจากตรงนั้นแทน
        let r = area.intersect(self.bounds());
        if r.is_empty() || r.h as usize > POINTER_ROWS {
            return;
        }
        virtio_gpu::settle();
        let mut back = BACK_BUFFER.lock();
        let (scene, spare) = back.split_at_mut(self.width * self.height);
        for y in 0..r.h as usize {
            let from = (r.y as usize + y) * self.width + r.x as usize;
            spare[y * self.width..][..r.w as usize].copy_from_slice(&scene[from..from + r.w as usize]);
        }
        let mut canvas = Canvas::new(spare, self.width, POINTER_ROWS, self.width, self.format);
        canvas.set_clip(Rect::new(0, 0, r.w, r.h));
        canvas.draw_bitmap(area.x - r.x, area.y - r.y, bitmap, dark, light);
        virtio_gpu::transfer(r, self.width * self.height);
    }

    // แบบเดียวกัน แต่เป็นรูปที่โปรแกรมส่งมา 64 x 64 (มีความทึบต่อจุด)
    pub fn draw_pointer_picture(&self, area: Rect, picture: &[u32]) {
        let side = virtio_gpu::POINTER_SIZE as i32;
        if !self.is_card() {
            self.front().blend(area.x, area.y, side, side, picture, area);
            gfx::finish_stream();
            return;
        }
        let r = area.intersect(self.bounds());
        if r.is_empty() || r.h as usize > POINTER_ROWS {
            return;
        }
        virtio_gpu::settle();
        let mut back = BACK_BUFFER.lock();
        let (scene, spare) = back.split_at_mut(self.width * self.height);
        for y in 0..r.h as usize {
            let from = (r.y as usize + y) * self.width + r.x as usize;
            spare[y * self.width..][..r.w as usize].copy_from_slice(&scene[from..from + r.w as usize]);
        }
        let mut canvas = Canvas::new(spare, self.width, POINTER_ROWS, self.width, self.format);
        canvas.set_clip(Rect::new(0, 0, r.w, r.h));
        canvas.blend(area.x - r.x, area.y - r.y, side, side, picture, Rect::new(0, 0, r.w, r.h));
        virtio_gpu::transfer(r, self.width * self.height);
    }

    // จบเฟรม: ทุกอย่างที่วาดไปขึ้นจอพร้อมกัน (จอแบบเดิมขึ้นไปแล้วตอนก๊อป)
    pub fn show(&self) {
        if self.is_card() {
            virtio_gpu::flush();
        }
    }

    pub fn draw_scene(&self, back: &mut [u32], dirty: Rect, draw: &(dyn Fn(&mut Canvas) + Sync)) {
        let dirty = dirty.intersect(self.bounds());
        if dirty.is_empty() {
            return;
        }
        // งานเล็ก (พิมพ์ตัวอักษร ขยับไอคอน) วาดคนเดียวเร็วกว่าปลุกคนช่วย
        let big = PARALLEL.load(Ordering::Relaxed) && dirty.w * dirty.h >= PARALLEL_AREA;
        // ทุกคอร์มีงานหนักอยู่ = คนช่วยมาไม่ทัน แบ่งไปก็เสียเวลาเปล่า ใช้เท่าที่คอร์ว่างจริง
        let helpers = if big { HELPER_COUNT.load(Ordering::Acquire).min(tasks::idle_cores()) } else { 0 };
        if helpers > 0 {
            self.render_bands(back, dirty, draw, helpers);
        } else {
            let mut canvas = Canvas::new(back, self.width, self.height, self.width, self.format);
            canvas.set_clip(dirty); // วาดเฉพาะส่วนที่เปลี่ยน ส่วนอื่นใน back buffer ยังเป็นภาพเดิม
            draw(&mut canvas);
        }
    }

    // แบ่ง dirty เป็นแถบ วางไว้ในกองกลาง ใครว่างหยิบไปทำ (แถบที่ช้าจึงไม่ถ่วงแถบอื่น)
    fn render_bands(&self, back: &mut [u32], dirty: Rect, draw: &(dyn Fn(&mut Canvas) + Sync), helpers: usize) {
        let wanted = ((helpers + 1) * 3).min(dirty.h as usize / 16).max(1);
        let mut bands: Vec<Band> = Vec::with_capacity(wanted);
        // split_at_mut = แบ่ง slice เป็นสองส่วนที่ไม่ทับกัน Rust จึงยอมให้แก้พร้อมกันได้
        let (_, mut rest) = back.split_at_mut(dirty.y as usize * self.width);
        for i in 0..wanted {
            let top = dirty.y as usize + dirty.h as usize * i / wanted;
            let end = dirty.y as usize + dirty.h as usize * (i + 1) / wanted;
            let (mine, others) = core::mem::take(&mut rest).split_at_mut((end - top) * self.width);
            rest = others;
            bands.push(Band { pixels: mine.as_mut_ptr() as usize, top, rows: end - top, screen: *self, dirty });
        }
        // SAFETY: ยืด lifetime ของ draw เป็น 'static เพื่อวางไว้ให้งานอื่นเห็น ปลอดภัยเพราะฟังก์ชันนี้ไม่กลับ
        // จนกว่าทุกแถบที่ถูกหยิบไปจะวาดเสร็จ (LEFT = 0) และหลังจากนั้นกองกลางว่าง ไม่มีใครเรียก draw ได้อีก
        let draw: Painter = unsafe { core::mem::transmute(draw) };
        LEFT.store(wanted, Ordering::Release);
        *WORK.lock() = Some((draw, bands));
        HAS_WORK.store(true, Ordering::Release);
        {
            let ids = HELPERS.lock();
            tasks::unpark(&ids);
        }
        paint_bands(); // ทำเองด้วย ไม่ใช่รอเฉย ๆ (คนช่วยไม่ว่างเลยก็ยังเสร็จ)
        // รอแถบที่คนอื่นหยิบไป: ปกติไม่ถึงครึ่งมิลลิวินาที จึงวนรอ ถ้านานผิดปกติค่อยยก CPU ให้งานอื่น
        let patience = crate::pic::ticks() + 2;
        while LEFT.load(Ordering::Acquire) > 0 {
            if crate::pic::ticks() < patience {
                core::hint::spin_loop();
            } else {
                tasks::relax();
            }
        }
        *WORK.lock() = None;
    }

    // ก๊อปพื้นที่ r จาก back buffer ไปจอจริง (ใช้ลบลูกศรเมาส์ตัวเก่าด้วย)
    pub fn restore(&self, r: Rect) {
        let back = BACK_BUFFER.lock();
        self.copy_to_front(&back[..self.width * self.height], r);
    }

    // ภาพที่อยู่บนจอตอนนี้ (ไม่มีลูกศรเมาส์) เป็น RGB สามไบต์ต่อจุด
    pub fn picture(&self, r: Rect) -> Vec<u8> {
        let r = r.intersect(self.bounds());
        if self.is_layered() {
            return crate::compose::picture(r);
        }
        let back = BACK_BUFFER.lock();
        let mut out = Vec::with_capacity((r.w * r.h * 3) as usize);
        let f = self.format;
        for y in r.y..r.bottom() {
            for &p in &back[y as usize * self.width + r.x as usize..][..r.w as usize] {
                out.extend_from_slice(&[(p >> f.red_shift) as u8, (p >> f.green_shift) as u8, (p >> f.blue_shift) as u8]);
            }
        }
        out
    }

    fn copy_to_front(&self, back: &[u32], r: Rect) {
        let r = r.intersect(self.bounds());
        if r.is_empty() {
            return;
        }
        if self.is_card() {
            virtio_gpu::transfer(r, r.y as usize * self.width + r.x as usize);
            return;
        }
        let combining = COMBINING.load(Ordering::Relaxed);
        for y in r.y as usize..r.bottom() as usize {
            let src = &back[y * self.width + r.x as usize..][..r.w as usize];
            // SAFETY: แถว y และช่วง x อยู่ในจอ (ตัดกับ bounds แล้ว)
            unsafe {
                let dst = (self.base as *mut u32).add(y * self.stride + r.x as usize);
                if combining {
                    gfx::stream_copy(dst, src);
                } else {
                    core::ptr::copy_nonoverlapping(src.as_ptr(), dst, r.w as usize);
                }
            }
        }
        gfx::finish_stream();
    }

    // ---------- วัดความเร็ว (คำสั่ง gfxbench) ----------

    // วาดทั้งจอซ้ำ ๆ แบบต่าง ๆ แล้วจับเวลา + เทียบว่าภาพเหมือนกันทุกจุด (จอหยุดตอบสนองราว 2 วินาทีระหว่างวัด)
    pub fn benchmark(&self, draw: &(dyn Fn(&mut Canvas) + Sync)) -> String {
        let mut guard = BACK_BUFFER.lock();
        // การ์ดประกอบฉากเอง: วัดทางเดิม (CPU วาดทุกอย่าง) บน back buffer ชั่วคราว
        let mut spare = if self.is_layered() { blank(self.width * self.height) } else { None };
        let back = match &mut spare {
            Some(b) => &mut b[..],
            None if self.is_layered() => return String::from("not enough memory"),
            None => &mut guard[..self.width * self.height],
        };
        let all = self.bounds();
        let mut out = alloc::format!("{} x {}, {} core(s) draw\n", self.width, self.height, HELPER_COUNT.load(Ordering::Relaxed) + 1);
        let mut first: Option<(u64, Vec<u32>)> = None;
        for (name, fast, parallel) in [("before", false, false), ("SIMD", true, false), ("SIMD + cores", true, true)] {
            gfx::FAST.store(fast, Ordering::Relaxed);
            PARALLEL.store(parallel, Ordering::Relaxed);
            let time = average(|| self.draw_scene(back, all, draw));
            let (before, picture) = first.get_or_insert_with(|| (time, Vec::from(&*back)));
            let same = if picture[..] == back[..] { "same picture" } else { "PICTURE DIFFERS" };
            out.push_str(&alloc::format!("draw  {:<13} {:>6} us  {}.{:02}x  {}\n", name, time, *before / time.max(1), *before * 100 / time.max(1) % 100, same));
        }
        if self.is_card() && !self.is_layered() {
            // เวลาที่ CPU ของเราเสียไป กับเวลาจนภาพขึ้นจอจริง
            virtio_gpu::finish();
            let mut asked = 0;
            let mut rounds = 0;
            let time = average(|| {
                let start = crate::anim::cycles();
                self.copy_to_front(back, all);
                self.show();
                asked += crate::anim::cycles() - start;
                rounds += 1;
                virtio_gpu::finish();
            });
            out.push_str(&alloc::format!("card  {:<13} {:>6} us\n", "ask", crate::anim::micros(asked) / rounds));
            out.push_str(&alloc::format!("card  {:<13} {:>6} us\n", "on screen", time));
        }
        for (name, on) in [("before", false), ("combined", true)] {
            if self.is_card() {
                break;
            }
            self.use_write_combining(on);
            let time = average(|| self.copy_to_front(back, all));
            out.push_str(&alloc::format!("copy  {:<13} {:>6} us\n", name, time));
        }
        let wrong = gfx::self_test(4000);
        out.push_str(&alloc::format!("4000 random drawings compared: {} differ", wrong));
        out
    }
}

// เวลาเฉลี่ยต่อรอบ (ไมโครวินาที) ทำซ้ำอย่างน้อย 0.3 วินาที เพราะนาฬิกาเราละเอียดแค่ 10 ms
fn average(mut work: impl FnMut()) -> u64 {
    let edge = crate::pic::ticks();
    while crate::pic::ticks() == edge {
        core::hint::spin_loop();
    }
    let start = crate::pic::ticks();
    let mut rounds = 0;
    while crate::pic::ticks() < start + 30 {
        work();
        rounds += 1;
    }
    (crate::pic::ticks() - start) * 10_000 / rounds
}

// ---------- คนช่วยวาดบนคอร์อื่น ----------

type Painter = &'static (dyn Fn(&mut Canvas) + Sync);

// แถบหนึ่งของจอที่รอคนวาด (pixels = ที่อยู่ของแถวแรก แต่ละแถบเป็นคนละช่วงที่ไม่ทับกัน)
struct Band {
    pixels: usize,
    top: usize,
    rows: usize,
    screen: Screen,
    dirty: Rect,
}

const PARALLEL_AREA: i32 = 100_000; // จุด (ราว 1/8 ของจอ 1024x768)
const MAX_HELPERS: usize = 3;
static WORK: SpinLock<Option<(Painter, Vec<Band>)>> = SpinLock::new(None);
static HAS_WORK: AtomicBool = AtomicBool::new(false); // กองกลางยังมีแถบ (คนช่วยเช็กโดยไม่ต้องใช้กุญแจ)
static LEFT: AtomicUsize = AtomicUsize::new(0); // แถบที่ยังวาดไม่เสร็จ
static HELPERS: SpinLock<Vec<u32>> = SpinLock::new(Vec::new());
static HELPER_COUNT: AtomicUsize = AtomicUsize::new(0);
static PARALLEL: AtomicBool = AtomicBool::new(true);
static COMBINING: AtomicBool = AtomicBool::new(false);

// smp.rs เรียกหลังปลุกคอร์ครบ
pub fn start_helpers(other_cores: usize) {
    if screen_size().0 == 0 {
        return; // โหมดข้อความ ไม่มีอะไรให้วาด
    }
    for _ in 0..other_cores.min(MAX_HELPERS) {
        let task = tasks::spawn("draw", false, || {
            tasks::set_urgent(true); // desktop รอเราอยู่: ห้ามงานอื่นแย่ง CPU กลางแถบ
            loop {
                tasks::park(|| HAS_WORK.load(Ordering::Acquire));
                paint_bands();
            }
        });
        if let Some(id) = task {
            HELPERS.lock().push(id);
            HELPER_COUNT.fetch_add(1, Ordering::Release);
        }
    }
}

// หยิบทีละแถบจากกองกลางมาวาดจนหมด
fn paint_bands() {
    loop {
        let next = {
            let mut work = WORK.lock();
            let next = work.as_mut().and_then(|(draw, bands)| bands.pop().map(|b| (*draw, b)));
            if next.is_none() {
                HAS_WORK.store(false, Ordering::Release);
            }
            next
        };
        let Some((draw, band)) = next else { return };
        let width = band.screen.width;
        // SAFETY: render_bands แบ่งช่วงนี้มาให้เราคนเดียว และรอจนเราลด LEFT ก่อนจึงใช้ back buffer ต่อ
        let pixels = unsafe { core::slice::from_raw_parts_mut(band.pixels as *mut u32, band.rows * width) };
        let mut canvas = Canvas::band(pixels, width, band.top, band.rows, width, band.screen.format);
        canvas.set_clip(band.dirty);
        draw(&mut canvas);
        LEFT.fetch_sub(1, Ordering::Release);
    }
}

// ผลของ gfxbench: desktop เป็นคนวัด (มันถือฉากอยู่) งานเบื้องหลังของ terminal รอรับข้อความ
pub static BENCH_WANTED: AtomicBool = AtomicBool::new(false);
pub static BENCH_RESULT: SpinLock<Option<String>> = SpinLock::new(None);

pub fn bench_job() -> String {
    BENCH_WANTED.store(true, Ordering::Release);
    while !tasks::should_stop() {
        if let Some(text) = BENCH_RESULT.lock().take() {
            serial_println!("{}", text);
            return alloc::format!("\n{}", text);
        }
        tasks::sleep(5);
    }
    String::from("stopped")
}

// ให้ panic handler ขอจอไปวาด (ไม่รอถ้ามีคนถือล็อกอยู่ กันค้าง)
pub fn panic_screen() -> Option<Screen> {
    let screen = PANIC_SCREEN.try_lock().and_then(|guard| *guard)?;
    if virtio_gpu::alive() {
        // ถอยไปใช้จอแบบเดิม ซึ่งไม่ต้องพึ่งคิวที่อาจค้างอยู่กลางทาง
        virtio_gpu::let_go();
        let wide = crate::display::canvas_width();
        if let Some(back) = BACK_BUFFER.try_lock().filter(|b| wide > 0 && b.len() / wide >= screen.height) {
            for y in 0..screen.height {
                let n = wide.min(screen.width);
                // SAFETY: แถว y ของจอตอนบูต กว้างไม่เกิน stride
                unsafe { core::ptr::copy_nonoverlapping(back[y * wide..].as_ptr(), (screen.base as *mut u32).add(y * screen.stride), n) };
            }
        }
    }
    Some(screen)
}

// การ์ดประกอบฉากเองแล้ว ไม่ต้องใช้ back buffer
pub fn release() {
    *BACK_BUFFER.lock() = Vec::new();
}

// เตรียม back buffer ให้พอสำหรับขนาดใหม่ (จอแบบเดิม) false = RAM ไม่พอ
pub fn reserve(width: usize, height: usize) -> bool {
    let mut back = BACK_BUFFER.lock();
    if back.len() < width * height {
        let Some(bigger) = blank(width * height) else { return false };
        *back = bigger;
    }
    true
}

// ขนาดจอหลัก (หน้า About ของ Settings) โหมดข้อความ = (0, 0)
pub fn screen_size() -> (usize, usize) {
    crate::display::current()
}
