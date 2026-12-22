// mines.rs — เกมหาระเบิด (Minesweeper): คลิกซ้ายเปิดช่อง คลิกขวาปักธง
//
// กติกา: ตัวเลขในช่อง = มีระเบิดกี่ลูกในแปดช่องรอบ ๆ เปิดช่องปลอดภัยครบทุกช่อง = ชนะ เปิดเจอระเบิด = แพ้
// คลิกแรกปลอดภัยเสมอ: เราวางระเบิดหลังคลิกแรก โดยเว้นช่องนั้นและรอบ ๆ ไว้
//
// แนวคิดโปรแกรม: เปิดช่องที่เป็น 0 (ไม่มีระเบิดรอบ ๆ) ต้องเปิดช่องรอบ ๆ ต่อเองเป็นทอด ๆ (flood fill)
// ใช้ Vec เป็น "กองงานที่ต้องทำ" (stack) แทนการเรียกฟังก์ชันซ้อนตัวเอง เพราะ stack ของ CPU มีจำกัด

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::keyboard::Key;
use alloc::format;
use alloc::vec::Vec;

const COLS: usize = 14;
const ROWS: usize = 12;
const MINES: usize = 24;
const CELL: i32 = 24;
const HUD: i32 = 36;
pub const PIXEL_WIDTH: i32 = COLS as i32 * CELL;
pub const PIXEL_HEIGHT: i32 = HUD + ROWS as i32 * CELL;

const BACKGROUND: Rgb = Rgb(34, 34, 40);
const HIDDEN: Rgb = Rgb(84, 92, 110);
const HIDDEN_LIGHT: Rgb = Rgb(110, 120, 140);
const OPEN: Rgb = Rgb(200, 200, 205);
const GRID: Rgb = Rgb(160, 160, 168);
const TEXT: Rgb = Rgb(230, 230, 235);
const FLAG: Rgb = Rgb(235, 80, 70);
const BOOM: Rgb = Rgb(220, 50, 40);
// สีตัวเลข 1-8 แบบเกมต้นฉบับ (1 น้ำเงิน, 2 เขียว, 3 แดง, ...)
const NUMBER_COLORS: [Rgb; 8] = [
    Rgb(30, 80, 220),
    Rgb(20, 130, 40),
    Rgb(210, 40, 40),
    Rgb(30, 30, 140),
    Rgb(130, 30, 30),
    Rgb(20, 130, 130),
    Rgb(0, 0, 0),
    Rgb(90, 90, 90),
];

#[derive(Clone, Copy, PartialEq)]
enum Cover {
    Hidden,
    Flagged,
    Open,
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Ready, // ยังไม่คลิกครั้งแรก (ยังไม่วางระเบิด)
    Playing,
    Won,
    Lost,
}

pub struct Mines {
    mine: [[bool; COLS]; ROWS],
    cover: [[Cover; COLS]; ROWS],
    status: Status,
    started: u64,  // tick ที่เริ่มเล่น
    finished: u64, // tick ที่จบ
    now: u64,
    exploded: Option<(usize, usize)>,
    rng: u64,
}

impl Mines {
    pub fn new() -> Mines {
        Mines {
            mine: [[false; COLS]; ROWS],
            cover: [[Cover::Hidden; COLS]; ROWS],
            status: Status::Ready,
            started: 0,
            finished: 0,
            now: 0,
            exploded: None,
            rng: unsafe { core::arch::x86_64::_rdtsc() } | 1,
        }
    }

    fn random(&mut self) -> u64 {
        // xorshift: สุ่มเลขแบบง่าย (แบบเดียวกับเกมงู)
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    // วางระเบิดสุ่ม ไม่ให้อยู่ในช่องที่คลิกแรกและแปดช่องรอบ ๆ
    fn place_mines(&mut self, safe_row: usize, safe_col: usize) {
        let mut placed = 0;
        while placed < MINES {
            let r = (self.random() % ROWS as u64) as usize;
            let c = (self.random() % COLS as u64) as usize;
            let near = r.abs_diff(safe_row) <= 1 && c.abs_diff(safe_col) <= 1;
            if !near && !self.mine[r][c] {
                self.mine[r][c] = true;
                placed += 1;
            }
        }
    }

    // ช่องรอบ ๆ (r, c) ที่อยู่ในกระดาน
    // impl Iterator = คืน "ตัวไล่ค่า" โดยไม่ต้องบอกชื่อ type ยาว ๆ ของมัน
    fn neighbours(r: usize, c: usize) -> impl Iterator<Item = (usize, usize)> {
        (-1i32..=1).flat_map(move |dr| (-1i32..=1).map(move |dc| (dr, dc))).filter_map(move |(dr, dc)| {
            let (nr, nc) = (r as i32 + dr, c as i32 + dc);
            let inside = nr >= 0 && nc >= 0 && (nr as usize) < ROWS && (nc as usize) < COLS;
            if inside && (dr, dc) != (0, 0) { Some((nr as usize, nc as usize)) } else { None }
        })
    }

    fn count_around(&self, r: usize, c: usize) -> usize {
        Self::neighbours(r, c).filter(|&(nr, nc)| self.mine[nr][nc]).count()
    }

    fn reveal(&mut self, r: usize, c: usize) {
        if self.status == Status::Ready {
            self.place_mines(r, c);
            self.status = Status::Playing;
            self.started = self.now;
        }
        if self.status != Status::Playing || self.cover[r][c] != Cover::Hidden {
            return;
        }
        if self.mine[r][c] {
            self.status = Status::Lost;
            self.finished = self.now;
            self.exploded = Some((r, c));
            return;
        }
        // flood fill: เปิดช่องนี้ ถ้าเป็น 0 เปิดรอบ ๆ ต่อ
        let mut todo = Vec::new();
        todo.push((r, c));
        while let Some((r, c)) = todo.pop() {
            if self.cover[r][c] != Cover::Hidden {
                continue;
            }
            self.cover[r][c] = Cover::Open;
            if self.count_around(r, c) == 0 {
                todo.extend(Self::neighbours(r, c));
            }
        }
        // ชนะเมื่อทุกช่องที่ไม่ใช่ระเบิดถูกเปิดหมด
        let all_open = (0..ROWS).all(|r| (0..COLS).all(|c| self.mine[r][c] || self.cover[r][c] == Cover::Open));
        if all_open {
            self.status = Status::Won;
            self.finished = self.now;
        }
    }

    fn toggle_flag(&mut self, r: usize, c: usize) {
        if matches!(self.status, Status::Won | Status::Lost) {
            return;
        }
        self.cover[r][c] = match self.cover[r][c] {
            Cover::Hidden => Cover::Flagged,
            Cover::Flagged => Cover::Hidden,
            Cover::Open => Cover::Open,
        };
    }

    fn cell_at(x: i32, y: i32) -> Option<(usize, usize)> {
        if x < 0 || y < HUD || x >= PIXEL_WIDTH || y >= PIXEL_HEIGHT {
            return None;
        }
        Some((((y - HUD) / CELL) as usize, (x / CELL) as usize))
    }

    // คลิกซ้าย: เปิดช่อง หรือคลิกแถบบนเพื่อเริ่มใหม่
    pub fn click(&mut self, x: i32, y: i32) {
        if y < HUD {
            *self = Mines::new();
            return;
        }
        if let Some((r, c)) = Self::cell_at(x, y) {
            self.reveal(r, c);
        }
    }

    pub fn right_click(&mut self, x: i32, y: i32) {
        if let Some((r, c)) = Self::cell_at(x, y) {
            self.toggle_flag(r, c);
        }
    }

    pub fn key(&mut self, key: Key) {
        if let Key::Char(' ') | Key::Char('n') | Key::Char('N') = key {
            *self = Mines::new();
        }
    }

    // อัปเดตนาฬิกาจับเวลา คืน true ถ้าเลขวินาทีเปลี่ยน
    pub fn update(&mut self, now: u64) -> bool {
        let before = self.elapsed();
        self.now = now;
        self.status == Status::Playing && self.elapsed() != before
    }

    fn elapsed(&self) -> u64 {
        let end = match self.status {
            Status::Ready => return 0,
            Status::Playing => self.now,
            Status::Won | Status::Lost => self.finished,
        };
        (end - self.started) / crate::pic::TIMER_HZ
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND);

        // แถบบน: ระเบิดที่เหลือ (ตามธงที่ปัก), สถานะ, เวลา
        let flags = self.cover.iter().flatten().filter(|&&cv| cv == Cover::Flagged).count();
        let left = MINES as i32 - flags as i32;
        c.draw_text(x + 10, y + 10, &format!("Mines {}", left), TEXT);
        let (message, color) = match self.status {
            Status::Ready => ("Click a square", TEXT),
            Status::Playing => ("Right click = flag", Rgb(170, 170, 180)),
            Status::Won => ("You win! Click here", Rgb(110, 220, 130)),
            Status::Lost => ("Boom! Click here", FLAG),
        };
        c.draw_text(x + (PIXEL_WIDTH - text_width(message)) / 2, y + 10, message, color);
        let time = format!("{:03}", self.elapsed().min(999));
        c.draw_text(x + PIXEL_WIDTH - 10 - text_width(&time), y + 10, &time, TEXT);

        let over = matches!(self.status, Status::Won | Status::Lost);
        for r in 0..ROWS {
            for col in 0..COLS {
                let cell = Rect::new(x + col as i32 * CELL, y + HUD + r as i32 * CELL, CELL, CELL);
                let mine = self.mine[r][col];
                match self.cover[r][col] {
                    Cover::Open => {
                        c.fill_rect(cell, OPEN);
                        c.stroke_rect(cell, GRID);
                        let n = self.count_around(r, col);
                        if n > 0 {
                            let label = format!("{}", n);
                            c.draw_text(cell.x + 8, cell.y + 4, &label, NUMBER_COLORS[n - 1]);
                        }
                    }
                    cover => {
                        if over && mine {
                            // จบเกม: เฉลยระเบิด
                            let bg = if self.exploded == Some((r, col)) { BOOM } else { OPEN };
                            c.fill_rect(cell, bg);
                            c.stroke_rect(cell, GRID);
                            c.fill_circle(cell.x + CELL / 2, cell.y + CELL / 2, 6, Rgb(20, 20, 24));
                        } else {
                            // ช่องปิด: ทำขอบสว่างด้านบนให้ดูนูนเป็นปุ่ม
                            c.fill_rect(cell, HIDDEN);
                            c.fill_rect(Rect::new(cell.x, cell.y, CELL - 1, 2), HIDDEN_LIGHT);
                            c.fill_rect(Rect::new(cell.x, cell.y, 2, CELL - 1), HIDDEN_LIGHT);
                            c.stroke_rect(cell, BACKGROUND);
                            if cover == Cover::Flagged {
                                // ธง: เสาสีเข้ม + สามเหลี่ยมแดง (วาดเป็นแถบสั้นลงเรื่อย ๆ)
                                c.fill_rect(Rect::new(cell.x + 9, cell.y + 5, 2, 14), Rgb(30, 30, 34));
                                for i in 0..9 {
                                    let w = 8 - (i - 4i32).abs() * 2; // กว้างสุดตรงกลาง (i = 4)
                                    c.fill_rect(Rect::new(cell.x + 11, cell.y + 5 + i, w, 1), FLAG);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
