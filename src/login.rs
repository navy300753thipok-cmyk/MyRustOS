// login.rs — หน้าล็อกอิน และหน้าสร้างบัญชีแรกของเครื่อง
//
// แนวคิด:
// - ก่อนล็อกอิน desktop ทำงานในนามของ NOBODY (users.rs) ซึ่งเปิดไฟล์ของใครไม่ได้เลย
//   ล็อกอินสำเร็จ = desktop เปลี่ยน Cred ของตัวเองเป็นผู้ใช้คนนั้น ทุกแอปที่เปิดต่อจากนี้จึงมีสิทธิ์เท่าคนนั้น
// - ตรวจรหัสผ่านช้าโดยตั้งใจ (~0.1 วินาที หรือหลายวินาทีบน CPU จำลอง) จึงทำในงานเบื้องหลัง "login"
//   แล้ว desktop ถามผลเป็นระยะ (update) หน้าจอไม่ค้างระหว่างรอ
// - ผิดแล้วต้องรอ 1 วินาทีก่อนลองใหม่ กันคนไล่เดารหัส

use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::keyboard::{self, Key};
use crate::spin::SpinLock;
use crate::users::{self, User};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const PANEL: Rgb = Rgb(30, 34, 46);
const EDGE: Rgb = Rgb(86, 92, 108);
const TEXT: Rgb = Rgb(240, 240, 244);
const DIM: Rgb = Rgb(160, 162, 170);
const FIELD: Rgb = Rgb(20, 22, 30);
const INK: Rgb = crate::theme::TEXT.0; // หน้าล็อกอินมืดเสมอ (ยังไม่รู้ว่าใครใช้)
const ACCENT: Rgb = crate::theme::ACCENT;
const ERROR: Rgb = Rgb(255, 150, 140);
const RETRY_TICKS: u64 = 100;

type Answer = Arc<SpinLock<Option<Result<User, String>>>>;

pub struct Login {
    locked: bool,         // true = ดิสก์เข้ารหัสไว้ ถามรหัสดิสก์ก่อน (ยังไม่รู้ด้วยซ้ำว่ามีบัญชีใครบ้าง)
    setup: bool,          // true = ยังไม่มีบัญชี ให้สร้าง
    users: Vec<User>,     // บัญชีคนจริงในเครื่อง
    chosen: usize,
    fields: [String; 3],  // ชื่อ, รหัส, รหัสอีกครั้ง (หน้าล็อกอินใช้แค่ช่องรหัส)
    focus: usize,         // กำลังพิมพ์ช่องไหน
    message: String,
    waiting: Option<Answer>,
    retry_at: u64,
    away: bool, // แค่ล็อกหน้าจอ: หน้าต่างของคนนี้ยังเปิดอยู่ข้างหลัง คนอื่นเข้าไม่ได้
}

impl Login {
    pub fn new() -> Login {
        let locked = crate::storage::is_locked();
        let setup = !locked && users::needs_setup();
        Login {
            locked,
            setup,
            users: users::all().into_iter().filter(|u| u.uid >= 1000 && u.uid < 60000).collect(),
            chosen: 0,
            fields: [const { String::new() }; 3],
            focus: if setup { 0 } else { 1 },
            message: String::new(),
            waiting: None,
            retry_at: 0,
            away: false,
        }
    }

    // ล็อกหน้าจอของคนนี้ (ปลดได้ด้วยรหัสของเขาเท่านั้น)
    pub fn lock(name: &str) -> Login {
        let mut login = Login::new();
        login.users.retain(|u| u.name == name);
        login.away = true;
        login
    }

    pub fn is_lock(&self) -> bool {
        self.away
    }

    // เริ่มที่บัญชีนี้ (หลัง log out = คนที่เพิ่งออก)
    pub fn choose(&mut self, name: &str) {
        self.chosen = self.users.iter().position(|u| u.name == name).unwrap_or(0);
    }

    fn panel(&self, w: i32, h: i32) -> Rect {
        let (pw, ph) = if self.setup { (420, 400) } else { (380, 300) };
        Rect::new((w - pw) / 2, (h - ph) / 2, pw, ph)
    }

    // ช่องกรอกที่แสดง: (ลำดับใน fields, ป้าย, กรอบ)
    fn boxes(&self, p: Rect) -> Vec<(usize, &'static str, Rect)> {
        let field = |y: i32| Rect::new(p.x + 40, p.y + y, p.w - 80, 30);
        if self.setup {
            alloc::vec![(0, "User name", field(112)), (1, "Password", field(182)), (2, "Password again", field(252))]
        } else {
            alloc::vec![(1, if self.locked { "Disk password" } else { "Password" }, field(174))]
        }
    }

    fn button(&self, p: Rect) -> Rect {
        Rect::new(p.x + 40, p.bottom() - 84, p.w - 80, 34)
    }

    // ลูกศรเปลี่ยนบัญชีข้างรูป (มีเมื่อมีหลายบัญชี)
    fn arrows(&self, p: Rect) -> [Rect; 2] {
        let y = p.y + 52;
        [Rect::new(p.x + p.w / 2 - 90, y, 32, 32), Rect::new(p.x + p.w / 2 + 58, y, 32, 32)]
    }

    pub fn key(&mut self, key: Key) {
        if self.waiting.is_some() {
            return;
        }
        match key {
            Key::Char('\n') if self.setup && self.focus < 2 => self.focus += 1,
            Key::Char('\n') => self.submit(),
            Key::Char('\t') | Key::Down if self.setup => self.focus = (self.focus + 1) % 3,
            Key::Up if self.setup => self.focus = (self.focus + 2) % 3,
            Key::Left | Key::Up => self.switch(-1),
            Key::Right | Key::Down | Key::Char('\t') => self.switch(1),
            Key::Escape => self.fields[self.focus].clear(),
            Key::Char('\u{8}') => {
                self.fields[self.focus].pop();
            }
            Key::Char(c) if !c.is_control() => {
                let limit = if self.focus == 0 { 16 } else { users::MAX_PASSWORD };
                if self.fields[self.focus].len() + c.len_utf8() <= limit {
                    self.fields[self.focus].push(c);
                }
                self.message.clear();
            }
            _ => {}
        }
    }

    fn switch(&mut self, step: i32) {
        if !self.locked && !self.setup && self.users.len() > 1 {
            let n = self.users.len() as i32;
            self.chosen = (self.chosen as i32 + step).rem_euclid(n) as usize; // rem_euclid = หารเอาเศษที่ไม่ติดลบ
            self.fields[1].clear();
            self.message.clear();
        }
    }

    pub fn click(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if self.waiting.is_some() {
            return;
        }
        let p = self.panel(w, h);
        if let Some((i, ..)) = self.boxes(p).into_iter().find(|(_, _, r)| r.contains(x, y)) {
            self.focus = i;
        } else if self.button(p).contains(x, y) {
            self.submit();
        } else if self.arrows(p)[0].contains(x, y) {
            self.switch(-1);
        } else if self.arrows(p)[1].contains(x, y) {
            self.switch(1);
        }
    }

    fn submit(&mut self) {
        if crate::pic::ticks() < self.retry_at {
            return;
        }
        // take = เอารหัสออกจากช่องไปเลย ไม่ทิ้งค้างไว้ในหน้าจอนี้
        let password = core::mem::take(&mut self.fields[1]);
        let answer: Answer = Arc::new(SpinLock::new(None));
        let result = answer.clone();
        let spawned = if self.locked {
            crate::tasks::spawn("unlock", false, move || {
                let _root = crate::tasks::AsUser::root();
                // ปลดล็อกแล้วยังไม่ใช่การล็อกอิน: update สร้างหน้าใหม่จากบัญชีบนดิสก์
                *result.lock() = Some(Err(match crate::fs::open_locked(&password) {
                    Ok(key) => {
                        crate::update::boot(Some(key)); // มีรุ่นใหม่กว่าอยู่บนดิสก์ที่เพิ่งเปิดได้ = ส่งเครื่องต่อให้มัน
                        users::prepare();
                        crate::net::reload_settings();
                        String::new()
                    }
                    Err(why) => String::from(why),
                }));
                String::new()
            })
        } else if self.setup {
            let again = core::mem::take(&mut self.fields[2]);
            let name = self.fields[0].clone();
            if let Err(why) = users::check_name(&name) {
                self.message = alloc::format!("Name: {}", why);
                self.focus = 0;
                return;
            }
            if password != again {
                self.message = String::from("The two passwords are not the same");
                self.focus = 1;
                return;
            }
            crate::tasks::spawn("login", false, move || {
                *result.lock() = Some(users::create_first(&name, &password));
                String::new()
            })
        } else {
            let Some(user) = self.users.get(self.chosen).cloned() else { return };
            crate::tasks::spawn("login", false, move || {
                let ok = users::verify(&user.name, &password);
                *result.lock() = Some(if ok { Ok(user) } else { Err(String::from("Wrong password, try again")) });
                String::new()
            })
        };
        match spawned {
            Some(task) => {
                crate::tasks::release(task); // ผลกลับมาทาง answer
                self.message = String::from(if self.locked { "Unlocking the disk..." } else if self.setup { "Creating your account..." } else { "Checking..." });
                self.waiting = Some(answer);
            }
            None => self.message = String::from("The system is too busy, try again"),
        }
    }

    // เรียกเป็นระยะ: (ต้องวาดใหม่ไหม, ผู้ใช้ที่ล็อกอินสำเร็จ)
    pub fn update(&mut self) -> (bool, Option<User>) {
        let Some(answer) = &self.waiting else { return (false, None) };
        let Some(result) = answer.lock().take() else { return (false, None) };
        self.waiting = None;
        match result {
            Ok(user) => (true, Some(user)),
            Err(_) if self.locked && !crate::storage::is_locked() && crate::storage::ready() => {
                *self = Login::new();
                (true, None)
            }
            Err(why) => {
                self.message = why;
                self.focus = if self.setup { 0 } else { 1 };
                self.retry_at = crate::pic::ticks() + RETRY_TICKS;
                (true, None)
            }
        }
    }

    pub fn draw(&self, c: &mut Canvas, w: i32, h: i32) {
        let p = self.panel(w, h);
        c.blend_round(Rect::new(p.x - 4, p.y + 2, p.w + 8, p.h + 8), 20, Rgb(0, 0, 0), 60);
        c.blend_round(p, 16, PANEL, 222);
        let middle = |c: &mut Canvas, y: i32, text: &str, color: Rgb| {
            c.draw_text(p.x + (p.w - text_width(text)) / 2, p.y + y, text, color);
        };
        if self.setup {
            middle(c, 28, "Welcome to My Rust OS", TEXT);
            middle(c, 52, "Create the first account. It can use sudo.", DIM);
        } else if self.locked {
            // แม่กุญแจ
            let x = p.x + p.w / 2;
            c.blend_round(Rect::new(x - 17, p.y + 34, 34, 46), 17, TEXT, 255);
            c.blend_round(Rect::new(x - 10, p.y + 41, 20, 40), 10, PANEL, 255);
            c.blend_round(Rect::new(x - 26, p.y + 60, 52, 42), 8, ACCENT, 255);
            c.blend_round(Rect::new(x - 3, p.y + 74, 6, 14), 3, TEXT, 255);
            middle(c, 116, "This disk is encrypted", TEXT);
        } else {
            let name = self.users.get(self.chosen).map_or("", |u| u.name.as_str());
            // รูปแทนตัว: วงกลม + ตัวอักษรแรกของชื่อ
            c.blend_round(Rect::new(p.x + p.w / 2 - 38, p.y + 30, 76, 76), 38, Rgb(240, 120, 60), 255);
            if let Some(first) = name.chars().next() {
                let mut buffer = [0u8; 4];
                let letter = first.to_ascii_uppercase();
                let text = letter.encode_utf8(&mut buffer);
                if crate::smooth::on() {
                    let w = crate::gfx::text_width_big(text);
                    c.draw_text_scaled(p.x + (p.w - w) / 2, p.y + 52, text, TEXT, 2);
                } else {
                    c.draw_text_scaled(p.x + p.w / 2 - 12, p.y + 44, text, TEXT, 3);
                }
            }
            middle(c, 116, name, TEXT);
            if self.users.len() > 1 {
                for (r, label) in self.arrows(p).into_iter().zip(["<", ">"]) {
                    c.blend_rect(r, TEXT, 30);
                    c.draw_text(r.x + 12, r.y + 8, label, TEXT);
                }
            }
        }
        for (i, label, r) in self.boxes(p) {
            c.draw_text(r.x, r.y - 20, label, DIM);
            c.blend_round(r, 6, FIELD, 255);
            let active = self.focus == i && self.waiting.is_none();
            if active {
                c.blend_round(Rect::new(r.x + 6, r.bottom() - 2, r.w - 12, 2), 1, ACCENT, 255);
            }
            // รหัสผ่านแสดงเป็น * และยาวเกินช่องแสดงแค่ท้าย ๆ
            let shown = if i == 0 { self.fields[0].clone() } else { "*".repeat(self.fields[i].chars().count().min(34)) };
            c.draw_text(r.x + 8, r.y + 7, &shown, INK);
            if active {
                c.fill_rect(Rect::new(r.x + 9 + text_width(&shown), r.y + 6, 1, 18), INK);
            }
        }
        let b = self.button(p);
        c.blend_round(b, 8, if self.waiting.is_some() { EDGE } else { ACCENT }, 255);
        let label = if self.locked || self.away { "Unlock" } else if self.setup { "Create account" } else { "Log in" };
        c.draw_text(b.x + (b.w - text_width(label)) / 2, b.y + 9, label, TEXT);
        let (note, color) = if !self.message.is_empty() {
            (self.message.as_str(), if self.waiting.is_some() { DIM } else { ERROR })
        } else if self.setup {
            ("Empty password = anyone here can log in", DIM)
        } else if keyboard::thai_mode() {
            ("Keyboard: Thai  (` switches)", DIM)
        } else {
            (if self.locked { "Forgot it? Type the recovery key" } else if self.away { "Locked. Your windows are still open" } else { "Enter = log in" }, DIM)
        };
        c.draw_text(p.x + (p.w - text_width(note)) / 2, p.bottom() - 34, note, color);
    }
}
