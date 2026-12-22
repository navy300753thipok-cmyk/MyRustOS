// monitor.rs — แอป System Monitor: กราฟ CPU, รายการงาน, หน่วยความจำ, ดิสก์ (แบบ top / Task Manager)
//
// แนวคิด: % CPU มาจาก scheduler (tasks.rs) ทุก timer tick มันจดว่าใครกำลังใช้ CPU อยู่
// วินาทีหนึ่งมี 100 tick: งาน idle ได้กี่ tick ก็คือ CPU ว่างกี่ % ที่เหลือคือ CPU ทำงาน

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::heap;
use crate::storage;
use crate::tasks::{self, State, TaskInfo};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

pub const PIXEL_WIDTH: i32 = 470;
pub const PIXEL_HEIGHT: i32 = 392;

const SAMPLES: usize = 60; // กราฟย้อนหลัง 60 วินาที
const GRAPH: Rect = Rect::new(12, 32, 446, 90);
const TABLE_TOP: i32 = 170;
const ROW: i32 = 18;
const MAX_ROWS: usize = 8;

const BACKGROUND: Rgb = Rgb(22, 22, 26);
const PANEL: Rgb = Rgb(34, 34, 40);
const GRID: Rgb = Rgb(48, 48, 56);
const TEXT: Rgb = Rgb(220, 220, 225);
const DIM: Rgb = Rgb(140, 140, 150);
const HEADER: Rgb = Rgb(110, 160, 240);
const GREEN: Rgb = Rgb(90, 200, 120);
const ORANGE: Rgb = Rgb(240, 160, 60);
const RED: Rgb = Rgb(235, 90, 80);

pub struct Monitor {
    history: VecDeque<u32>, // % CPU ที่ทำงาน ย้อนหลังวินาทีละค่า
    tasks: Vec<TaskInfo>,
    heap_used: usize,
    heap_size: usize,
    disk: Option<(usize, usize)>, // (ใช้ไป, ทั้งหมด)
    switches: u64,
    switches_per_second: u64,
    last_sample: Option<u64>,
}

impl Monitor {
    pub fn new() -> Monitor {
        let mut m = Monitor {
            history: VecDeque::with_capacity(SAMPLES),
            tasks: Vec::new(),
            heap_used: 0,
            heap_size: 0,
            disk: None,
            switches: tasks::switches(),
            switches_per_second: 0,
            last_sample: None,
        };
        m.sample(false);
        m
    }

    // อ่านค่าล่าสุดจากระบบ record = เก็บลงกราฟด้วยไหม
    fn sample(&mut self, record: bool) {
        self.tasks = tasks::list();
        let idle = self.tasks.iter().find(|t| t.name.as_str() == "idle").map(|t| t.cpu_percent).unwrap_or(100);
        if record {
            if self.history.len() == SAMPLES {
                self.history.pop_front();
            }
            self.history.push_back(100u32.saturating_sub(idle));
            let switches = tasks::switches();
            self.switches_per_second = switches - self.switches;
            self.switches = switches;
        }
        let memory = heap::stats();
        self.heap_used = memory.used;
        self.heap_size = memory.size;
        self.disk = storage::info().map(|d| (d.used, d.capacity));
    }

    // อัปเดตวินาทีละครั้ง คืน true ถ้าต้องวาดใหม่
    pub fn update(&mut self, now: u64) -> bool {
        match self.last_sample {
            Some(last) if now - last < crate::pic::TIMER_HZ => false,
            _ => {
                self.last_sample = Some(now);
                self.sample(true);
                true
            }
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, PIXEL_WIDTH, PIXEL_HEIGHT), BACKGROUND);

        // ---------- กราฟ CPU ----------
        let busy = self.history.back().copied().unwrap_or(0);
        c.draw_text(x + 12, y + 10, "CPU", HEADER);
        let label = format!("busy {}%   switches {}/s", busy, self.switches_per_second);
        c.draw_text(x + PIXEL_WIDTH - 12 - text_width(&label), y + 10, &label, TEXT);
        let g = Rect::new(x + GRAPH.x, y + GRAPH.y, GRAPH.w, GRAPH.h);
        c.fill_rect(g, PANEL);
        for quarter in 1..4 {
            c.fill_rect(Rect::new(g.x, g.y + g.h * quarter / 4, g.w, 1), GRID);
        }
        // แท่งละวินาที ล่าสุดอยู่ขวาสุด
        let bar_w = g.w / SAMPLES as i32;
        let start = g.right() - bar_w * self.history.len() as i32;
        for (i, &value) in self.history.iter().enumerate() {
            let h = (g.h - 2) * value as i32 / 100;
            if h > 0 {
                let bx = start + i as i32 * bar_w;
                c.fill_rect(Rect::new(bx, g.bottom() - 1 - h, bar_w - 1, h), level_color(value));
            }
        }
        c.stroke_rect(g, GRID);
        c.draw_text(x + 12, y + GRAPH.y + GRAPH.h + 4, "60 seconds ago", DIM);
        c.draw_text(x + PIXEL_WIDTH - 12 - text_width("now"), y + GRAPH.y + GRAPH.h + 4, "now", DIM);

        // ---------- ตารางงาน ----------
        c.draw_text(x + 12, y + 148, "Tasks", HEADER);
        let columns = [12, 60, 190, 290, 400];
        let headers = ["PID", "NAME", "STATE", "CPU", "DONE"];
        for (cx, h) in columns.iter().zip(headers.iter()) {
            c.draw_text(x + cx, y + TABLE_TOP, h, DIM);
        }
        for (row, t) in self.tasks.iter().take(MAX_ROWS).enumerate() {
            let ry = y + TABLE_TOP + ROW * (row as i32 + 1);
            let color = match t.state {
                State::Done(_) => DIM,
                _ => TEXT,
            };
            c.draw_text(x + columns[0], ry, &format!("{}", t.id), color);
            c.draw_text(x + columns[1], ry, t.name.as_str(), color);
            c.draw_text(x + columns[2], ry, t.state.name(), color);
            // แท่ง % CPU เล็ก ๆ
            let bar = Rect::new(x + columns[3], ry + 4, 60, 9);
            c.fill_rect(bar, PANEL);
            let w = 60 * t.cpu_percent.min(100) as i32 / 100;
            // idle สูง = เครื่องว่าง (เรื่องดี) จึงใช้สีเทาแทนสีเตือน
            let bar_color = if t.name.as_str() == "idle" { DIM } else { level_color(t.cpu_percent) };
            c.fill_rect(Rect::new(bar.x, bar.y, w, bar.h), bar_color);
            c.draw_text(x + columns[3] + 66, ry, &format!("{}%", t.cpu_percent), color);
            let done = if t.killable { format!("{}%", t.progress) } else { format!("-") };
            c.draw_text(x + columns[4], ry, &done, color);
        }
        if self.tasks.len() > MAX_ROWS {
            let more = format!("... and {} more (ps in Terminal)", self.tasks.len() - MAX_ROWS);
            c.draw_text(x + 60, y + TABLE_TOP + ROW * (MAX_ROWS as i32 + 1), &more, DIM);
        }

        // ---------- หน่วยความจำและดิสก์ ----------
        let mem_y = y + PIXEL_HEIGHT - 56;
        meter(c, x + 12, mem_y, "Memory", self.heap_used, self.heap_size);
        match self.disk {
            Some((used, total)) => meter(c, x + 12, mem_y + 24, "Disk", used, total),
            None => {
                c.draw_text(x + 12, mem_y + 24, "Disk", TEXT);
                c.draw_text(x + 84, mem_y + 24, "no disk - files are in RAM only", DIM);
            }
        }
    }
}

// แถบแสดงสัดส่วน พร้อมตัวเลข
fn meter(c: &mut Canvas, x: i32, y: i32, label: &str, used: usize, total: usize) {
    c.draw_text(x, y, label, TEXT);
    let bar = Rect::new(x + 72, y + 3, 200, 10);
    c.fill_rect(bar, PANEL);
    let percent = if total == 0 { 0 } else { (used as u64 * 100 / total as u64) as u32 };
    let w = (bar.w as u64 * used as u64 / total.max(1) as u64) as i32;
    c.fill_rect(Rect::new(bar.x, bar.y, w.max(if used > 0 { 1 } else { 0 }), bar.h), level_color(percent));
    c.draw_text(bar.right() + 10, y, &format!("{} / {}", size(used), size(total)), DIM);
}

fn size(bytes: usize) -> alloc::string::String {
    if bytes >= 1 << 20 {
        format!("{} MB", bytes >> 20)
    } else if bytes >= 1 << 10 {
        format!("{} KB", bytes >> 10)
    } else {
        format!("{} B", bytes)
    }
}

fn level_color(percent: u32) -> Rgb {
    match percent {
        0..=59 => GREEN,
        60..=84 => ORANGE,
        _ => RED,
    }
}
