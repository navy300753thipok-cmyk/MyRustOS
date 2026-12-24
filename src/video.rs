// video.rs — แอป Video: เล่นไฟล์ .mp4 / .m4v / .mov จากระบบไฟล์ (ตัวเล่นจริงอยู่ใน media.rs)
//
// - แถบควบคุมลอยอยู่ล่างภาพ ซ่อนเองเมื่อเล่นอยู่และเมาส์นิ่ง 2.5 วินาที (แบบ QuickTime)
// - Space = เล่น/หยุด, ซ้าย/ขวา = 5 วินาที, ขึ้น/ลง = ความดัง, M = ปิดเสียง, Home = เริ่มใหม่, F11 = เต็มจอ

use crate::desktop::fit_text;
use crate::fs;
use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::keyboard::Key;
use crate::media::{self, About, Media};
use crate::theme::WHITE;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::Ordering;

pub const PIXEL_WIDTH: i32 = 854;
pub const PIXEL_HEIGHT: i32 = 480;
const HIDE: u64 = 250; // tick
const BACK: Rgb = Rgb(0, 0, 0);
const DIM: Rgb = Rgb(170, 172, 182);

pub fn is_video_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".mp4") || n.ends_with(".m4v") || n.ends_with(".mov")
}

pub struct Video {
    path: String,
    media: Result<Arc<Media>, String>,
    about: Option<Result<About, String>>,
    shown: Option<Arc<media::Shown>>,
    position: i64,
    playing: bool,
    waiting: bool,
    quiet: u32, // ความดังก่อนปิดเสียง (0 = ไม่ได้ปิด)
    bar: bool,
    bar_until: u64,
    pointer: Option<(i32, i32)>,
    only_picture: bool, // update ครั้งล่าสุดเปลี่ยนแค่ภาพ แถบควบคุมเหมือนเดิม
    width: i32,
    height: i32,
}

impl Video {
    pub fn open(path: &str) -> Video {
        let media = Media::open_file(path);
        if let Ok(m) = &media {
            m.set_box(PIXEL_WIDTH as usize, PIXEL_HEIGHT as usize);
            m.play(true);
        }
        Video { path: String::from(path), media, about: None, shown: None, position: 0, playing: true, waiting: true, quiet: 0, bar: true, bar_until: crate::pic::ticks() + HIDE, pointer: None, only_picture: false, width: PIXEL_WIDTH, height: PIXEL_HEIGHT }
    }

    pub fn title(&self) -> String {
        String::from(fs::base_name(&self.path))
    }

    // ขนาดหน้าต่างที่พอดีกับภาพ (ไม่เกินกรอบ) เมื่อรู้แล้ว
    pub fn natural(&self, most: (usize, usize)) -> Option<(i32, i32)> {
        let Some(Ok(a)) = &self.about else { return None };
        if a.w == 0 {
            return None;
        }
        let (w, h) = if a.w <= most.0 && a.h <= most.1 { (a.w, a.h) } else { media::fit((a.w, a.h), most) };
        Some((w.max(480) as i32, h.max(270) as i32))
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        (self.width, self.height) = (w, h);
        if let Ok(m) = &self.media {
            m.set_box(w.max(1) as usize, h.max(1) as usize);
        }
    }

    fn wake(&mut self) -> bool {
        self.bar_until = crate::pic::ticks() + HIDE;
        !core::mem::replace(&mut self.bar, true)
    }

    // คืน (ต้องวาดใหม่, เพิ่งรู้ขนาดภาพ)
    pub fn update(&mut self, now: u64) -> (bool, bool) {
        let Ok(m) = &self.media else { return (false, false) };
        m.set_raw(crate::compose::active());
        let mut changed = false;
        let mut picture = false;
        let mut sized = false;
        if self.about.is_none() {
            self.about = m.about();
            changed = self.about.is_some();
            sized = changed;
        }
        if self.shown.as_ref().map_or(0, |s| s.serial) != m.serial.load(Ordering::Acquire) {
            let had = self.shown.as_ref().map(|s| (s.film.is_some(), s.w, s.h));
            self.shown = m.shown();
            picture = true;
            // ภาพแรก หรือเพิ่งเปลี่ยนวิธีวาด/ขนาด: ขอบดำรอบภาพเปลี่ยนด้วย
            changed |= had != self.shown.as_ref().map(|s| (true, s.w, s.h));
        }
        let (playing, waiting) = (m.is_playing(), m.waiting.load(Ordering::Acquire));
        let position = m.now();
        if (playing, waiting) != (self.playing, self.waiting) || (self.bar && position / 200_000 != self.position / 200_000) {
            changed = true;
        }
        (self.playing, self.waiting, self.position) = (playing, waiting, position);
        let over = self.pointer.is_some_and(|(x, y)| self.panel().contains(x, y));
        if self.bar && playing && !over && now > self.bar_until {
            self.bar = false;
            changed = true;
        }
        if !playing && !self.bar {
            self.bar = true;
            changed = true;
        }
        self.only_picture = !changed;
        (changed || picture, sized)
    }

    pub fn only_picture(&self) -> bool {
        self.only_picture
    }

    // ภาพดิบที่ให้การ์ดจอแปลงสีเอง: (ภาพ, เลขลำดับ, วางตรงไหนของหน้าต่าง)
    pub fn film(&self) -> Option<(Arc<crate::h264::Picture>, u32, Rect)> {
        let s = self.shown.as_ref()?;
        Some((s.film.clone()?, s.serial, self.place(s)))
    }

    // ส่วนของหน้าต่างที่ต้องอยู่เหนือภาพ
    pub fn over_picture(&self) -> Option<Rect> {
        self.bar.then(|| self.panel())
    }

    // ภาพพอดีหน้าต่างตามสัดส่วน อยู่ตรงกลาง
    fn place(&self, s: &media::Shown) -> Rect {
        // ขณะกำลังเปลี่ยนขนาดหน้าต่าง ภาพขนาดใหม่ยังไม่มา: ยืดภาพเดิมไปก่อน
        let (w, h) = media::fit((s.w, s.h), (self.width.max(1) as usize, self.height.max(1) as usize));
        let (w, h) = if (w as i32 - s.w as i32).abs() <= 2 && (h as i32 - s.h as i32).abs() <= 2 { (s.w, s.h) } else { (w, h) };
        Rect::new((self.width - w as i32) / 2, (self.height - h as i32) / 2, w as i32, h as i32)
    }

    pub fn hover(&mut self, at: Option<(i32, i32)>) -> bool {
        if at == self.pointer {
            return false;
        }
        self.pointer = at;
        at.is_some() && self.wake()
    }

    fn toggle(&mut self) {
        if let Ok(m) = &self.media {
            m.play(!m.is_playing());
        }
        self.wake();
    }

    fn jump(&mut self, us: i64) {
        if let Ok(m) = &self.media {
            m.go(us);
            self.position = us.clamp(0, m.length());
        }
        self.wake();
    }

    fn louder(&mut self, step: i32) {
        if let Ok(m) = &self.media {
            m.set_volume((m.volume() as i32 + step).clamp(0, 100) as u32);
            self.quiet = 0;
        }
        self.wake();
    }

    fn mute(&mut self) {
        if let Ok(m) = &self.media {
            let before = core::mem::replace(&mut self.quiet, 0);
            if before > 0 {
                m.set_volume(before);
            } else {
                self.quiet = m.volume().max(1);
                m.set_volume(0);
            }
        }
        self.wake();
    }

    pub fn key(&mut self, key: Key) {
        match key {
            Key::Char(' ') => self.toggle(),
            Key::Left => self.jump(self.position - 5_000_000),
            Key::Right => self.jump(self.position + 5_000_000),
            Key::Up => self.louder(10),
            Key::Down => self.louder(-10),
            Key::Char('m' | 'M') => self.mute(),
            Key::Home => self.jump(0),
            _ => {}
        }
    }

    // ---------- แถบควบคุม ----------

    fn panel(&self) -> Rect {
        let w = (self.width - 24).min(620);
        Rect::new((self.width - w) / 2, self.height - 62, w, 50)
    }
    fn button(&self) -> Rect {
        let p = self.panel();
        Rect::new(p.x + 8, p.y + 8, 34, 34)
    }
    fn line(&self) -> Rect {
        let p = self.panel();
        Rect::new(p.x + 104, p.y + 22, (p.w - 104 - 170).max(20), 6)
    }
    fn sound(&self) -> Rect {
        let p = self.panel();
        Rect::new(p.right() - 88, p.y + 22, 72, 6)
    }

    pub fn click(&mut self, x: i32, y: i32) {
        let shown = self.bar;
        self.wake();
        let grown = |r: Rect| Rect::new(r.x - 4, r.y - 12, r.w + 8, r.h + 24);
        let (line, sound) = (self.line(), self.sound());
        if shown && grown(line).contains(x, y) {
            let length = self.media.as_ref().map_or(0, |m| m.length());
            self.jump(length * (x - line.x).clamp(0, line.w) as i64 / line.w.max(1) as i64);
        } else if shown && grown(sound).contains(x, y) {
            if let Ok(m) = &self.media {
                m.set_volume(((x - sound.x).clamp(0, sound.w) * 100 / sound.w.max(1)) as u32);
            }
            self.quiet = 0;
        } else if shown && self.panel().contains(x, y) && !self.button().contains(x, y) {
            if x > sound.x - 34 && x < sound.x {
                self.mute();
            }
        } else {
            self.toggle();
        }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        let all = Rect::new(x, y, self.width, self.height);
        match &self.shown {
            Some(s) if s.film.is_some() => c.fill_rect(all, BACK), // การ์ดวางภาพทับให้
            Some(s) => {
                let r = self.place(s);
                let r = Rect::new(x + r.x, y + r.y, r.w, r.h);
                for side in [
                    Rect::new(all.x, all.y, all.w, r.y - all.y), Rect::new(all.x, r.bottom(), all.w, all.bottom() - r.bottom()),
                    Rect::new(all.x, r.y, r.x - all.x, r.h), Rect::new(r.right(), r.y, all.right() - r.right(), r.h),
                ] {
                    if side.w > 0 && side.h > 0 {
                        c.fill_rect(side, BACK);
                    }
                }
                c.draw_image(r, s.w, s.h, &s.pixels);
            }
            None => c.fill_rect(all, BACK),
        }
        let error = match (&self.media, &self.about) {
            (Err(why), _) | (_, Some(Err(why))) => Some(why.as_str()),
            _ => None,
        };
        let middle = |c: &mut Canvas, text: &str, color: Rgb| {
            let text = fit_text(text, self.width - 40);
            c.draw_text(x + (self.width - text_width(&text)) / 2, y + self.height / 2 - 8, &text, color);
        };
        if let Some(why) = error {
            middle(c, why, Rgb(255, 130, 118));
            return;
        }
        match &self.about {
            None => middle(c, "Loading...", DIM),
            Some(Ok(a)) if a.w == 0 => middle(c, "Sound only", DIM),
            _ => {}
        }
        if !self.bar {
            return;
        }
        let at = |r: Rect| Rect::new(r.x + x, r.y + y, r.w, r.h);
        c.blend_round(at(self.panel()), 12, Rgb(28, 28, 32), 205);
        let b = at(self.button());
        let (cx, cy) = (b.x + b.w / 2, b.y + b.h / 2);
        if self.playing {
            c.fill_rect(Rect::new(cx - 7, cy - 8, 5, 16), WHITE);
            c.fill_rect(Rect::new(cx + 2, cy - 8, 5, 16), WHITE);
        } else {
            for i in 0..14 {
                let h = (14 - i) * 9 / 14;
                c.fill_rect(Rect::new(cx - 5 + i, cy - h, 1, h * 2), WHITE);
            }
        }
        let length = self.media.as_ref().map_or(0, |m| m.length());
        let line = at(self.line());
        let mono = clock(self.position);
        c.draw_text(line.x - 12 - text_width(&mono), line.y - 6, &mono, WHITE);
        c.fill_rect(line, Rgb(92, 92, 100));
        let done = if length > 0 { (line.w as i64 * self.position.min(length) / length) as i32 } else { 0 };
        c.fill_rect(Rect::new(line.x, line.y, done, line.h), Rgb(10, 132, 255));
        c.fill_circle(line.x + done, line.y + line.h / 2, 7, WHITE);
        c.draw_text(line.right() + 12, line.y - 6, &clock(length), DIM);
        let sound = at(self.sound());
        let volume = self.media.as_ref().map_or(0, |m| m.volume()) as i32;
        speaker(c, sound.x - 24, sound.y + 3, volume);
        c.fill_rect(sound, Rgb(92, 92, 100));
        c.fill_rect(Rect::new(sound.x, sound.y, sound.w * volume / 100, sound.h), WHITE);
        if self.waiting && self.playing && self.shown.is_some() {
            middle(c, "Loading...", WHITE);
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        if let Ok(m) = &self.media {
            m.close();
            serial_println!("video: {} pictures shown, {} skipped", m.drawn.load(Ordering::Relaxed), m.dropped.load(Ordering::Relaxed));
        }
    }
}

fn speaker(c: &mut Canvas, x: i32, y: i32, volume: i32) {
    c.fill_rect(Rect::new(x, y - 3, 4, 6), WHITE);
    for i in 0..5 {
        c.fill_rect(Rect::new(x + 4 + i, y - 3 - i, 1, 6 + i * 2), WHITE);
    }
    for i in 0..(volume + 49) / 50 {
        c.fill_rect(Rect::new(x + 12 + i * 4, y - 3 - i * 2, 2, 6 + i * 4), WHITE);
    }
}

fn clock(us: i64) -> String {
    let s = us.max(0) / 1_000_000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
