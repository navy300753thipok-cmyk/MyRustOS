// clock — แอปนาฬิกา (ติดตั้งจาก App Store): นาฬิกาเข็ม + นาฬิกาจับเวลา (stopwatch)
//
// เข็มนาฬิกาต้องใช้ sin/cos หามุม แต่ core ของ Rust (ไม่มี std) ไม่มีให้ เราจึงเขียนเอง
// ด้วยอนุกรมเทย์เลอร์: sin x = x - x³/3! + x⁵/5! - x⁷/7! + ... (ยิ่งบวกหลายพจน์ยิ่งแม่น)
// stopwatch นับจาก timer interrupt (100 ครั้ง/วินาที) จึงละเอียด 1/100 วินาที

#![no_std]
extern crate alloc;

use ui::gfx::{text_width, text_width_big, Canvas, Rect, Rgb};
use ui::keyboard::Key;
use ui::rtc::{self, DateTime};
use ui::theme::{BUTTON, CARD_HOVER, DIM, LINE, PAGE, TEXT, WHITE};
use alloc::format;

pub const PIXEL_WIDTH: i32 = 300;
pub const PIXEL_HEIGHT: i32 = 430;

const CENTER_X: i32 = 150;
const CENTER_Y: i32 = 138;
const RADIUS: i32 = 112;
const START_BUTTON: Rect = Rect::new(40, 388, 104, 32);
const RESET_BUTTON: Rect = Rect::new(156, 388, 104, 32);

const FACE: Rgb = Rgb(240, 240, 244);
const MARK: Rgb = Rgb(40, 40, 48);
const HAND: Rgb = Rgb(30, 30, 36);
const GREEN: Rgb = Rgb(46, 160, 88);
const SECOND_HAND: Rgb = Rgb(235, 72, 60);

const PI: f64 = 3.141592653589793;

// sin ด้วยอนุกรมเทย์เลอร์ ก่อนอื่นย่อมุมให้อยู่ช่วง -π ถึง π (อนุกรมแม่นที่สุดใกล้ 0)
fn sin(mut x: f64) -> f64 {
    while x > PI {
        x -= 2.0 * PI;
    }
    while x < -PI {
        x += 2.0 * PI;
    }
    let mut term = x; // พจน์ปัจจุบัน: x^n / n!
    let mut sum = x;
    for n in 1..8 {
        // พจน์ถัดไป = พจน์เดิม × (-x²) / ((2n)(2n+1))
        term *= -x * x / ((2 * n) as f64 * (2 * n + 1) as f64);
        sum += term;
    }
    sum
}

fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}

// จุดบนวงกลม: มุมวัดจากเลข 12 ตามเข็มนาฬิกา (fraction 0.0-1.0 ของรอบ)
fn point(fraction: f64, length: i32) -> (f32, f32) {
    let angle = fraction * 2.0 * PI;
    (CENTER_X as f32 + (sin(angle) * length as f64) as f32, CENTER_Y as f32 - (cos(angle) * length as f64) as f32)
}

fn sqrt(x: f32) -> f32 {
    use core::arch::x86_64::{_mm_cvtss_f32, _mm_set_ss, _mm_sqrt_ss};
    // SAFETY: SSE มีใน CPU 64 บิตทุกตัว
    unsafe { _mm_cvtss_f32(_mm_sqrt_ss(_mm_set_ss(x))) }
}

// เส้นหนาปลายมน ขอบเรียบ: ทุกจุดรอบเส้นวัดว่าห่างจากเส้นเท่าไร ใกล้กว่าครึ่งความหนา = ทึบ คาบเกี่ยวขอบ = จาง
fn line(c: &mut Canvas, from: (f32, f32), to: (f32, f32), width: f32, color: Rgb) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let long = (dx * dx + dy * dy).max(0.01);
    let reach = width / 2.0 + 1.0;
    let (x0, x1) = (from.0.min(to.0) - reach, from.0.max(to.0) + reach);
    let (y0, y1) = (from.1.min(to.1) - reach, from.1.max(to.1) + reach);
    for y in y0 as i32..=y1 as i32 {
        for x in x0 as i32..=x1 as i32 {
            let (px, py) = (x as f32 - from.0, y as f32 - from.1);
            let t = ((px * dx + py * dy) / long).clamp(0.0, 1.0); // จุดบนเส้นที่ใกล้ที่สุด (0 = ต้น 1 = ปลาย)
            let (ex, ey) = (px - t * dx, py - t * dy);
            let cover = (width / 2.0 + 0.5 - sqrt(ex * ex + ey * ey)).clamp(0.0, 1.0);
            if cover > 0.0 {
                c.blend_rect(Rect::new(x, y, 1, 1), color, (cover * 255.0) as u32);
            }
        }
    }
}

fn disc(c: &mut Canvas, x: i32, y: i32, r: i32, color: Rgb) {
    c.blend_round(Rect::new(x - r, y - r, 2 * r + 1, 2 * r + 1), r, color, 255);
}

pub struct Clock {
    time: DateTime,
    now: u64,
    last_read: u64,
    running: bool,
    started: u64,      // tick ที่กดเริ่มรอบล่าสุด
    accumulated: u64,  // เวลาที่จับไว้ก่อนกดหยุดครั้งล่าสุด (tick)
    last_drawn: u64,
    hot: Option<Rect>, // ปุ่มที่เมาส์ชี้อยู่
}

impl Clock {
    pub fn new() -> Clock {
        let now = ui::pic::ticks();
        Clock { time: rtc::now(), now, last_read: now, running: false, started: 0, accumulated: 0, last_drawn: 0, hot: None }
    }

    fn elapsed(&self) -> u64 {
        self.accumulated + if self.running { self.now - self.started } else { 0 }
    }

    fn start_stop(&mut self) {
        if self.running {
            self.accumulated += self.now - self.started;
            self.running = false;
        } else {
            self.started = self.now;
            self.running = true;
        }
    }

    fn reset(&mut self) {
        self.running = false;
        self.accumulated = 0;
    }

    pub fn key(&mut self, key: Key) {
        match key {
            Key::Char(' ') | Key::Char('\n') => self.start_stop(),
            Key::Char('r') | Key::Char('R') => self.reset(),
            _ => {}
        }
    }

    pub fn click(&mut self, x: i32, y: i32) {
        if START_BUTTON.contains(x, y) {
            self.start_stop();
        } else if RESET_BUTTON.contains(x, y) {
            self.reset();
        }
    }

    // คืน true ถ้าต้องวาดใหม่: วินาทีเปลี่ยน หรือ stopwatch เดินอยู่ (วาดทุก 0.05 วินาที)
    pub fn update(&mut self, now: u64) -> bool {
        self.now = now;
        let mut changed = false;
        if now - self.last_read >= 10 {
            self.last_read = now;
            let time = rtc::now();
            if time != self.time {
                self.time = time;
                changed = true;
            }
        }
        if self.running && now - self.last_drawn >= 5 {
            changed = true;
        }
        if changed {
            self.last_drawn = now;
        }
        changed
    }

    pub fn draw(&self, c: &mut Canvas) {
        c.fill_rect(Rect::new(0, 0, PIXEL_WIDTH, PIXEL_HEIGHT), PAGE.now());

        // หน้าปัด: ขีดนาที (ขีดชั่วโมงหนาและยาวกว่า) + ตัวเลข
        disc(c, CENTER_X, CENTER_Y, RADIUS + 5, LINE.now());
        disc(c, CENTER_X, CENTER_Y, RADIUS, FACE);
        for i in 0..60 {
            let (long, width) = if i % 5 == 0 { (9, 2.6) } else { (4, 1.2) };
            let at = i as f64 / 60.0;
            line(c, point(at, RADIUS - 5 - long), point(at, RADIUS - 5), width, MARK);
        }
        for (number, label) in [(12, "12"), (3, "3"), (6, "6"), (9, "9")] {
            let (px, py) = point(number as f64 / 12.0, RADIUS - 28);
            c.draw_text_bold(px as i32 - text_width(label) / 2, py as i32 - 8, label, MARK);
        }

        // เข็ม: ชั่วโมงเลื่อนตามนาที นาทีเลื่อนตามวินาที (ไม่กระโดดทีละช่อง)
        let t = &self.time;
        let seconds = t.second as f64;
        let minutes = t.minute as f64 + seconds / 60.0;
        let hours = (t.hour % 12) as f64 + minutes / 60.0;
        let hands = [(hours / 12.0, 56, 6.0, HAND), (minutes / 60.0, 86, 4.0, HAND), (seconds / 60.0, 96, 1.8, SECOND_HAND)];
        for (fraction, length, width, color) in hands {
            line(c, (CENTER_X as f32, CENTER_Y as f32), point(fraction, length), width, color);
        }
        disc(c, CENTER_X, CENTER_Y, 5, SECOND_HAND);

        // เวลาแบบตัวเลข + วันที่
        let middle = |w: i32| (PIXEL_WIDTH - w) / 2;
        let digital = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
        c.draw_text_scaled(middle(text_width_big(&digital)), 262, &digital, TEXT.now(), 2);
        let date = format!("{} {} {} {}", t.weekday_name(), t.day, t.month_name(), t.year);
        c.draw_text(middle(text_width(&date)), 294, &date, DIM.now());

        // stopwatch
        c.fill_rect(Rect::new(16, 322, PIXEL_WIDTH - 32, 1), LINE.now());
        c.draw_text(20, 331, "Stopwatch", DIM.now());
        let e = self.elapsed();
        let (total_seconds, hundredths) = (e / 100, e % 100);
        let watch = format!("{:02}:{:02}.{:02}", total_seconds / 60 % 100, total_seconds % 60, hundredths);
        c.draw_text_scaled(middle(text_width_big(&watch)), 348, &watch, TEXT.now(), 2);

        let (label, color) = if self.running { ("Stop", SECOND_HAND) } else { ("Start", GREEN) };
        for (r, label, color, ink) in [(START_BUTTON, label, color, WHITE), (RESET_BUTTON, "Reset", BUTTON.now(), TEXT.now())] {
            let hot = self.hot == Some(r);
            c.blend_round(r, 8, if hot && color == BUTTON.now() { CARD_HOVER.now() } else { color }, 255);
            if hot && color != BUTTON.now() {
                c.blend_round(r, 8, WHITE, 28);
            }
            c.draw_text(r.x + (r.w - text_width(label)) / 2, r.y + 8, label, ink);
        }
    }
}

impl ui::App for Clock {
    fn key(&mut self, key: Key) {
        Clock::key(self, key)
    }
    fn click(&mut self, x: i32, y: i32) {
        Clock::click(self, x, y)
    }
    fn update(&mut self, now: u64) -> bool {
        Clock::update(self, now)
    }
    fn draw(&self, c: &mut Canvas) {
        Clock::draw(self, c)
    }
    fn menus(&self) -> &'static str {
        "#Stopwatch\n1\tStart / Stop\tSpace\n2\tReset\tR"
    }
    fn menu(&mut self, item: u32) {
        if item == 1 { self.start_stop() } else { self.reset() }
    }
    fn hover(&mut self, x: i32, y: i32) -> bool {
        let hot = [START_BUTTON, RESET_BUTTON].into_iter().find(|r| r.contains(x, y));
        core::mem::replace(&mut self.hot, hot) != hot
    }
}

#[no_mangle]
fn main() -> i32 {
    ui::run("Clock", PIXEL_WIDTH, PIXEL_HEIGHT, Clock::new())
}
