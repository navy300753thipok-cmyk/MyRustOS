// calendar — แอปปฏิทิน (ติดตั้งจาก App Store)
#![no_std]
extern crate alloc;

// calendar.rs อ้างถึง crate::rtc: ที่นี่คือ rtc ของ ui
use ui::rtc;
#[allow(dead_code)]
#[path = "../../../src/calendar.rs"]
mod days;

use alloc::format;
use days::{days_in_month, first_weekday, MONTHS};
use rtc::DateTime;
use ui::gfx::{text_width, Canvas, Rect, Rgb};
use ui::keyboard::Key;
use ui::theme::{ACCENT, BAD, BUTTON, CARD, CARD_HOVER, DIM, FAINT, PAGE, TEXT, WHITE};

const DAY_HEADERS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

const MARGIN: i32 = 16;
const CELL_W: i32 = 48;
const CELL_H: i32 = 40;
const GRID_Y: i32 = 88; // ใต้ชื่อเดือนและชื่อวัน
pub const PIXEL_WIDTH: i32 = MARGIN * 2 + CELL_W * 7;
pub const PIXEL_HEIGHT: i32 = GRID_Y + CELL_H * 6 + 56;

const PREVIOUS: Rect = Rect { x: PIXEL_WIDTH - MARGIN - 72, y: 14, w: 32, h: 32 };
const NEXT: Rect = Rect { x: PIXEL_WIDTH - MARGIN - 32, y: 14, w: 32, h: 32 };
const TODAY: Rect = Rect { x: MARGIN, y: PIXEL_HEIGHT - 46, w: CELL_W * 7, h: 34 };

pub struct Calendar {
    year: u16,
    month: u8,
    today: DateTime,
    checked: u64,      // เวลาที่ดูวันที่ครั้งล่าสุด
    hot: Option<Rect>, // ปุ่มหรือช่องที่เมาส์ชี้อยู่
}

impl Calendar {
    pub fn new() -> Calendar {
        let today = rtc::now();
        Calendar { year: today.year, month: today.month, today, checked: 0, hot: None }
    }

    fn go_today(&mut self) {
        (self.year, self.month) = (self.today.year, self.today.month);
    }

    // เลื่อนไปกี่เดือนก็ได้: นับเป็นเดือนรวมทั้งหมดก่อน แล้วค่อยแยกกลับเป็นปีกับเดือน (อยู่ในปี 1-9999 เสมอ)
    fn step(&mut self, months: i32) {
        let total = (self.year as i32 * 12 + self.month as i32 - 1 + months).clamp(12, 9999 * 12 + 11);
        self.year = (total / 12) as u16;
        self.month = (total % 12) as u8 + 1;
    }

    // ช่องที่ index (0-41): กรอบ วันที่ และอยู่เดือนไหน (-1 เดือนก่อน, 0 เดือนนี้, 1 เดือนหน้า)
    fn cell(&self, index: i32) -> (Rect, i32, i32) {
        let r = Rect::new(MARGIN + index % 7 * CELL_W, GRID_Y + index / 7 * CELL_H, CELL_W, CELL_H);
        let day = index - first_weekday(self.year, self.month) as i32 + 1;
        let last = days_in_month(self.year, self.month) as i32;
        if day < 1 {
            let before = if self.month == 1 { 31 } else { days_in_month(self.year, self.month - 1) as i32 };
            (r, day + before, -1)
        } else if day > last {
            (r, day - last, 1)
        } else {
            (r, day, 0)
        }
    }

    // สิ่งที่คลิกได้ใต้ตำแหน่งนี้: กรอบ + เลื่อนไปกี่เดือน (None = กลับมาวันนี้)
    fn target(&self, x: i32, y: i32) -> Option<(Rect, Option<i32>)> {
        let buttons = [(PREVIOUS, Some(-1)), (NEXT, Some(1)), (TODAY, None)];
        if let Some(found) = buttons.into_iter().find(|(r, _)| r.contains(x, y)) {
            return Some(found);
        }
        // วันของเดือนข้าง ๆ (สีจาง) คลิกแล้วไปเดือนนั้น
        (0..42).map(|i| self.cell(i)).find(|(r, _, side)| *side != 0 && r.contains(x, y)).map(|(r, _, side)| (r, Some(side)))
    }
}

fn center(c: &mut Canvas, r: Rect, text: &str, color: Rgb) {
    c.draw_text(r.x + (r.w - text_width(text)) / 2, r.y + (r.h - 16) / 2, text, color);
}

impl ui::App for Calendar {
    fn key(&mut self, key: Key) {
        match key {
            Key::Left | Key::PageUp => self.step(-1),
            Key::Right | Key::PageDown => self.step(1),
            Key::Up => self.step(-12),
            Key::Down => self.step(12),
            Key::Home | Key::Char('t') | Key::Char('T') => self.go_today(),
            _ => {}
        }
        self.hot = None;
    }

    fn click(&mut self, x: i32, y: i32) {
        match self.target(x, y) {
            Some((_, Some(months))) => self.step(months),
            Some((_, None)) => self.go_today(),
            None => {}
        }
        self.hot = self.target(x, y).map(|(r, _)| r);
    }

    fn menus(&self) -> &'static str {
        "#View\n1\tNext month\tRight\n2\tPrevious month\tLeft\n-\n3\tNext year\tDown\n4\tPrevious year\tUp\n-\n5\tGo to today\tT"
    }

    fn menu(&mut self, item: u32) {
        match item {
            1 => self.step(1),
            2 => self.step(-1),
            3 => self.step(12),
            4 => self.step(-12),
            _ => self.go_today(),
        }
    }

    fn hover(&mut self, x: i32, y: i32) -> bool {
        let hot = self.target(x, y).map(|(r, _)| r);
        let changed = hot != self.hot;
        self.hot = hot;
        changed
    }

    fn wheel(&mut self, lines: i32) -> bool {
        self.step(lines.signum());
        self.hot = None;
        true
    }

    // ดูวันที่วินาทีละครั้ง: เปิดทิ้งไว้ข้ามเที่ยงคืน วงกลมวันนี้ต้องย้ายตาม
    fn update(&mut self, now: u64) -> bool {
        if now < self.checked + 100 {
            return false;
        }
        self.checked = now;
        let today = rtc::now();
        let changed = (today.year, today.month, today.day) != (self.today.year, self.today.month, self.today.day);
        self.today = today;
        changed
    }

    fn draw(&self, c: &mut Canvas) {
        c.fill_rect(Rect::new(0, 0, PIXEL_WIDTH, PIXEL_HEIGHT), PAGE.now());
        c.draw_text_scaled(MARGIN, 14, &format!("{} {}", MONTHS[self.month as usize - 1], self.year), TEXT.now(), 2);
        for (r, sign) in [(PREVIOUS, "<"), (NEXT, ">")] {
            c.blend_round(r, 8, if self.hot == Some(r) { CARD_HOVER.now() } else { BUTTON.now() }, 255);
            center(c, r, sign, TEXT.now());
        }
        for (i, name) in DAY_HEADERS.iter().enumerate() {
            center(c, Rect::new(MARGIN + i as i32 * CELL_W, GRID_Y - 26, CELL_W, 20), name, DIM.now());
        }

        let t = self.today;
        let this_month = (t.year, t.month) == (self.year, self.month);
        for i in 0..42 {
            let (r, day, side) = self.cell(i);
            if self.hot == Some(r) {
                c.blend_round(Rect::new(r.x + 4, r.y + 2, r.w - 8, r.h - 4), 8, CARD.now(), 255);
            }
            let color = if side != 0 {
                FAINT.now()
            } else if this_month && day == t.day as i32 {
                c.fill_circle(r.x + r.w / 2 - 1, r.y + r.h / 2 - 1, 16, ACCENT);
                WHITE
            } else if i % 7 == 0 || i % 7 == 6 {
                BAD.now()
            } else {
                TEXT.now()
            };
            center(c, r, &format!("{}", day), color);
        }

        c.blend_round(TODAY, 8, if self.hot == Some(TODAY) { CARD_HOVER.now() } else { CARD.now() }, 255);
        c.draw_text(TODAY.x + 14, TODAY.y + 9, "Today", DIM.now());
        let date = format!("{} {} {} {}", t.weekday_name(), t.day, MONTHS[t.month as usize - 1], t.year);
        c.draw_text(TODAY.x + TODAY.w - 14 - text_width(&date), TODAY.y + 9, &date, TEXT.now());
    }
}

#[no_mangle]
fn main() -> i32 {
    ui::run("Calendar", PIXEL_WIDTH, PIXEL_HEIGHT, Calendar::new())
}
