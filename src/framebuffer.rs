// framebuffer.rs — จอกราฟิกจริง + back buffer
//
// แนวคิด:
// - ถ้าวาดลงจอจริงทีละชั้น (พื้นหลัง → หน้าต่าง → ตัวหนังสือ) คนดูจะเห็นจอกะพริบ เพราะเห็นตอนวาดค้างครึ่ง ๆ
// - วิธีแก้มาตรฐานคือ "double buffering": วาดทุกอย่างลง back buffer ในหน่วยความจำปกติก่อน
//   เสร็จแล้วค่อยก๊อปเฉพาะส่วนที่เปลี่ยนไปที่จอจริงในครั้งเดียว
// - ลูกศรเมาส์วาดบนจอจริงทับไว้อีกชั้น จะได้ขยับเมาส์โดยไม่ต้องวาดทั้งฉากใหม่

use crate::gfx::{Canvas, PixelFormat, Rect};
use crate::multiboot::FramebufferInfo;
use crate::spin::SpinLock;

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

    // Canvas ที่วาดลงจอจริงตรง ๆ
    // unsafe: สร้าง slice จาก address ดิบ เรารับรองว่าหน่วยความจำจอมีอยู่จริงและ map ไว้แล้ว (boot.s map 4 GiB)
    pub fn front(&self) -> Canvas<'static> {
        let pixels = unsafe { core::slice::from_raw_parts_mut(self.base as *mut u32, self.stride * self.height) };
        Canvas::new(pixels, self.width, self.height, self.stride, self.format)
    }

    // เรียก draw ให้วาดลง back buffer แล้วก๊อปส่วน dirty ไปจอจริง
    // F: FnOnce(&mut Canvas) = รับ "ฟังก์ชันอะไรก็ได้ที่รับ Canvas" (closure) เข้ามาเป็นพารามิเตอร์
    pub fn render<F: FnOnce(&mut Canvas)>(&self, dirty: Rect, draw: F) {
        let mut back = BACK_BUFFER.lock();
        let len = self.width * self.height;
        {
            let mut canvas = Canvas::new(&mut back[..len], self.width, self.height, self.width, self.format);
            canvas.set_clip(dirty); // วาดเฉพาะส่วนที่เปลี่ยน ส่วนอื่นใน back buffer ยังเป็นภาพเดิม
            draw(&mut canvas);
        }
        self.copy_to_front(&back[..len], dirty);
    }

    // ก๊อปพื้นที่ r จาก back buffer ไปจอจริง (ใช้ลบลูกศรเมาส์ตัวเก่าด้วย)
    pub fn restore(&self, r: Rect) {
        let back = BACK_BUFFER.lock();
        self.copy_to_front(&back[..self.width * self.height], r);
    }

    fn copy_to_front(&self, back: &[u32], r: Rect) {
        let r = r.intersect(self.bounds());
        if r.is_empty() {
            return;
        }
        for y in r.y as usize..r.bottom() as usize {
            let src = &back[y * self.width + r.x as usize..][..r.w as usize];
            // copy_nonoverlapping = ก๊อปหน่วยความจำทั้งแถวทีเดียว (แบบ memcpy) เร็วกว่าก๊อปทีละพิกเซล
            unsafe {
                let dst = (self.base as *mut u32).add(y * self.stride + r.x as usize);
                core::ptr::copy_nonoverlapping(src.as_ptr(), dst, r.w as usize);
            }
        }
    }
}

// ให้ panic handler ขอจอไปวาด (ไม่รอถ้ามีคนถือล็อกอยู่ กันค้าง)
pub fn panic_screen() -> Option<Screen> {
    PANIC_SCREEN.try_lock().and_then(|guard| *guard)
}

// ขนาดจอ (หน้า About ของ Settings) ไม่รู้ = (0, 0)
pub fn screen_size() -> (usize, usize) {
    PANIC_SCREEN.lock().as_ref().map_or((0, 0), |s| (s.width(), s.height()))
}
