// player.rs — แอป Music: เล่นไฟล์ WAV / FLAC / MP3 จากระบบไฟล์
//
// - ถอดรหัสในงานเบื้องหลัง "music" (หนึ่งงานต่อหนึ่งเพลง) หน้าจอจึงไม่กระตุก และเสียงไม่สะดุดเวลาลากหน้าต่าง
// - หน้าต่างกับงานคุยกันผ่าน Shared: หน้าต่างฝากคำสั่ง (หยุด/เลื่อน) งานบอกว่าถอดถึงไหนแล้ว
// - Space = หยุด/เล่นต่อ, ซ้าย/ขวา = ถอย/ข้าม 5 วินาที, ขึ้น/ลง = เพลงก่อน/ถัดไปในโฟลเดอร์เดียวกัน

use crate::audio;
use crate::desktop::fit_text;
use crate::fs::{self, FS};
use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::theme::Tone;
use crate::keyboard::Key;
use crate::music::{self, Song};
use crate::spin::SpinLock;
use crate::tasks;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const PIXEL_WIDTH: i32 = 460;
pub const PIXEL_HEIGHT: i32 = 250;
const BARS: usize = 53;
const LATENCY: u64 = 120; // ms ที่ค้างในบัฟเฟอร์ของการ์ด

const BACK: Tone = crate::theme::PAGE;
const PANEL: Tone = crate::theme::CARD;
const TEXT: Tone = crate::theme::TEXT;
const DIM: Tone = crate::theme::DIM;
const ACCENT: Rgb = Rgb(236, 92, 134);
const ERROR: Tone = Tone(Rgb(240, 110, 100), Rgb(200, 40, 30));

#[derive(Default)]
struct Shared {
    about: SpinLock<Option<Result<About, String>>>, // None = กำลังโหลด
    stream: AtomicU32,
    decoded: AtomicU64, // ถอดไปถึงเฟรมไหนแล้ว
    seek: AtomicU64,    // เฟรมที่ขอเลื่อนไป + 1 (0 = ไม่ได้ขอ)
    ended: AtomicBool,
}

#[derive(Clone, Default, PartialEq)]
struct About {
    title: String,
    artist: String,
    format: String,
    rate: u32,
    total: u64,
}

pub struct Player {
    path: String,
    songs: Vec<String>, // เพลงทุกไฟล์ในโฟลเดอร์เดียวกัน
    shared: Arc<Shared>,
    task: Option<u32>,
    about: Option<Result<About, String>>,
    paused: bool,
    ended: bool,
    position: u64, // ms
    bars: [u8; BARS],
    due: u64,
    lost: u64, // หูฟังหลุดครั้งล่าสุดที่จัดการไปแล้ว
    width: i32,
    height: i32,
}

impl Player {
    pub fn open(path: &str) -> Player {
        let mut p = Player {
            path: String::new(),
            songs: Vec::new(),
            shared: Arc::new(Shared::default()),
            task: None,
            about: None,
            paused: false,
            ended: false,
            position: 0,
            bars: [0; BARS],
            due: 0,
            lost: 0,
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
        };
        p.play(path);
        p
    }

    pub fn play(&mut self, path: &str) {
        let dir = String::from(fs::parent(path));
        self.songs = FS.lock().list_dir(&dir).into_iter().filter(|e| !e.is_dir && music::is_music_name(&e.name)).map(|e| fs::join(&dir, &e.name)).collect();
        self.path = String::from(path);
        self.load();
    }

    pub fn title(&self) -> String {
        format!("{} - Music", fs::base_name(&self.path))
    }

    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            tasks::detach(task);
        }
        audio::close(self.shared.stream.load(Ordering::Acquire));
    }

    fn load(&mut self) {
        self.stop();
        self.shared = Arc::new(Shared::default()); // งานเก่ายังถืออันเดิมอยู่ จะไม่มายุ่งกับเพลงใหม่
        self.about = None;
        self.paused = false;
        self.ended = false;
        self.position = 0;
        let (shared, path) = (self.shared.clone(), self.path.clone());
        self.task = tasks::spawn("music", true, move || {
            tasks::set_nice(0, -5);
            if let Err(why) = play_file(&path, &shared) {
                *shared.about.lock() = Some(Err(why));
            }
            audio::close(shared.stream.load(Ordering::Acquire));
            shared.ended.store(true, Ordering::Release);
            String::new()
        });
        match self.task {
            Some(task) => tasks::release(task),
            None => self.about = Some(Err(String::from("Too many tasks running"))),
        }
    }

    fn song(&self) -> Option<&About> {
        self.about.as_ref().and_then(|a| a.as_ref().ok())
    }

    fn length(&self) -> u64 {
        self.song().map_or(0, |a| a.total * 1000 / a.rate.max(1) as u64)
    }

    pub fn update(&mut self, now: u64) -> bool {
        if now < self.due {
            return false;
        }
        let lost = crate::bt_audio::LOST_AT.load(Ordering::Acquire);
        if lost > self.lost {
            self.lost = lost;
            if !self.paused && !self.ended && now < lost + 100 {
                self.toggle();
            }
        }
        self.due = now + 8; // ~12 ครั้งต่อวินาที พอให้แถบเสียงดูเคลื่อนไหว
        let mut changed = false;
        if self.about.is_none() {
            self.about = self.shared.about.lock().clone();
            changed = self.about.is_some();
        }
        if !self.ended && self.shared.ended.load(Ordering::Acquire) {
            self.ended = true;
            self.task = None;
            changed = true;
            // จบเพลงเอง (ไม่ใช่เปิดไม่ได้) = เล่นเพลงถัดไป จนหมดโฟลเดอร์
            let at = self.songs.iter().position(|s| *s == self.path).unwrap_or(0);
            if self.song().is_some() && at + 1 < self.songs.len() {
                self.path = self.songs[at + 1].clone();
                self.load();
                return true;
            }
            self.position = self.length();
        }
        if self.paused || self.ended {
            if self.bars.iter().any(|&b| b > 0) {
                self.bars.iter_mut().for_each(|b| *b = b.saturating_sub(12));
                changed = true;
            }
            return changed;
        }
        if let Some(rate) = self.song().map(|a| a.rate as u64) {
            let stream = self.shared.stream.load(Ordering::Acquire);
            if self.shared.seek.load(Ordering::Acquire) == 0 {
                let played = self.shared.decoded.load(Ordering::Acquire).saturating_sub(audio::queued(stream) as u64);
                self.position = (played * 1000 / rate).saturating_sub(LATENCY);
            }
            self.bars.rotate_left(1);
            self.bars[BARS - 1] = audio::level(stream);
            changed = true;
        }
        changed
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w;
        self.height = h;
    }

    // ---------- คำสั่ง ----------

    fn toggle(&mut self) {
        if self.ended {
            self.load();
            return;
        }
        self.paused = !self.paused;
        audio::set_paused(self.shared.stream.load(Ordering::Acquire), self.paused);
    }

    fn seek(&mut self, ms: u64) {
        let Some(rate) = self.song().map(|a| a.rate as u64) else { return };
        if self.ended {
            return;
        }
        let ms = ms.min(self.length());
        self.position = ms;
        self.shared.seek.store(ms * rate / 1000 + 1, Ordering::Release);
    }

    fn step(&mut self, step: isize) {
        if self.songs.is_empty() {
            return;
        }
        let at = self.songs.iter().position(|s| *s == self.path).unwrap_or(0) as isize;
        self.path = self.songs[(at + step).rem_euclid(self.songs.len() as isize) as usize].clone();
        self.load();
    }

    pub fn key(&mut self, key: Key) {
        match key {
            Key::Char(' ') => self.toggle(),
            Key::Left => self.seek(self.position.saturating_sub(5000)),
            Key::Right => self.seek(self.position + 5000),
            Key::Up | Key::PageUp => self.step(-1),
            Key::Down | Key::PageDown => self.step(1),
            Key::Home => self.seek(0),
            _ => {}
        }
    }

    // ---------- ตำแหน่งของที่กดได้ ----------

    fn line(&self) -> Rect {
        Rect::new(18, self.height - 88, self.width - 36, 8)
    }

    fn button(&self, i: i32) -> Rect {
        Rect::new(self.width / 2 - 75 + i * 52, self.height - 50, 46, 34)
    }

    pub fn click(&mut self, x: i32, y: i32) {
        let line = self.line();
        if Rect::new(line.x, line.y - 8, line.w, line.h + 16).contains(x, y) {
            self.seek(self.length() * (x - line.x) as u64 / line.w.max(1) as u64);
            return;
        }
        match (0..3).find(|&i| self.button(i).contains(x, y)) {
            Some(0) => self.step(-1),
            Some(1) => self.toggle(),
            Some(_) => self.step(1),
            None => {}
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        c.fill_rect(Rect::new(x, y, self.width, self.height), BACK.now());
        // ปกเพลง: โน้ตตัวใหญ่
        c.fill_rect(Rect::new(x + 18, y + 18, 72, 72), ACCENT);
        c.draw_text_scaled(x + 38, y + 22, "♪", crate::theme::WHITE, 4);
        let (tx, tw) = (x + 104, self.width - 122);
        let name = fs::base_name(&self.path);
        match &self.about {
            None => {
                c.draw_text_scaled(tx, y + 18, &fit_text(name, tw / 2), TEXT.now(), 2);
                c.draw_text(tx, y + 56, "Loading...", DIM.now());
            }
            Some(Err(why)) => {
                c.draw_text_scaled(tx, y + 18, &fit_text(name, tw / 2), TEXT.now(), 2);
                c.draw_text(tx, y + 56, &fit_text(why, tw), ERROR.now());
            }
            Some(Ok(a)) => {
                let title = if a.title.is_empty() { name } else { &a.title };
                c.draw_text_scaled(tx, y + 18, &fit_text(title, tw / 2), TEXT.now(), 2);
                c.draw_text(tx, y + 54, &fit_text(if a.artist.is_empty() { "Unknown artist" } else { &a.artist }, tw), DIM.now());
                c.draw_text(tx, y + 72, &fit_text(&a.format, tw), DIM.now());
            }
        }
        // แถบความแรงของเสียง ไหลจากขวาไปซ้าย
        let line = self.line();
        let (top, room) = (y + 100, line.y - 100 - 12);
        if room > 8 {
            for (i, &level) in self.bars.iter().enumerate() {
                let h = (room * level as i32 / 100).max(2);
                c.fill_rect(Rect::new(x + 18 + i as i32 * line.w / BARS as i32, top + room - h, line.w / BARS as i32 - 2, h), Tone(Rgb(110, 60, 92), Rgb(240, 186, 210)).now());
            }
        }
        let length = self.length();
        let line = Rect::new(line.x + x, line.y + y, line.w, line.h);
        c.fill_rect(line, PANEL.now());
        let done = if length > 0 { (line.w as u64 * self.position.min(length) / length) as i32 } else { 0 };
        c.fill_rect(Rect::new(line.x, line.y, done, line.h), ACCENT);
        c.fill_rect(Rect::new(line.x + done - 3, line.y - 4, 6, line.h + 8), TEXT.now());
        c.draw_text(line.x, line.y + 14, &clock(self.position), DIM.now());
        let total = clock(length);
        c.draw_text(line.right() - text_width(&total), line.y + 14, &total, DIM.now());
        for i in 0..3 {
            let r = self.button(i);
            let r = Rect::new(r.x + x, r.y + y, r.w, r.h);
            c.fill_rect(r, if i == 1 { ACCENT } else { PANEL.now() });
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            match i {
                1 if self.paused || self.ended => triangle(c, cx - 5, cy, 9, 1),
                1 => {
                    c.fill_rect(Rect::new(cx - 7, cy - 8, 5, 16), TEXT.now());
                    c.fill_rect(Rect::new(cx + 2, cy - 8, 5, 16), TEXT.now());
                }
                0 => {
                    c.fill_rect(Rect::new(cx - 8, cy - 7, 3, 14), TEXT.now());
                    triangle(c, cx + 6, cy, 7, -1);
                }
                _ => {
                    c.fill_rect(Rect::new(cx + 5, cy - 7, 3, 14), TEXT.now());
                    triangle(c, cx - 6, cy, 7, 1);
                }
            }
        }
        if self.songs.len() > 1 {
            let at = self.songs.iter().position(|s| *s == self.path).map_or(0, |i| i + 1);
            c.draw_text(x + 18, y + self.height - 40, &format!("{} / {}", at, self.songs.len()), DIM.now());
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

// สามเหลี่ยมแบบพิกเซลขั้นบันได ชี้ขวา (direction 1) หรือซ้าย (-1)
fn triangle(c: &mut Canvas, x: i32, y: i32, size: i32, direction: i32) {
    for i in 0..size {
        let h = size - i;
        c.fill_rect(Rect::new(x + i * direction * 3 / 2, y - h, 2, h * 2), TEXT.now());
    }
}

fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

// งานเบื้องหลัง: อ่านไฟล์ ถอดรหัส ป้อนตัวผสมเสียง
fn play_file(path: &str, shared: &Shared) -> Result<(), String> {
    let data = fs::read_any(path).map_err(|_| String::from("Cannot read the file"))?;
    let mut song = Song::open(Arc::new(data))?;
    let stream = audio::open("Music", song.rate, 2, 0).ok_or_else(|| String::from("No sound card found"))?;
    shared.stream.store(stream, Ordering::Release);
    let about = About {
        title: song.title.clone(),
        artist: song.artist.clone(),
        format: format!("{}  {}.{} kHz  {}", song.format, song.rate / 1000, song.rate / 100 % 10, if song.channels == 1 { "mono" } else { "stereo" }),
        rate: song.rate,
        total: song.total,
    };
    *shared.about.lock() = Some(Ok(about));
    let mut block = Vec::new();
    loop {
        block.clear();
        let more = song.next(&mut block);
        shared.decoded.store(song.position(), Ordering::Release);
        let mut rest = &block[..];
        // จบแล้วก็ยังรอรับคำสั่งเลื่อนกลับ จนกว่าเสียงที่ค้างจะเล่นหมด
        loop {
            if tasks::should_stop() {
                return Ok(());
            }
            let wanted = shared.seek.load(Ordering::Acquire);
            if wanted > 0 {
                audio::flush(stream);
                song.seek(wanted - 1);
                shared.decoded.store(song.position(), Ordering::Release);
                let _ = shared.seek.compare_exchange(wanted, 0, Ordering::AcqRel, Ordering::Relaxed);
                break;
            }
            if rest.is_empty() {
                if more {
                    break;
                }
                if audio::queued(stream) <= 32 {
                    audio::finish(stream);
                    tasks::sleep(12);
                    return Ok(());
                }
                tasks::sleep(3);
                continue;
            }
            match audio::write(stream, rest) {
                None => return Ok(()),
                Some(0) => tasks::sleep(4),
                Some(n) => rest = &rest[n..],
            }
        }
    }
}
