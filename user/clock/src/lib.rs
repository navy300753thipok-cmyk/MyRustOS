// clock — แอปนาฬิกา (ติดตั้งจาก App Store): นาฬิกาเข็ม + นาฬิกาจับเวลา (stopwatch)
//
// เข็มนาฬิกาต้องใช้ sin/cos หามุม แต่ core ของ Rust (ไม่มี std) ไม่มีให้ เราจึงเขียนเอง
// ด้วยอนุกรมเทย์เลอร์: sin x = x - x³/3! + x⁵/5! - x⁷/7! + ... (ยิ่งบวกหลายพจน์ยิ่งแม่น)
// stopwatch นับจาก timer interrupt (100 ครั้ง/วินาที) จึงละเอียด 1/100 วินาที

#![no_std]
extern crate alloc;

use ui::gfx::{text_width, Canvas, Rect, Rgb};
use ui::keyboard::Key;
use ui::rtc::{self, DateTime};
use alloc::format;

pub const PIXEL_WIDTH: i32 = 300;
pub const PIXEL_HEIGHT: i32 = 430;

const CENTER_X: i32 = 150;
const CENTER_Y: i32 = 138;
const RADIUS: i32 = 112;
const START_BUTTON: Rect = Rect::new(40, 392, 100, 28);
const RESET_BUTTON: Rect = Rect::new(160, 392, 100, 28);

const BACKGROUND: Rgb = Rgb(28, 28, 34);
const RING: Rgb = Rgb(70, 70, 82);
const FACE: Rgb = Rgb(240, 240, 244);
const MARK: Rgb = Rgb(40, 40, 48);
const HAND: Rgb = Rgb(30, 30, 36);
const SECOND_HAND: Rgb = Rgb(220, 60, 50);
const TEXT: Rgb = Rgb(230, 230, 235);
const DIM: Rgb = Rgb(140, 140, 150);
const BUTTON: Rgb = Rgb(60, 60, 70);
const GREEN: Rgb = Rgb(60, 160, 90);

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
fn point(fraction: f64, length: i32) -> (i32, i32) {
    let angle = fraction * 2.0 * PI;
    (CENTER_X + (sin(angle) * length as f64) as i32, CENTER_Y - (cos(angle) * length as f64) as i32)
}

// เส้นหนา: ไล่จุดทีละพิกเซลจากต้นถึงปลาย แล้ววาดสี่เหลี่ยมเล็ก ๆ ทุกจุด
fn line(c: &mut Canvas, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: Rgb) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let x = x0 + (x1 - x0) * i / steps;
        let y = y0 + (y1 - y0) * i / steps;
        c.fill_rect(Rect::new(x - width / 2, y - width / 2, width, width), color);
    }
}

pub struct Clock {
    time: DateTime,
    now: u64,
    last_read: u64,
    running: bool,
    started: u64,      // tick ที่กดเริ่มรอบล่าสุด
    accumulated: u64,  // เวลาที่จับไว้ก่อนกดหยุดครั้งล่าสุด (tick)
    last_drawn: u64,
}

impl Clock {
    pub fn new() -> Clock {
        let now = ui::pic::ticks();
        Clock { time: rtc::now(), now, last_read: now, running: false, started: 0, accumulated: 0, last_drawn: 0 }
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

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND);
        // Canvas วาดด้วยพิกัดจอ: เลื่อนทุกจุดของหน้าปัดไปที่มุมหน้าต่าง
        let (ox, oy) = (x, y);

        // หน้าปัด
        c.fill_circle(ox + CENTER_X, oy + CENTER_Y, RADIUS + 6, RING);
        c.fill_circle(ox + CENTER_X, oy + CENTER_Y, RADIUS, FACE);
        for i in 0..60 {
            let (px, py) = point(i as f64 / 60.0, RADIUS - 8);
            let size = if i % 5 == 0 { 5 } else { 2 };
            c.fill_rect(Rect::new(ox + px - size / 2, oy + py - size / 2, size, size), MARK);
        }
        for (number, label) in [(12, "12"), (3, "3"), (6, "6"), (9, "9")] {
            let (px, py) = point(number as f64 / 12.0, RADIUS - 26);
            c.draw_text(ox + px - text_width(label) / 2, oy + py - 8, label, MARK);
        }

        // เข็ม: ชั่วโมงเลื่อนตามนาที นาทีเลื่อนตามวินาที (ไม่กระโดดทีละช่อง)
        let t = &self.time;
        let seconds = t.second as f64;
        let minutes = t.minute as f64 + seconds / 60.0;
        let hours = (t.hour % 12) as f64 + minutes / 60.0;
        let hands = [(hours / 12.0, 58, 6, HAND), (minutes / 60.0, 88, 4, HAND), (seconds / 60.0, 98, 2, SECOND_HAND)];
        for (fraction, length, width, color) in hands {
            let (px, py) = point(fraction, length);
            line(c, ox + CENTER_X, oy + CENTER_Y, ox + px, oy + py, width, color);
        }
        c.fill_circle(ox + CENTER_X, oy + CENTER_Y, 6, SECOND_HAND);

        // เวลาแบบตัวเลข + วันที่
        let digital = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
        c.draw_text_scaled(ox + (PIXEL_WIDTH - text_width(&digital) * 2) / 2, oy + 262, &digital, TEXT, 2);
        let date = format!("{} {} {} {}", t.weekday_name(), t.day, t.month_name(), t.year);
        c.draw_text(ox + (PIXEL_WIDTH - text_width(&date)) / 2, oy + 298, &date, DIM);

        // stopwatch
        c.fill_rect(Rect::new(ox + 16, oy + 324, PIXEL_WIDTH - 32, 1), RING);
        c.draw_text(ox + 20, oy + 334, "Stopwatch", DIM);
        let e = self.elapsed();
        let hundredths = e % 100;
        let total_seconds = e / 100;
        let watch = format!("{:02}:{:02}.{:02}", total_seconds / 60 % 100, total_seconds % 60, hundredths);
        c.draw_text_scaled(ox + (PIXEL_WIDTH - text_width(&watch) * 2) / 2, oy + 352, &watch, TEXT, 2);

        let start = START_BUTTON;
        let reset = RESET_BUTTON;
        let (label, color) = if self.running { ("Stop", SECOND_HAND) } else { ("Start", GREEN) };
        c.fill_rect(Rect::new(ox + start.x, oy + start.y, start.w, start.h), color);
        c.draw_text(ox + start.x + (start.w - text_width(label)) / 2, oy + start.y + 6, label, TEXT);
        c.fill_rect(Rect::new(ox + reset.x, oy + reset.y, reset.w, reset.h), BUTTON);
        c.draw_text(ox + reset.x + (reset.w - text_width("Reset")) / 2, oy + reset.y + 6, "Reset", TEXT);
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
        Clock::draw(self, c, 0, 0)
    }
}

#[no_mangle]
fn main() -> i32 {
    ui::run("Clock", PIXEL_WIDTH, PIXEL_HEIGHT, Clock::new())
}
