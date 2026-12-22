// calculator — แอปเครื่องคิดเลข (ติดตั้งจาก App Store)
#![no_std]
extern crate alloc;

// ตัวคำนวณใช้ไฟล์เดียวกับคำสั่ง calc ของเคอร์เนล
#[path = "../../../src/calc.rs"]
mod calc;

use alloc::string::String;
use calc::{evaluate, format_number, CalcError};
use ui::gfx::{text_width, Canvas, Rect, Rgb};
use ui::keyboard::Key;

const BUTTON_W: i32 = 64;
const BUTTON_H: i32 = 48;
const GAP: i32 = 8;
const DISPLAY_H: i32 = 100;
const COLUMNS: i32 = 4;
const MAX_EXPRESSION: usize = 64;

pub const PIXEL_WIDTH: i32 = COLUMNS * BUTTON_W + (COLUMNS + 1) * GAP;
pub const PIXEL_HEIGHT: i32 = DISPLAY_H + 5 * BUTTON_H + 6 * GAP;

const BACKGROUND: Rgb = Rgb(30, 30, 36);
const SCREEN: Rgb = Rgb(18, 18, 22);
const DIGIT: Rgb = Rgb(64, 64, 72);
const OPERATOR: Rgb = Rgb(48, 48, 56);
const CLEAR: Rgb = Rgb(170, 62, 55);
const EQUALS: Rgb = Rgb(53, 132, 228);
const TEXT: Rgb = Rgb(240, 240, 245);
const DIM: Rgb = Rgb(140, 140, 150);
const ERROR: Rgb = Rgb(240, 110, 100);

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Insert(&'static str), // เติมข้อความนี้ต่อท้ายนิพจน์
    Clear,
    Back,
    Equals,
}

// ปุ่มทั้ง 20 ปุ่ม เรียงซ้ายไปขวา บนลงล่าง: (ป้ายบนปุ่ม, การทำงาน, สีปุ่ม)
// ในนิพจน์เก็บ * กับ / ตามแบบคอมพิวเตอร์ แต่ป้ายและจอแสดงเป็น x กับ ÷
const BUTTONS: [(&str, Action, Rgb); 20] = [
    ("C", Action::Clear, CLEAR),
    ("(", Action::Insert("("), OPERATOR),
    (")", Action::Insert(")"), OPERATOR),
    ("÷", Action::Insert("/"), OPERATOR),
    ("7", Action::Insert("7"), DIGIT),
    ("8", Action::Insert("8"), DIGIT),
    ("9", Action::Insert("9"), DIGIT),
    ("x", Action::Insert("*"), OPERATOR),
    ("4", Action::Insert("4"), DIGIT),
    ("5", Action::Insert("5"), DIGIT),
    ("6", Action::Insert("6"), DIGIT),
    ("-", Action::Insert("-"), OPERATOR),
    ("1", Action::Insert("1"), DIGIT),
    ("2", Action::Insert("2"), DIGIT),
    ("3", Action::Insert("3"), DIGIT),
    ("+", Action::Insert("+"), OPERATOR),
    ("<", Action::Back, OPERATOR),
    ("0", Action::Insert("0"), DIGIT),
    (".", Action::Insert("."), DIGIT),
    ("=", Action::Equals, EQUALS),
];

pub struct Calculator {
    expression: String,     // สิ่งที่กำลังพิมพ์ เช่น "12+3*4" (หลังกด = กลายเป็นผลลัพธ์)
    previous: String,       // นิพจน์ก่อนกด = แสดงตัวเล็กด้านบน
    error: Option<CalcError>,
    just_evaluated: bool,   // เพิ่งกด = ไป: กดตัวเลขต่อ = เริ่มใหม่, กดเครื่องหมายต่อ = ใช้ผลลัพธ์ต่อ
    pressed: Option<(usize, u64)>, // ปุ่มที่เพิ่งกด + เวลา (ไว้ทำให้ปุ่มสว่างแวบหนึ่ง)
}

impl Calculator {
    pub fn new() -> Calculator {
        Calculator {
            expression: String::new(),
            previous: String::new(),
            error: None,
            just_evaluated: false,
            pressed: None,
        }
    }

    fn press(&mut self, index: usize) {
        self.pressed = Some((index, ui::pic::ticks()));
        match BUTTONS[index].1 {
            Action::Insert(text) => self.insert(text),
            Action::Clear => {
                self.expression.clear();
                self.previous.clear();
                self.error = None;
                self.just_evaluated = false;
            }
            Action::Back => {
                if self.just_evaluated {
                    self.expression.clear();
                    self.just_evaluated = false;
                } else {
                    self.expression.pop();
                }
                self.error = None;
            }
            Action::Equals => self.equals(),
        }
    }

    fn insert(&mut self, text: &str) {
        let is_operator = matches!(text, "+" | "-" | "*" | "/");
        if self.just_evaluated {
            // หลังกด = : ถ้ากดเครื่องหมาย ใช้ผลลัพธ์ทำต่อ ถ้ากดตัวเลข เริ่มนิพจน์ใหม่
            if !is_operator || self.error.is_some() {
                self.expression.clear();
            }
            self.previous.clear();
            self.just_evaluated = false;
        }
        self.error = None;
        // กดเครื่องหมายซ้อนกัน = เปลี่ยนเครื่องหมาย (เช่น 5+ แล้วกด * ได้ 5*)
        // ยกเว้นลบหลังคูณ/หาร ใช้เป็นเลขติดลบได้ เช่น 5*-3
        if is_operator {
            if let Some(last) = self.expression.chars().last() {
                let replace = match last {
                    '+' | '-' => true,
                    '*' | '/' => text != "-",
                    _ => false,
                };
                if replace {
                    self.expression.pop();
                }
            }
        }
        if self.expression.len() + text.len() <= MAX_EXPRESSION {
            self.expression.push_str(text);
        }
    }

    fn equals(&mut self) {
        if self.expression.is_empty() {
            return;
        }
        match evaluate(&self.expression) {
            Ok(value) => {
                // mem::replace = ใส่ค่าใหม่แล้วคืนค่าเก่าออกมา (ย้ายข้อความไป previous โดยไม่ต้องก๊อป)
                self.previous = core::mem::replace(&mut self.expression, format_number(value));
                self.just_evaluated = true;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    pub fn key(&mut self, key: Key) {
        let label = match key {
            Key::Char('\n') | Key::Char('=') => "=",
            Key::Char('\u{8}') => "<",
            Key::Escape | Key::Delete | Key::Char('c') | Key::Char('C') => "C",
            Key::Char('*') | Key::Char('x') | Key::Char('X') => "x",
            Key::Char('/') => "÷",
            // ตัวเลขและเครื่องหมายอื่น ๆ: ป้ายตรงกับตัวที่กด
            Key::Char(c) => {
                let mut found = None;
                for (i, (label, _, _)) in BUTTONS.iter().enumerate() {
                    if label.len() == 1 && label.as_bytes()[0] == c as u8 && c.is_ascii() {
                        found = Some(i);
                    }
                }
                if let Some(i) = found {
                    self.press(i);
                }
                return;
            }
            _ => return,
        };
        if let Some(i) = BUTTONS.iter().position(|(l, _, _)| *l == label) {
            self.press(i);
        }
    }

    // คลิกเมาส์ที่ตำแหน่ง (x, y) นับจากมุมซ้ายบนของแอป
    pub fn click(&mut self, x: i32, y: i32) {
        for i in 0..BUTTONS.len() {
            if button_rect(i, 0, 0).contains(x, y) {
                self.press(i);
                return;
            }
        }
    }

    // ปุ่มที่กดสว่างค้างไว้ 0.12 วินาที แล้วกลับเป็นปกติ คืน true ถ้าต้องวาดใหม่
    pub fn update(&mut self, now: u64) -> bool {
        if let Some((_, time)) = self.pressed {
            if now - time >= 12 {
                self.pressed = None;
                return true;
            }
        }
        false
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND);

        // จอแสดงผล
        let screen = Rect::new(x + GAP, y + GAP, PIXEL_WIDTH - 2 * GAP, DISPLAY_H - GAP);
        c.fill_rect(screen, SCREEN);
        let right = screen.right() - 10;

        // บรรทัดบน (ตัวเล็ก): นิพจน์ก่อนกด = หรือคำตอบล่วงหน้าระหว่างพิมพ์
        let top_line = if self.just_evaluated {
            alloc::format!("{} =", pretty(&self.previous))
        } else {
            match evaluate(&self.expression) {
                Ok(v) if !self.expression.is_empty() => alloc::format!("= {}", format_number(v)),
                _ => String::new(),
            }
        };
        let top_line = fit(&top_line, (screen.w - 20) / 8);
        c.draw_text(right - text_width(&top_line), screen.y + 10, &top_line, DIM);

        // บรรทัดหลัก (ตัวใหญ่): ขยาย 2 เท่าถ้าพอ ไม่พอใช้ขนาดปกติ
        let main = if self.expression.is_empty() { String::from("0") } else { pretty(&self.expression) };
        let max_big = ((screen.w - 20) / 16) as usize;
        if main.chars().count() <= max_big {
            let w = text_width(&main) * 2;
            c.draw_text_scaled(right - w, screen.y + 32, &main, TEXT, 2);
        } else {
            let main = fit(&main, (screen.w - 20) / 8);
            c.draw_text(right - text_width(&main), screen.y + 40, &main, TEXT);
        }

        // ข้อความผิดพลาด
        if let Some(e) = self.error {
            c.draw_text(screen.x + 10, screen.bottom() - 20, e.message(), ERROR);
        }

        // ปุ่ม
        for (i, (label, _, color)) in BUTTONS.iter().enumerate() {
            let r = button_rect(i, x, y);
            let lit = matches!(self.pressed, Some((p, _)) if p == i);
            let color = if lit { lighten(*color) } else { *color };
            c.fill_rect(r, color);
            let w = text_width(label) * 2;
            c.draw_text_scaled(r.x + (r.w - w) / 2, r.y + (r.h - 32) / 2, label, TEXT, 2);
        }
    }
}

// ตำแหน่งปุ่มที่ index ในตาราง 4 คอลัมน์ (ox, oy = มุมซ้ายบนของแอป)
fn button_rect(index: usize, ox: i32, oy: i32) -> Rect {
    let col = index as i32 % COLUMNS;
    let row = index as i32 / COLUMNS;
    Rect::new(ox + GAP + col * (BUTTON_W + GAP), oy + DISPLAY_H + GAP + row * (BUTTON_H + GAP), BUTTON_W, BUTTON_H)
}

// แสดง * และ / ในรูปที่คนคุ้นเคย
fn pretty(expression: &str) -> String {
    expression.chars().map(|c| match c {
        '*' => 'x',
        '/' => '÷',
        c => c,
    }).collect() // collect ตัวอักษรทีละตัวกลับเป็น String
}

// ข้อความยาวเกินจอ: เก็บเฉพาะท้าย (ส่วนที่เพิ่งพิมพ์) แล้วใส่ ... ข้างหน้า
fn fit(text: &str, max_chars: i32) -> String {
    let count = text.chars().count();
    let max = max_chars.max(4) as usize;
    if count <= max {
        return String::from(text);
    }
    let mut out = String::from("...");
    out.extend(text.chars().skip(count - (max - 3)));
    out
}

fn lighten(c: Rgb) -> Rgb {
    Rgb(c.0.saturating_add(50), c.1.saturating_add(50), c.2.saturating_add(50))
}

impl ui::App for Calculator {
    fn key(&mut self, key: Key) {
        Calculator::key(self, key)
    }
    fn click(&mut self, x: i32, y: i32) {
        Calculator::click(self, x, y)
    }
    fn update(&mut self, now: u64) -> bool {
        Calculator::update(self, now)
    }
    fn draw(&self, c: &mut Canvas) {
        Calculator::draw(self, c, 0, 0)
    }
}

#[no_mangle]
fn main() -> i32 {
    ui::run("Calculator", PIXEL_WIDTH, PIXEL_HEIGHT, Calculator::new())
}
