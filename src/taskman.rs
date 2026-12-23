// taskman.rs — แอป Task Manager (แบบ Windows): ดูว่าอะไรใช้เครื่องอยู่ และสั่งปิดได้
//
// แนวคิด:
// - ตัวเลขทั้งหมดมาจากเคอร์เนลส่วนอื่น วินาทีละครั้ง: scheduler นับเวลา CPU ของทุกงาน (tasks.rs),
//   ตัวนับหน้าหน่วยความจำของโปรแกรม (process.rs), ไบต์ที่ผ่านดิสก์ (disk.rs) และการ์ดแลน (net.rs)
// - แอปในตัว (Files, Editor ...) เป็นส่วนหนึ่งของงาน "desktop" ในเคอร์เนล แยก CPU/หน่วยความจำรายตัวไม่ได้
//   จึงแสดงเป็น "-" และ End task = ปิดหน้าต่าง ส่วนโปรแกรมแยก (NetSurf, Lua) เป็นงานจริง ปิดได้จริง
// - แอปนี้ปิดหน้าต่างอื่นเองไม่ได้ (อยู่ข้างใน desktop) จึงคืน Action ให้ desktop ทำแทน

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::theme::Tone;
use crate::keyboard::Key;
use crate::netsettings::size;
use crate::tasks::{self, State, TaskInfo};
use crate::{disk, heap, net, storage, users, vm};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const PIXEL_WIDTH: i32 = 680;
pub const PIXEL_HEIGHT: i32 = 460;

const SAMPLES: usize = 60; // กราฟย้อนหลัง 60 วินาที
const TABS_H: i32 = 38;
const HEAD_H: i32 = 26;
const ROW_H: i32 = 22;
const FOOT_H: i32 = 46;
const CARD_W: i32 = 180;
const CARD_H: i32 = 62;

const PAGE: Tone = crate::theme::PAGE;
const BAR: Tone = crate::theme::BAR;
const LINE: Tone = crate::theme::LINE;
const TEXT: Tone = crate::theme::TEXT;
const DIM: Tone = crate::theme::DIM;
const SELECT: Tone = crate::theme::SELECT;
const ACCENT: Rgb = crate::theme::ACCENT;
const WHITE: Rgb = crate::theme::WHITE;
const GRID: Tone = Tone(Rgb(44, 46, 52), Rgb(230, 231, 236)); // เส้นตารางในกราฟ
const BLUE: Tone = Tone(Rgb(64, 156, 255), Rgb(20, 110, 230));
const PURPLE: Tone = Tone(Rgb(196, 120, 255), Rgb(150, 70, 220));
const GREEN: Tone = Tone(Rgb(108, 210, 96), Rgb(50, 150, 40));
const ORANGE: Tone = Tone(Rgb(255, 160, 72), Rgb(214, 110, 20));

const YELLOW: Tone = Tone(Rgb(240, 200, 70), Rgb(200, 150, 0));
const RED: Tone = Tone(Rgb(255, 96, 88), Rgb(210, 50, 40));

const TABS: [&str; 3] = ["Processes", "Performance", "Details"];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Processes,
    Performance,
    Details,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    State,
    Cpu,
    Memory,
}

// สิ่งที่เลือกอยู่ จำด้วยตัวตน ไม่ใช่ลำดับแถว (แถวสลับที่ทุกวินาทีเมื่อเรียงตาม CPU)
#[derive(Clone, Copy, PartialEq)]
enum Id {
    Window(usize),
    Task(u32),
}

// หน้าต่างที่เปิดอยู่ (desktop ส่งมาให้)
pub struct WindowInfo {
    pub slot: usize,
    pub title: String,
    pub icon: (Rgb, char),
}

pub enum Action {
    Close(usize), // ปิดหน้าต่าง
    Kill(u32),    // หยุดงาน
}

struct Row {
    id: Option<Id>, // None = หัวกลุ่ม
    icon: Option<(Rgb, char)>,
    name: String,
    state: String,
    cpu: Option<u32>,
    memory: Option<usize>,
}

#[derive(Default)]
struct Sample {
    cpu: u32,
    memory: u32, // %
    pressure: u32, // 0-100 (vm::Usage::pressure)
    swapping: (u64, u64), // ไบต์ต่อวินาที (อ่านกลับ, เขียนออก)
    disk: (u64, u64), // ไบต์ต่อวินาที (อ่าน, เขียน)
    net: (u64, u64),  // (รับ, ส่ง)
}

pub struct TaskManager {
    tab: Tab,
    graph: usize, // หน้า Performance ดูอะไรอยู่: 0 CPU, 1 Memory, 2 Disk, 3 Network
    sort: Sort,
    descending: bool,
    selected: Option<Id>,
    scroll: usize,
    windows: Vec<WindowInfo>,
    tasks: Vec<TaskInfo>,
    cores: Vec<u32>,
    history: VecDeque<Sample>,
    last_bytes: Option<((u64, u64), (u64, u64))>,
    usage: vm::Usage,
    memory: heap::Stats, // อ่านครั้งเดียวต่อวินาที ตอนวาด (หลายคอร์พร้อมกัน) ทุกแถบจึงเห็นเลขเดียวกัน
    up: u64,
    switches: u64,
    switch_rate: u64,
    last_sample: Option<u64>,
    width: i32,
    height: i32,
}

// แรมตึงแค่ไหน (คำ, สี): ดูทั้งส่วนที่คืนไม่ได้ และการย้ายเข้าออก swap ที่ทำให้เครื่องช้าจริง
fn strain(s: &Sample) -> (&'static str, Tone) {
    let moving = s.swapping.0 + s.swapping.1;
    match s.pressure {
        90.. => ("High", RED),
        75.. if moving > 32 << 20 => ("High", RED),
        75.. => ("Medium", YELLOW),
        _ if moving > 4 << 20 => ("Medium", YELLOW),
        _ => ("Low", GREEN),
    }
}

impl TaskManager {
    pub fn new() -> TaskManager {
        let mut t = TaskManager {
            tab: Tab::Processes,
            graph: 0,
            sort: Sort::Cpu,
            descending: true,
            selected: None,
            scroll: 0,
            windows: Vec::new(),
            tasks: Vec::new(),
            cores: Vec::new(),
            history: VecDeque::with_capacity(SAMPLES),
            last_bytes: None,
            usage: vm::usage(),
            memory: heap::stats(),
            up: 0,
            switches: tasks::switches(),
            switch_rate: 0,
            last_sample: None,
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
        };
        t.read();
        t
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w;
        self.height = h;
        self.clamp_scroll();
    }

    // ครบวินาทีหรือยัง (desktop ถามก่อน จะได้ไม่ต้องรวบรวมรายชื่อหน้าต่างทุกเฟรม)
    pub fn due(&self, now: u64) -> bool {
        self.last_sample.map_or(true, |last| now - last >= crate::pic::TIMER_HZ)
    }

    pub fn update(&mut self, now: u64, windows: Vec<WindowInfo>) {
        self.windows = windows;
        self.last_sample = Some(now);
        let before = self.usage;
        self.read();
        let idle = self.tasks.iter().find(|t| t.name.as_str() == "idle").map_or(100, |t| t.cpu_percent);
        let memory = self.memory;
        let moved = (self.usage.moved, before.moved);
        let bytes = (disk::traffic(), net::info().map_or((0, 0), |i| (i.rx_bytes, i.tx_bytes)));
        let old = self.last_bytes.replace(bytes).unwrap_or(bytes); // ครั้งแรกยังไม่มีของเทียบ = 0
        let less = |a: (u64, u64), b: (u64, u64)| (a.0.saturating_sub(b.0), a.1.saturating_sub(b.1));
        if self.history.len() == SAMPLES {
            self.history.pop_front();
        }
        self.history.push_back(Sample {
            cpu: 100u32.saturating_sub(idle),
            memory: (memory.used as u64 * 100 / memory.size.max(1) as u64) as u32,
            pressure: self.usage.pressure(),
            swapping: less(moved.0, moved.1),
            disk: less(bytes.0, old.0),
            net: less(bytes.1, old.1),
        });
        let switches = tasks::switches();
        self.switch_rate = switches - self.switches;
        self.switches = switches;
        self.clamp_scroll();
    }

    fn read(&mut self) {
        self.tasks = tasks::list();
        self.cores = tasks::core_load();
        // desktop = ทุกอย่างในเคอร์เนลที่ไม่ใช่ของงานอื่น
        let others: usize = self.tasks.iter().filter(|t| t.name.as_str() != "desktop").map(|t| t.memory).sum();
        self.memory = heap::stats();
        self.usage = vm::usage();
        self.up = crate::pic::ticks() / crate::pic::TIMER_HZ;
        let used = self.memory.used;
        if let Some(t) = self.tasks.iter_mut().find(|t| t.name.as_str() == "desktop") {
            t.memory = used.saturating_sub(others);
        }
    }

    // ---------- แถวของตาราง ----------

    fn rows(&self) -> Vec<Row> {
        let task_row = |t: &TaskInfo| Row {
            id: Some(Id::Task(t.id)),
            icon: None,
            name: String::from(t.name.as_str()),
            // งานที่รายงานความคืบหน้าเอง (เช่น primes) บอก % แทน
            state: if t.progress > 0 && !matches!(t.state, State::Done(_)) { format!("{}% done", t.progress) } else { String::from(t.state.name()) },
            cpu: Some(t.cpu_percent),
            memory: Some(t.memory),
        };
        if self.tab == Tab::Details {
            let mut rows: Vec<Row> = self.tasks.iter().map(task_row).collect();
            self.sort_rows(&mut rows);
            return rows;
        }
        let mut apps: Vec<Row> = self
            .windows
            .iter()
            .map(|w| Row { id: Some(Id::Window(w.slot)), icon: Some(w.icon), name: w.title.clone(), state: String::from("open"), cpu: None, memory: None })
            .collect();
        let alive = |t: &&TaskInfo| !matches!(t.state, State::Done(_));
        apps.extend(self.tasks.iter().filter(|t| t.user).filter(alive).map(|t| Row { icon: Some(crate::apps::icon_of(t.name.as_str()).unwrap_or(crate::art::Icon::Program.look())), ..task_row(t) }));
        let mut background: Vec<Row> = self.tasks.iter().filter(|t| !t.user && t.name.as_str() != "idle").filter(alive).map(task_row).collect();
        self.sort_rows(&mut apps);
        self.sort_rows(&mut background);
        let title = |name: &str, n: usize| Row { id: None, icon: None, name: format!("{} ({})", name, n), state: String::new(), cpu: None, memory: None };
        let mut rows = alloc::vec![title("Apps", apps.len())];
        rows.append(&mut apps);
        rows.push(title("Background tasks", background.len()));
        rows.append(&mut background);
        rows
    }

    fn sort_rows(&self, rows: &mut [Row]) {
        rows.sort_by(|a, b| {
            let order = match self.sort {
                Sort::Name => a.name.cmp(&b.name),
                Sort::State => a.state.cmp(&b.state),
                Sort::Cpu => a.cpu.cmp(&b.cpu), // Option: None น้อยกว่าทุก Some
                Sort::Memory => a.memory.cmp(&b.memory),
            };
            let order = if self.descending { order.reverse() } else { order };
            order.then_with(|| a.name.cmp(&b.name)) // เท่ากัน = เรียงชื่อ แถวจะได้ไม่กระโดด
        });
    }

    // คอลัมน์: (หัวข้อ, เรียงตามอะไร, ขอบซ้าย) ช่องสุดท้ายจบที่ขอบขวา
    fn columns(&self) -> Vec<(&'static str, Option<Sort>, i32)> {
        let w = self.width;
        if self.tab == Tab::Details {
            alloc::vec![
                ("PID", None, 12), ("Name", Some(Sort::Name), 62), ("User", None, 186), ("State", Some(Sort::State), 250),
                ("Thr", None, 326), ("Nice", None, 362), ("CPU", Some(Sort::Cpu), 408), ("CPU time", None, 460), ("Memory", Some(Sort::Memory), 556),
            ]
        } else {
            alloc::vec![("Name", Some(Sort::Name), 12), ("Status", Some(Sort::State), w - 330), ("CPU", Some(Sort::Cpu), w - 210), ("Memory", Some(Sort::Memory), w - 120)]
        }
    }

    fn table(&self) -> Rect {
        Rect::new(0, TABS_H + HEAD_H, self.width, self.height - TABS_H - HEAD_H - FOOT_H)
    }

    fn visible_rows(&self) -> usize {
        (self.table().h / ROW_H).max(1) as usize
    }

    fn clamp_scroll(&mut self) {
        let max = self.rows().len().saturating_sub(self.visible_rows());
        self.scroll = self.scroll.min(max);
    }

    fn tab_rect(&self, i: usize) -> Rect {
        Rect::new(8 + i as i32 * 112, 4, 108, TABS_H - 4)
    }

    fn card_rect(&self, i: usize) -> Rect {
        Rect::new(8, TABS_H + 10 + i as i32 * (CARD_H + 6), CARD_W, CARD_H)
    }

    fn end_button(&self) -> Rect {
        Rect::new(self.width - 116, self.height - FOOT_H + 9, 104, 28)
    }

    fn nice_button(&self) -> Rect {
        Rect::new(self.width - 266, self.height - FOOT_H + 9, 140, 28)
    }

    // งานที่เลือกอยู่ และชื่อความสำคัญของมัน (เฉพาะงานที่เราปิดได้ ก็ปรับได้)
    fn priority(&self) -> Option<(u32, i8, &'static str)> {
        let Some(Id::Task(id)) = self.selected.filter(|_| self.can_end()) else { return None };
        let nice = self.tasks.iter().find(|t| t.id == id)?.nice;
        Some((id, nice, match nice { ..=-1 => "High", 0 => "Normal", _ => "Low" }))
    }

    // ปิดสิ่งที่เลือกได้ไหม (งานของระบบ และงานของคนอื่นปิดไม่ได้)
    fn can_end(&self) -> bool {
        match self.selected {
            Some(Id::Window(_)) => true,
            Some(Id::Task(id)) => {
                let me = tasks::cred();
                self.tasks.iter().any(|t| t.id == id && t.killable && !matches!(t.state, State::Done(_)) && (t.uid == me.uid || me.is_root()))
            }
            None => false,
        }
    }

    fn end_selected(&mut self) -> Option<Action> {
        if !self.can_end() {
            return None;
        }
        self.last_sample = None; // อ่านใหม่ทันที แถวจะได้หายไปเลย
        match self.selected.take()? {
            Id::Window(slot) => Some(Action::Close(slot)),
            Id::Task(id) => Some(Action::Kill(id)),
        }
    }

    // ---------- เมาส์และแป้นพิมพ์ ----------

    pub fn click(&mut self, x: i32, y: i32) -> Option<Action> {
        if let Some(i) = (0..TABS.len()).find(|&i| self.tab_rect(i).contains(x, y)) {
            self.show([Tab::Processes, Tab::Performance, Tab::Details][i]);
            return None;
        }
        if self.tab == Tab::Performance {
            if let Some(i) = (0..4).find(|&i| self.card_rect(i).contains(x, y)) {
                self.graph = i;
            }
            return None;
        }
        if self.nice_button().contains(x, y) {
            // วน Normal → Low → (High เฉพาะ root) → Normal
            if let Some((id, nice, _)) = self.priority() {
                tasks::set_nice(id, match nice { 0 => 10, 1.. if tasks::cred().is_root() => -5, _ => 0 });
                self.last_sample = None;
            }
            return None;
        }
        if self.end_button().contains(x, y) {
            return self.end_selected();
        }
        if y >= TABS_H && y < TABS_H + HEAD_H {
            // หัวตาราง: คลิกซ้ำ = กลับทิศ
            if let Some(&(_, Some(sort), _)) = self.columns().iter().rev().find(|c| x >= c.2 - 8) {
                if self.sort == sort {
                    self.descending = !self.descending;
                } else {
                    self.sort = sort;
                    self.descending = matches!(sort, Sort::Cpu | Sort::Memory);
                }
            }
            return None;
        }
        let table = self.table();
        if table.contains(x, y) {
            let i = self.scroll + ((y - table.y) / ROW_H) as usize;
            self.selected = self.rows().get(i).and_then(|r| r.id);
        }
        None
    }

    fn show(&mut self, tab: Tab) {
        self.tab = tab;
        self.scroll = 0;
    }

    pub fn wheel(&mut self, lines: i32) {
        self.scroll = (self.scroll as i32 + lines).max(0) as usize;
        self.clamp_scroll();
    }

    pub fn key(&mut self, key: Key) -> Option<Action> {
        match key {
            Key::Char('\t') | Key::Right => self.show(match self.tab {
                Tab::Processes => Tab::Performance,
                Tab::Performance => Tab::Details,
                Tab::Details => Tab::Processes,
            }),
            Key::Left => self.show(match self.tab {
                Tab::Processes => Tab::Details,
                Tab::Performance => Tab::Processes,
                Tab::Details => Tab::Performance,
            }),
            Key::Up | Key::Down if self.tab == Tab::Performance => self.graph = (self.graph + if key == Key::Up { 3 } else { 1 }) % 4,
            Key::Up | Key::Down => {
                // เลื่อนไปแถวที่เลือกได้ถัดไป (ข้ามหัวกลุ่ม)
                let rows = self.rows();
                let at = rows.iter().position(|r| r.id.is_some() && r.id == self.selected);
                let next = match (key == Key::Down, at) {
                    (true, None) => rows.iter().position(|r| r.id.is_some()),
                    (true, Some(i)) => (i + 1..rows.len()).find(|&j| rows[j].id.is_some()),
                    (false, Some(i)) => (0..i).rev().find(|&j| rows[j].id.is_some()),
                    (false, None) => None,
                };
                if let Some(i) = next {
                    self.selected = rows[i].id;
                    let visible = self.visible_rows();
                    self.scroll = self.scroll.min(i).max((i + 1).saturating_sub(visible));
                }
            }
            Key::Delete if self.tab != Tab::Performance => return self.end_selected(),
            _ => {}
        }
        None
    }

    // ---------- วาด ----------

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, self.width, self.height), PAGE.now());
        c.fill_rect(Rect::new(x, y, self.width, TABS_H), BAR.now());
        for (i, name) in TABS.iter().enumerate() {
            let r = self.tab_rect(i);
            let r = Rect::new(r.x + x, r.y + y, r.w, r.h);
            let on = i == self.tab as usize;
            if on {
                c.fill_rect(r, PAGE.now());
                c.fill_rect(Rect::new(r.x, r.y, r.w, 2), ACCENT);
            }
            c.draw_text(r.x + (r.w - text_width(name)) / 2, r.y + 10, name, if on { TEXT.now() } else { DIM.now() });
        }
        if self.tab == Tab::Performance {
            self.draw_performance(c, x, y);
        } else {
            self.draw_table(c, x, y);
        }
    }

    fn draw_table(&self, c: &mut Canvas, x: i32, y: i32) {
        let columns = self.columns();
        let head = y + TABS_H;
        let last = self.history.back();
        for &(name, sort, cx) in &columns {
            // เหนือชื่อคอลัมน์บอกยอดรวม แบบ Windows (เฉพาะหน้า Processes)
            let mut label = String::from(name);
            if let (Tab::Processes, Some(s)) = (self.tab, last) {
                match sort {
                    Some(Sort::Cpu) => label = format!("CPU {}%", s.cpu),
                    Some(Sort::Memory) => label = format!("Memory {}%", s.memory),
                    _ => {}
                }
            }
            if sort == Some(self.sort) {
                label.push_str(if self.descending { " v" } else { " ^" });
            }
            c.draw_text(x + cx, head + 5, &label, if sort == Some(self.sort) { ACCENT } else { DIM.now() });
        }
        c.fill_rect(Rect::new(x, head + HEAD_H - 1, self.width, 1), LINE.now());

        let table = self.table();
        let rows = self.rows();
        for (n, row) in rows.iter().skip(self.scroll).take(self.visible_rows()).enumerate() {
            let ry = y + table.y + n as i32 * ROW_H;
            let Some(id) = row.id else {
                c.draw_text(x + 12, ry + 4, &row.name, ACCENT); // หัวกลุ่ม
                continue;
            };
            if self.selected == Some(id) {
                c.fill_rect(Rect::new(x, ry, self.width, ROW_H), SELECT.now());
            }
            let cpu = row.cpu.map_or(String::from("-"), |p| format!("{}%", p));
            let memory = row.memory.map_or(String::from("-"), |m| size(m as u64));
            // ช่อง CPU/หน่วยความจำเข้มขึ้นตามการใช้งาน (heat map แบบ Windows)
            let heat = |c: &mut Canvas, cx: i32, w: i32, percent: u32| {
                if percent > 0 && self.selected != Some(id) {
                    c.blend_rect(Rect::new(x + cx - 6, ry, w, ROW_H), Rgb(255, 150, 40), 16 + percent.min(100) * 130 / 100);
                }
            };
            if self.tab == Tab::Processes {
                heat(c, columns[2].2, 86, row.cpu.unwrap_or(0));
                heat(c, columns[3].2, 126, (row.memory.unwrap_or(0) as u64 * 100 / self.memory.size.max(1) as u64) as u32);
                if let Some(icon) = row.icon {
                    crate::desktop::draw_icon(c, x + 19, ry + 2, 18, icon);
                }
                let room = columns[1].2 - 60;
                c.draw_text(x + 44, ry + 3, &crate::desktop::fit_text(&row.name, room), TEXT.now());
                c.draw_text(x + columns[1].2, ry + 3, &row.state, DIM.now());
                c.draw_text(x + columns[2].2, ry + 3, &cpu, TEXT.now());
                c.draw_text(x + columns[3].2, ry + 3, &memory, TEXT.now());
            } else if let Some(t) = self.tasks.iter().find(|t| id == Id::Task(t.id)) {
                let seconds = t.cpu_seconds;
                let time = format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
                let cells = [format!("{}", t.id), row.name.clone(), users::name_of(t.uid), row.state.clone(), format!("{}", t.threads), format!("{}", t.nice), cpu, time, memory];
                for (cell, col) in cells.iter().zip(&columns) {
                    c.draw_text(x + col.2, ry + 3, cell, TEXT.now());
                }
            }
        }
        let total = rows.len();
        if total > self.visible_rows() {
            let h = (table.h * self.visible_rows() as i32 / total as i32).max(16);
            let top = (table.h - h) * self.scroll as i32 / (total - self.visible_rows()).max(1) as i32;
            c.fill_rect(Rect::new(x + self.width - 5, y + table.y + top, 3, h), crate::theme::FAINT.now());
        }

        // แถบล่าง
        let foot = y + self.height - FOOT_H;
        c.fill_rect(Rect::new(x, foot, self.width, 1), LINE.now());
        let threads: u32 = self.tasks.iter().filter(|t| t.name.as_str() != "idle").map(|t| t.threads).sum();
        c.draw_text(x + 12, foot + 15, &format!("{} tasks, {} threads", self.tasks.len(), threads), DIM.now());
        if let Some((_, _, word)) = self.priority() {
            let b = self.nice_button();
            let b = Rect::new(b.x + x, b.y + y, b.w, b.h);
            c.blend_round(b, 6, SELECT.now(), 255);
            let text = format!("Priority: {}", word);
            c.draw_text(b.x + (b.w - text_width(&text)) / 2, b.y + 6, &text, TEXT.now());
        }
        let b = self.end_button();
        let b = Rect::new(b.x + x, b.y + y, b.w, b.h);
        let on = self.can_end();
        c.blend_round(b, 6, if on { ACCENT } else { BAR.now() }, 255);
        c.draw_text(b.x + (b.w - text_width("End task")) / 2, b.y + 6, "End task", if on { WHITE } else { crate::theme::FAINT.now() });
    }

    // กราฟเส้นทึบ: values = (0..=1000 พันส่วนของความสูง, สี)
    fn plot(&self, c: &mut Canvas, g: Rect, color: Rgb, values: impl Iterator<Item = (u32, Rgb)>, detail: bool) {
        c.fill_rect(g, crate::theme::FIELD.now());
        if detail {
            for i in 1..10 {
                c.fill_rect(Rect::new(g.x + g.w * i / 10, g.y, 1, g.h), GRID.now());
            }
            for i in 1..4 {
                c.fill_rect(Rect::new(g.x, g.y + g.h * i / 4, g.w, 1), GRID.now());
            }
        }
        let n = self.history.len() as i32;
        let slots = SAMPLES as i32;
        for (i, (v, color)) in values.enumerate() {
            let i = i as i32;
            let (left, right) = (g.w * (slots - n + i) / slots, g.w * (slots - n + i + 1) / slots);
            let h = ((g.h - 2) as i64 * v.min(1000) as i64 / 1000) as i32;
            c.blend_rect(Rect::new(g.x + left, g.bottom() - 1 - h, right - left, h), color, 60);
            c.fill_rect(Rect::new(g.x + left, g.bottom() - 2 - h, right - left, 2), color);
        }
        c.stroke_rect(g, color);
    }

    fn draw_performance(&self, c: &mut Canvas, x: i32, y: i32) {
        let zero = Sample::default();
        let last = self.history.back().unwrap_or(&zero);
        let peak = |f: fn(&Sample) -> u64| self.history.iter().map(f).max().unwrap_or(0).max(10 * 1024);
        let disk_peak = peak(|s| s.disk.0 + s.disk.1);
        let net_peak = peak(|s| s.net.0 + s.net.1);
        let value = |s: &Sample, which: usize| -> u32 {
            match which {
                0 => s.cpu * 10,
                1 => s.pressure * 10,
                2 => ((s.disk.0 + s.disk.1) * 1000 / disk_peak) as u32,
                _ => ((s.net.0 + s.net.1) * 1000 / net_peak) as u32,
            }
        };
        // กราฟของแรมเปลี่ยนสีตามความตึง แบบ Activity Monitor
        let shade = |s: &Sample, which: usize, color: Rgb| if which == 1 { strain(s).1.now() } else { color };
        let memory = self.memory;
        let cards = [
            ("CPU", BLUE.now(), format!("{}%", last.cpu)),
            ("Memory", PURPLE.now(), format!("{} ({}%)", size(memory.used as u64), last.memory)),
            ("Disk", GREEN.now(), format!("{}/s", size(last.disk.0 + last.disk.1))),
            ("Network", ORANGE.now(), format!("{}/s", size(last.net.0 + last.net.1))),
        ];
        for (i, (name, color, now)) in cards.iter().enumerate() {
            let r = self.card_rect(i);
            let r = Rect::new(r.x + x, r.y + y, r.w, r.h);
            if i == self.graph {
                c.fill_rect(r, SELECT.now());
            }
            self.plot(c, Rect::new(r.x + 6, r.y + 10, 58, 42), *color, self.history.iter().map(|s| (value(s, i), shade(s, i, *color))), false);
            c.draw_text(r.x + 72, r.y + 12, name, TEXT.now());
            c.draw_text(r.x + 72, r.y + 32, now, DIM.now());
        }

        let left = x + CARD_W + 28;
        let w = self.width - CARD_W - 28 - 16;
        let (name, color, _) = &cards[self.graph];
        c.draw_text_scaled(left, y + TABS_H + 10, name, TEXT.now(), 2);
        let top = match self.graph {
            0 | 1 => String::from("100%"),
            2 => format!("{}/s", size(disk_peak)),
            _ => format!("{}/s", size(net_peak)),
        };
        c.draw_text(left + w - text_width(&top), y + TABS_H + 26, &top, DIM.now());
        let cores_h = if self.graph == 0 && self.cores.len() > 1 { 44 } else { 0 };
        let below = self.height - TABS_H - 46;
        let g = Rect::new(left, y + TABS_H + 46, w, if self.graph == 1 { (below - 176) / 2 } else { below - 132 - cores_h }.max(60));
        self.plot(c, g, *color, self.history.iter().map(|s| (value(s, self.graph), shade(s, self.graph, *color))), true);
        c.draw_text(g.x, g.bottom() + 4, "60 seconds", DIM.now());
        c.draw_text(g.right() - 8, g.bottom() + 4, "0", DIM.now());
        let mut fy = g.bottom() + 26;
        if self.graph == 1 {
            self.draw_memory(c, left, fy, w, y + self.height, last);
            return;
        }
        if cores_h > 0 {
            // แท่งของแต่ละคอร์
            let n = self.cores.len() as i32;
            for (i, &load) in self.cores.iter().enumerate() {
                let r = Rect::new(left + w * i as i32 / n, fy, w / n - 8, 12);
                c.fill_rect(r, BAR.now());
                c.fill_rect(Rect::new(r.x, r.y, r.w * load.min(100) as i32 / 100, r.h), BLUE.now());
                if n <= 8 {
                    c.draw_text(r.x, r.y + 15, &format!("Core {} {}%", i, load), DIM.now());
                }
            }
            fy += cores_h;
        }
        let up = self.up;
        let facts: Vec<(&str, String)> = match self.graph {
            0 => alloc::vec![
                ("Utilization", format!("{}%", last.cpu)),
                ("Cores", format!("{}", self.cores.len())),
                ("Tasks", format!("{}", self.tasks.len())),
                ("Threads", format!("{}", self.tasks.iter().filter(|t| t.name.as_str() != "idle").map(|t| t.threads).sum::<u32>())),
                ("Switches", format!("{}/s", self.switch_rate)),
                ("Up time", format!("{}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60)),
            ],
            2 => {
                let mut f = alloc::vec![("Read", format!("{}/s", size(last.disk.0))), ("Write", format!("{}/s", size(last.disk.1)))];
                match storage::info() {
                    Some(d) => {
                        f.push(("Files use", size(d.used as u64)));
                        f.push(("Room", size(d.capacity as u64)));
                        f.push(("Saved", format!("{} times", d.generation)));
                        f.push(("Where", d.place));
                    }
                    None => f.push(("Files", String::from("in RAM only"))),
                }
                f
            }
            _ => {
                let mut f = alloc::vec![("Receive", format!("{}/s", size(last.net.0))), ("Send", format!("{}/s", size(last.net.1))), ("Status", String::from(net::status().text()))];
                if let Some(i) = net::info() {
                    f.push(("IP address", format!("{}", i.ip)));
                    f.push(("Connections", format!("{}", i.sockets)));
                    f.push(("Card", String::from(i.card)));
                }
                f
            }
        };
        self.draw_facts(c, left, fy, w, &facts);
    }

    fn draw_facts(&self, c: &mut Canvas, left: i32, fy: i32, w: i32, facts: &[(&str, String)]) {
        for (i, (label, text)) in facts.iter().enumerate() {
            let (col, row) = (i as i32 % 3, i as i32 / 3);
            let fx = left + col * (w / 3);
            c.draw_text(fx, fy + row * 40, label, DIM.now());
            c.draw_text(fx, fy + row * 40 + 17, &crate::desktop::fit_text(text, w / 3 - 8), TEXT.now());
        }
    }

    // ใต้กราฟของแรม: แถบว่าแรมไปอยู่ไหน, ตัวเลข, และใครใช้มากที่สุด
    fn draw_memory(&self, c: &mut Canvas, left: i32, top: i32, w: i32, bottom: i32, last: &Sample) {
        let u = self.usage;
        let parts = [("Programs", u.programs, BLUE.now()), ("System", u.system, PURPLE.now()), ("Files", u.files, GREEN.now()), ("Free", u.free, crate::theme::FAINT.now())];
        let bar = Rect::new(left, top, w, 14);
        c.fill_rect(bar, BAR.now());
        let (mut sum, mut from) = (0u64, 0);
        for (i, (name, bytes, color)) in parts.iter().enumerate() {
            sum += *bytes as u64;
            let to = (bar.w as u64 * sum / u.total.max(1) as u64) as i32;
            if i < 3 {
                c.fill_rect(Rect::new(bar.x + from, bar.y, to - from, bar.h), *color);
            }
            from = to;
            let lx = left + w * i as i32 / 4;
            c.fill_rect(Rect::new(lx, top + 23, 9, 9), *color);
            c.draw_text(lx + 14, top + 19, name, DIM.now());
            c.draw_text(lx + 14, top + 35, &size(*bytes as u64), TEXT.now());
        }
        c.stroke_rect(bar, LINE.now());

        let (word, _) = strain(last);
        let swap = if u.swap.1 == 0 { String::from("off") } else { size(u.swap.0 as u64) };
        let facts = [
            ("Pressure", String::from(word)),
            ("Available", size(u.available() as u64)),
            ("Total", size(u.total as u64)),
            ("Swap used", swap),
            ("From / to swap", format!("{} / {}", size(last.swapping.0), size(last.swapping.1))),
            ("Most used", size(self.memory.peak as u64)),
        ];
        self.draw_facts(c, left, top + 60, w, &facts);

        let mut list: Vec<&TaskInfo> = self.tasks.iter().filter(|t| t.name.as_str() != "idle" && !matches!(t.state, State::Done(_))).collect();
        list.sort_by_key(|t| (core::cmp::Reverse(t.memory), t.id));
        let head = top + 142;
        for (i, t) in list.iter().take(((bottom - head - 6) / 19).max(0) as usize).enumerate() {
            let ry = head + i as i32 * 19;
            let name = if t.name.as_str() == "desktop" { "System and built-in apps" } else { t.name.as_str() };
            let share = (t.memory as u64 * 1000 / u.total.max(1) as u64) as i32;
            c.fill_rect(Rect::new(left, ry - 1, (w * share / 1000).max(2), 17), SELECT.now());
            c.draw_text(left + 4, ry, name, TEXT.now());
            let text = size(t.memory as u64);
            c.draw_text(left + w - text_width(&text) - 4, ry, &text, TEXT.now());
        }
    }
}
