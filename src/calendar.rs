// calendar.rs — ปฏิทินรายเดือน (แอป Calendar และคำสั่ง cal แบบ Unix)
//
// คำนวณเองทั้งหมด: วันแรกของเดือนตรงกับวันอะไร (สูตรของ Sakamoto ใน rtc.rs)
// และเดือนนี้มีกี่วัน (กุมภาพันธ์ 29 วันในปีอธิกสุรทิน)

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::keyboard::Key;
use crate::rtc::{self, DateTime};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
const DAY_HEADERS: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

const MARGIN: i32 = 12;
const CELL_W: i32 = 44;
const CELL_H: i32 = 36;
const HEADER: i32 = 44;
const DAYS_ROW: i32 = 24;
pub const PIXEL_WIDTH: i32 = MARGIN * 2 + CELL_W * 7;
pub const PIXEL_HEIGHT: i32 = HEADER + DAYS_ROW + CELL_H * 6 + 30;

const BACKGROUND: Rgb = Rgb(246, 246, 248);
const TEXT: Rgb = Rgb(30, 30, 36);
const DIM: Rgb = Rgb(130, 130, 140);
const WEEKEND: Rgb = Rgb(200, 60, 60);
const ACCENT: Rgb = Rgb(53, 132, 228);
const BUTTON: Rgb = Rgb(225, 225, 232);

// ปีอธิกสุรทิน: หาร 4 ลงตัว ยกเว้นหาร 100 ลงตัว แต่ถ้าหาร 400 ลงตัวก็นับ
pub fn is_leap(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn first_weekday(year: u16, month: u8) -> usize {
    DateTime { year, month, day: 1, hour: 0, minute: 0, second: 0 }.weekday()
}

// ข้อความปฏิทินแบบคำสั่ง cal ของ Unix (บรรทัดละสัปดาห์)
pub fn month_text(year: u16, month: u8) -> Vec<String> {
    let mut lines = Vec::new();
    let title = format!("{} {}", MONTHS[month as usize - 1], year);
    lines.push(format!("{:^20}", title)); // {:^20} = จัดกึ่งกลางในความกว้าง 20
    lines.push(String::from("Su Mo Tu We Th Fr Sa"));
    let mut line = String::new();
    let first = first_weekday(year, month);
    for _ in 0..first {
        line.push_str("   ");
    }
    for day in 1..=days_in_month(year, month) {
        line.push_str(&format!("{:2} ", day));
        if (first + day as usize) % 7 == 0 {
            lines.push(String::from(line.trim_end()));
            line.clear();
        }
    }
    if !line.is_empty() {
        lines.push(String::from(line.trim_end()));
    }
    lines
}

pub struct Calendar {
    year: u16,
    month: u8,
}

impl Calendar {
    pub fn new() -> Calendar {
        let today = rtc::now();
        Calendar { year: today.year, month: today.month }
    }

    fn previous(&mut self) {
        if self.month == 1 {
            self.month = 12;
            self.year -= 1;
        } else {
            self.month -= 1;
        }
    }

    fn next(&mut self) {
        if self.month == 12 {
            self.month = 1;
            self.year += 1;
        } else {
            self.month += 1;
        }
    }

    pub fn key(&mut self, key: Key) {
        match key {
            Key::Left | Key::PageUp => self.previous(),
            Key::Right | Key::PageDown => self.next(),
            Key::Up => self.year -= 1,
            Key::Down => self.year += 1,
            Key::Home | Key::Char('t') | Key::Char('T') => *self = Calendar::new(),
            _ => {}
        }
    }

    pub fn click(&mut self, x: i32, y: i32) {
        if y < HEADER {
            if x < MARGIN + 40 {
                self.previous();
            } else if x > PIXEL_WIDTH - MARGIN - 40 {
                self.next();
            }
        } else if y > PIXEL_HEIGHT - 30 {
            *self = Calendar::new(); // คลิกแถบล่าง = กลับมาเดือนนี้
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND);

        // หัว: ปุ่ม < ชื่อเดือน ปี >
        let prev = Rect::new(x + MARGIN, y + 8, 32, 28);
        let next = Rect::new(x + PIXEL_WIDTH - MARGIN - 32, y + 8, 32, 28);
        c.fill_rect(prev, BUTTON);
        c.fill_rect(next, BUTTON);
        c.draw_text(prev.x + 12, prev.y + 6, "<", TEXT);
        c.draw_text(next.x + 12, next.y + 6, ">", TEXT);
        let title = format!("{} {}", MONTHS[self.month as usize - 1], self.year);
        c.draw_text(x + (PIXEL_WIDTH - text_width(&title)) / 2, y + 14, &title, TEXT);

        let grid_x = x + MARGIN;
        for (i, name) in DAY_HEADERS.iter().enumerate() {
            let color = if i == 0 || i == 6 { WEEKEND } else { DIM };
            c.draw_text(grid_x + i as i32 * CELL_W + (CELL_W - 16) / 2, y + HEADER + 2, name, color);
        }

        let today = rtc::now();
        let first = first_weekday(self.year, self.month);
        for day in 1..=days_in_month(self.year, self.month) {
            let index = first + day as usize - 1;
            let (col, row) = ((index % 7) as i32, (index / 7) as i32);
            let cell = Rect::new(grid_x + col * CELL_W, y + HEADER + DAYS_ROW + row * CELL_H, CELL_W, CELL_H);
            let is_today = today.year == self.year && today.month == self.month && today.day == day;
            let label = format!("{}", day);
            let tx = cell.x + (CELL_W - text_width(&label)) / 2;
            if is_today {
                c.fill_circle(cell.x + CELL_W / 2, cell.y + CELL_H / 2, 15, ACCENT);
                c.draw_text(tx, cell.y + 10, &label, Rgb(255, 255, 255));
            } else {
                let color = if col == 0 || col == 6 { WEEKEND } else { TEXT };
                c.draw_text(tx, cell.y + 10, &label, color);
            }
        }

        let hint = "< > month   Up/Down year   T today";
        c.draw_text(x + (PIXEL_WIDTH - text_width(hint)) / 2, y + PIXEL_HEIGHT - 24, hint, DIM);
    }
}
