// snake.rs — เกมงู: ใช้ตัวจับเวลา (timer interrupt) ให้งูขยับเองเป็นจังหวะ
//
// แนวคิด:
// - เกมนี้ทำได้เพราะเรามี timer แล้ว: pic::ticks() เพิ่มขึ้น 100 ครั้งต่อวินาที
//   ครบทุก ๆ N ticks งูก็ขยับหนึ่งช่อง (ยิ่งกินมาก N ยิ่งน้อย = ยิ่งเร็ว)
// - ตัวงูเก็บใน VecDeque (คิวสองหัว): เติมหัวใหม่ด้านหน้า ตัดหางด้านหลัง ทำได้เร็วทั้งสองด้าน
//   กินอาหาร = ไม่ตัดหาง งูจึงยาวขึ้นหนึ่งช่อง
// - เลขสุ่ม (ตำแหน่งอาหาร) ใช้สูตร xorshift ตั้งต้นจากตัวนับรอบนาฬิกาของ CPU (rdtsc)

use crate::gfx::{Canvas, Rect, Rgb};
use crate::keyboard::Key;
use alloc::collections::VecDeque;

const CELL: i32 = 16;
const GRID_W: i32 = 32;
const GRID_H: i32 = 22;
const HUD: i32 = 26; // แถบคะแนนด้านบน

pub const PIXEL_WIDTH: i32 = GRID_W * CELL;
pub const PIXEL_HEIGHT: i32 = GRID_H * CELL + HUD;

const BOARD: Rgb = Rgb(24, 32, 28);
const BOARD_ALT: Rgb = Rgb(28, 37, 32);
const HUD_BG: Rgb = Rgb(16, 20, 18);
const SNAKE_BODY: Rgb = Rgb(90, 190, 110);
const SNAKE_HEAD: Rgb = Rgb(160, 240, 150);
const FOOD: Rgb = Rgb(235, 80, 70);
const TEXT: Rgb = Rgb(230, 235, 230);
const DIM: Rgb = Rgb(150, 165, 155);

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,   // ยังไม่เริ่ม
    Playing, // กำลังเล่น
    Paused,  // หยุดชั่วคราว (กด P หรือคลิกหน้าต่างอื่น)
    Over,    // ชนแล้ว
}

pub struct Snake {
    body: VecDeque<(i32, i32)>, // ตัวแรก = หัว
    dir: (i32, i32),            // ทิศที่กำลังไป เช่น (1, 0) = ขวา
    next_dir: (i32, i32),       // ทิศที่กดไว้ ใช้ตอนขยับครั้งถัดไป (กันกดสองทิศในจังหวะเดียวแล้วหันกลับชนตัวเอง)
    food: (i32, i32),
    score: u32,
    best: u32,
    state: State,
    last_step: u64,
    rng: u64,
}

impl Snake {
    pub fn new() -> Snake {
        // rdtsc = อ่านตัวนับรอบนาฬิกาของ CPU ค่าต่างกันทุกครั้ง ใช้เป็นจุดตั้งต้นของเลขสุ่ม
        let seed = unsafe { core::arch::x86_64::_rdtsc() } | 1;
        let mut game = Snake {
            body: VecDeque::new(),
            dir: (1, 0),
            next_dir: (1, 0),
            food: (0, 0),
            score: 0,
            best: 0,
            state: State::Ready,
            last_step: 0,
            rng: seed,
        };
        game.reset();
        game
    }

    fn reset(&mut self) {
        self.body.clear();
        for i in 0..4 {
            self.body.push_back((GRID_W / 2 - i, GRID_H / 2));
        }
        self.dir = (1, 0);
        self.next_dir = (1, 0);
        self.score = 0;
        self.place_food();
    }

    // xorshift64: สูตรสุ่มเลขแบบง่าย เลื่อนบิตแล้ว XOR สามครั้ง ได้เลขที่ดูสุ่มพอสำหรับเกม
    fn random(&mut self, max: i32) -> i32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % max as u64) as i32
    }

    fn place_food(&mut self) {
        loop {
            let spot = (self.random(GRID_W), self.random(GRID_H));
            if !self.body.contains(&spot) {
                self.food = spot;
                return;
            }
        }
    }

    pub fn key(&mut self, key: Key) {
        let wanted = match key {
            Key::Up | Key::Char('w') | Key::Char('W') => Some((0, -1)),
            Key::Down | Key::Char('s') | Key::Char('S') => Some((0, 1)),
            Key::Left | Key::Char('a') | Key::Char('A') => Some((-1, 0)),
            Key::Right | Key::Char('d') | Key::Char('D') => Some((1, 0)),
            _ => None,
        };
        if let Some(d) = wanted {
            // ห้ามหันกลับหลังทันที (จะชนตัวเอง)
            if d != (-self.dir.0, -self.dir.1) {
                self.next_dir = d;
            }
            if self.state == State::Ready {
                self.state = State::Playing; // กดลูกศรครั้งแรก = เริ่มเล่นเลย
            }
            return;
        }
        match key {
            Key::Char(' ') | Key::Char('\n') => match self.state {
                State::Ready | State::Paused => self.state = State::Playing,
                State::Over => {
                    self.reset();
                    self.state = State::Playing;
                }
                State::Playing => {}
            },
            Key::Char('p') | Key::Char('P') => {
                self.state = match self.state {
                    State::Playing => State::Paused,
                    State::Paused => State::Playing,
                    other => other,
                };
            }
            _ => {}
        }
    }

    // เรียกทุกรอบของ main loop: ถึงเวลาก็ขยับ คืน true ถ้าต้องวาดใหม่
    // focused = หน้าต่างนี้อยู่บนสุดไหม (ไม่อยู่บนสุด = หยุดเกมให้อัตโนมัติ)
    pub fn update(&mut self, now: u64, focused: bool) -> bool {
        if self.state != State::Playing {
            self.last_step = now;
            return false;
        }
        if !focused {
            self.state = State::Paused;
            return true;
        }
        // เริ่มที่ 12 ticks (0.12 วินาที) ต่อช่อง ทุก 4 คะแนนเร็วขึ้น ไม่ต่ำกว่า 5 ticks
        let interval = 12u64.saturating_sub(self.score as u64 / 4).max(5);
        if now - self.last_step < interval {
            return false;
        }
        self.last_step = now;
        self.step();
        true
    }

    fn step(&mut self) {
        self.dir = self.next_dir;
        let (hx, hy) = self.body[0];
        let head = (hx + self.dir.0, hy + self.dir.1);
        let eating = head == self.food;

        // ชนขอบ หรือชนตัวเอง (หางจะขยับออกไปในจังหวะนี้ ถ้าไม่ได้กิน จึงไม่นับหาง)
        let hits_wall = head.0 < 0 || head.1 < 0 || head.0 >= GRID_W || head.1 >= GRID_H;
        let check = if eating { self.body.len() } else { self.body.len() - 1 };
        let hits_self = self.body.iter().take(check).any(|&p| p == head);
        if hits_wall || hits_self {
            self.state = State::Over;
            self.best = self.best.max(self.score);
            return;
        }

        self.body.push_front(head);
        if eating {
            self.score += 1;
            self.best = self.best.max(self.score);
            self.place_food();
        } else {
            self.body.pop_back();
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        // แถบคะแนน
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, HUD), HUD_BG);
        let hud = alloc::format!("Score {}    Best {}", self.score, self.best);
        c.draw_text(x + 10, y + 5, &hud, TEXT);
        c.draw_text(x + PIXEL_WIDTH - 10 - crate::gfx::text_width("P = pause"), y + 5, "P = pause", DIM);

        // กระดานลายตาราง
        let by = y + HUD;
        for gy in 0..GRID_H {
            for gx in 0..GRID_W {
                let color = if (gx + gy) % 2 == 0 { BOARD } else { BOARD_ALT };
                c.fill_rect(Rect::new(x + gx * CELL, by + gy * CELL, CELL, CELL), color);
            }
        }

        // อาหาร = วงกลมแดง
        c.fill_circle(x + self.food.0 * CELL + CELL / 2, by + self.food.1 * CELL + CELL / 2, CELL / 2 - 2, FOOD);

        // ตัวงู (เว้นขอบ 1 พิกเซลให้เห็นเป็นข้อ ๆ) วาดจากหางมาหัว ให้หัวทับบนสุด
        for (i, &(gx, gy)) in self.body.iter().enumerate().rev() {
            let color = if i == 0 { SNAKE_HEAD } else { SNAKE_BODY };
            c.fill_rect(Rect::new(x + gx * CELL + 1, by + gy * CELL + 1, CELL - 2, CELL - 2), color);
        }

        // ข้อความกลางจอตามสถานะ
        let message = match self.state {
            State::Ready => Some("Press an arrow key or Space to start"),
            State::Paused => Some("Paused - press Space to continue"),
            State::Over => Some("Game over - press Space to play again"),
            State::Playing => None,
        };
        if let Some(text) = message {
            let w = crate::gfx::text_width(text) + 32;
            let box_rect = Rect::new(x + (PIXEL_WIDTH - w) / 2, by + GRID_H * CELL / 2 - 20, w, 40);
            c.fill_rect(box_rect, HUD_BG);
            c.stroke_rect(box_rect, SNAKE_BODY);
            c.draw_text(box_rect.x + 16, box_rect.y + 12, text, TEXT);
        }
    }
}
