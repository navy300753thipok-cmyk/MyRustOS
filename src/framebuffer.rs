// framebuffer.rs — จอกราฟิกจริง + back buffer
//
// แนวคิด:
// - ถ้าวาดลงจอจริงทีละชั้น (พื้นหลัง → หน้าต่าง → ตัวหนังสือ) คนดูจะเห็นจอกะพริบ เพราะเห็นตอนวาดค้างครึ่ง ๆ
// - วิธีแก้มาตรฐานคือ "double buffering": วาดทุกอย่างลง back buffer ในหน่วยความจำปกติก่อน
//   เสร็จแล้วค่อยก๊อปเฉพาะส่วนที่เปลี่ยนไปที่จอจริงในครั้งเดียว
// - ฉากใหญ่แบ่งเป็นแถบแนวนอน ให้หลายคอร์ช่วยกันวาดคนละแถบลง back buffer (render_bands)
//   แล้วคอร์แรกก๊อปไปจอจริงคนเดียวหลังทุกแถบเสร็จ ภาพจึงขึ้นพร้อมกัน ไม่เห็นเป็นท่อน
// - ลูกศรเมาส์วาดบนจอจริงทับไว้อีกชั้น จะได้ขยับเมาส์โดยไม่ต้องวาดทั้งฉากใหม่

use crate::gfx::{Canvas, PixelFormat, Rect};
use crate::multiboot::FramebufferInfo;
use crate::spin::SpinLock;
use crate::{gfx, paging, tasks};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

// back buffer จองไว้สำหรับจอใหญ่สุด 1920x1200 (ประมาณ 9 MB อยู่ใน .bss ซึ่ง GRUB ล้างเป็น 0 ให้ตอนโหลด)
// จอที่ใหญ่กว่านี้จะใช้แค่มุมซ้ายบนขนาด 1920x1200
const MAX_WIDTH: usize = 1920;
const MAX_HEIGHT: usize = 1200;
static BACK_BUFFER: SpinLock<[u32; MAX_WIDTH * MAX_HEIGHT]> = SpinLock::new([0; MAX_WIDTH * MAX_HEIGHT]);

// ข้อมูลจอที่ panic handler ใช้วาดข้อความ error ได้ แม้ส่วนอื่นของระบบจะพังแล้ว
static PANIC_SCREEN: SpinLock<Option<Screen>> = SpinLock::new(None);

// Copy ได้เพราะข้างในมีแต่ตัวเลข (address เก็บเป็น usize ไม่ใช่ pointer จึงใส่ใน static ได้)
#[derive(Clone, Copy)]
pub struct Screen {
    base: usize,   // address ของพิกเซลแรกบนจอจริง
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
        paging::setup_pat();
        screen.use_write_combining(true);
        *PANIC_SCREEN.lock() = Some(screen);
        Some(screen)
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

    pub fn front(&self) -> Canvas<'static> {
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
        let mut back = BACK_BUFFER.lock();
        let back = &mut back[..self.width * self.height];
        self.draw_scene(back, dirty, draw);
        self.copy_to_front(back, dirty);
    }

    fn draw_scene(&self, back: &mut [u32], dirty: Rect, draw: &(dyn Fn(&mut Canvas) + Sync)) {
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
        let mut back = BACK_BUFFER.lock();
        let back = &mut back[..self.width * self.height];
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
        for (name, on) in [("before", false), ("combined", true)] {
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
    PANIC_SCREEN.try_lock().and_then(|guard| *guard)
}

// ขนาดจอ (หน้า About ของ Settings) ไม่รู้ = (0, 0)
pub fn screen_size() -> (usize, usize) {
    PANIC_SCREEN.lock().as_ref().map_or((0, 0), |s| (s.width(), s.height()))
}
