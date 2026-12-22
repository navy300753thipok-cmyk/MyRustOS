// editor.rs — แอป Text Editor: เปิด แก้ และบันทึกไฟล์ในระบบไฟล์ RAM
//
// แนวคิด:
// - เก็บข้อความเป็น "รายการบรรทัด" (Vec<String>) แก้กลางบรรทัดได้ง่าย กด Enter = ผ่าบรรทัดเป็นสอง
//   Backspace ที่ต้นบรรทัด = ต่อบรรทัดนี้เข้ากับบรรทัดบน
// - จอแสดงได้ VIEW_ROWS x VIEW_COLS ตัวอักษร ถ้าไฟล์ยาว/กว้างกว่านั้น เลื่อน "หน้าต่างมอง" (top, left) ตามเคอร์เซอร์
// - ปุ่ม: ลูกศร Home End PageUp PageDown, Ctrl+S บันทึก, Ctrl+Q หรือ Esc ปิด (ถ้ายังไม่บันทึกต้องกดสองครั้ง)

use crate::font::{GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::gfx::{byte_at_cell, next_cluster, prev_char, prev_cluster, str_cells, Canvas, Rect, Rgb};
use crate::theme::Tone;
use crate::keyboard::Key;
use crate::syntax::{self, Kind, Language, State};
use alloc::string::String;
use alloc::vec::Vec;

const VIEW_COLS: usize = 76;
const VIEW_ROWS: usize = 24;
const GUTTER: usize = 5; // ช่องเลขบรรทัด เช่น "  12 "
const PADDING: i32 = 6;
const STATUS_HEIGHT: i32 = 24;
const MAX_COLORED: usize = 256 * 1024; // ไฟล์ใหญ่กว่านี้ไม่ใส่สี (ต้องอ่านทั้งไฟล์ใหม่ทุกครั้งที่แก้)
const MAX_FILE: usize = 1 << 20; // ไม่ให้บันทึกไฟล์ใหญ่เกิน 1 MB (กันพิมพ์ค้างจน RAM หมด)

pub const PIXEL_WIDTH: i32 = ((GUTTER + VIEW_COLS) * GLYPH_WIDTH) as i32 + 2 * PADDING;
pub const PIXEL_HEIGHT: i32 = (VIEW_ROWS * GLYPH_HEIGHT) as i32 + 2 * PADDING + STATUS_HEIGHT;

const PAGE: Tone = Tone(Rgb(30, 30, 33), Rgb(255, 255, 255));
const TEXT: Tone = crate::theme::TEXT;
const GUTTER_BG: Tone = crate::theme::PAGE;
const GUTTER_TEXT: Tone = Tone(Rgb(110, 112, 124), Rgb(150, 152, 162));
const CURRENT_LINE: Tone = Tone(Rgb(42, 44, 52), Rgb(238, 242, 250));
const CURSOR: Tone = Tone(Rgb(120, 180, 255), Rgb(20, 100, 220));
const STATUS_BG: Tone = crate::theme::BAR;
const STATUS_TEXT: Tone = Tone(Rgb(235, 235, 240), Rgb(36, 36, 40));
const STATUS_DIM: Tone = Tone(Rgb(160, 160, 170), Rgb(100, 102, 112));
const SELECTION: Tone = crate::theme::SELECT;

type Pos = (usize, usize); // (บรรทัด, ไบต์ในบรรทัด)

// ภาพถ่ายของเอกสารก่อนแก้ ไว้ย้อนกลับ (undo) แบบง่ายที่สุด: เก็บทั้งข้อความ + ตำแหน่งเคอร์เซอร์
struct Snapshot {
    lines: Vec<String>,
    row: usize,
    col: usize,
}

const UNDO_STEPS: usize = 200; // จำได้กี่ครั้ง
const UNDO_BYTES: usize = 8 << 20; // รวมกันไม่เกิน 8 MB (ไฟล์ใหญ่ = จำได้น้อยครั้งลง)

pub struct Editor {
    pub name: String,
    language: Option<Language>, // ใส่สีแบบภาษาไหน None = ไม่ใส่
    states: Vec<State>,         // สถานะของตัวแยกคำที่ต้นแต่ละบรรทัด (syntax.rs)
    lines: Vec<String>, // UTF-8 (ไทยได้) ตัวไทยกิน 3 ไบต์ จึงต้องแปลงไบต์ ↔ ช่องบนจอด้วยฟังก์ชันใน gfx
    row: usize,         // เคอร์เซอร์อยู่บรรทัดไหน
    col: usize,         // และไบต์ที่เท่าไรในบรรทัด (อยู่ต้นกลุ่มตัวอักษรเสมอ)
    want_col: usize,    // ช่องบนจอที่อยากอยู่ตอนกดขึ้น/ลง (ผ่านบรรทัดสั้นแล้วกลับมาที่เดิมได้)
    top: usize,         // บรรทัดแรกที่แสดงบนจอ
    left: usize,        // ช่องแรกที่แสดง (เลื่อนแนวนอน)
    modified: bool,
    anchor: Option<Pos>, // จุดเริ่มเลือกข้อความ (เลือก = จาก anchor ถึงเคอร์เซอร์) None = ไม่ได้เลือก
    quit_armed: bool, // กด Ctrl+Q ไปแล้วหนึ่งครั้งตอนยังไม่บันทึก
    undo: Vec<Snapshot>, // ก่อนแก้แต่ละครั้ง (ตัวท้ายสุด = ล่าสุด)
    redo: Vec<Snapshot>, // ที่ undo ไป (Ctrl+Y ทำซ้ำ) พิมพ์อะไรใหม่ = ล้างทิ้ง
    typing: bool,        // แป้นก่อนหน้าเป็นการพิมพ์ตัวอักษร: พิมพ์ต่อกันนับเป็น undo ครั้งเดียว (แบบ Notepad)
    message: String,
    pub wants_close: bool,
    cred: crate::users::Cred, // เปิดไฟล์ในนามใคร บันทึกก็ในนามคนนั้น (เช่น sudo edit)
    pub saved: bool, // เพิ่งบันทึก ให้ desktop วาดแอป Files ใหม่
    view_cols: usize, // ขนาดที่เห็น (เปลี่ยนตามขนาดหน้าต่าง)
    view_rows: usize,
    width: i32,
    height: i32,
}

impl Editor {
    // เปิดไฟล์ ถ้าไม่มีไฟล์นี้ก็เริ่มด้วยหน้าว่าง (สร้างไฟล์จริงตอนบันทึก)
    pub fn open(name: &str) -> Editor {
        // read_any: ไฟล์ใน RAM หรือบนดิสก์ FAT (/mnt) ก็ได้
        let (text, message) = match crate::fs::read_any(name) {
            Ok(data) if data.len() > MAX_FILE => (String::new(), String::from("File is too big for the editor (max 1 MB)")),
            Ok(data) => (String::from_utf8_lossy(&data).into_owned(), String::from("Ctrl+S save  Ctrl+Z undo  Ctrl+Q quit")),
            Err(crate::fs::FsError::NotFound) => (String::new(), String::from("New file - Ctrl+S to create it")),
            Err(e) => (String::new(), alloc::format!("Cannot open: {}", e)),
        };
        // Tab → 4 ช่องว่าง, ตัดอักขระ \r ตัวอื่นเก็บไว้ทั้งหมด (ไทยแสดงได้, ตัวที่ฟอนต์ไม่มีขึ้นเป็น ■ แต่ไม่หาย)
        let mut lines: Vec<String> = Vec::new();
        for raw in text.split('\n') {
            let mut line = String::new();
            for c in raw.chars() {
                match c {
                    '\t' => line.push_str("    "),
                    '\r' => {}
                    c if !c.is_control() => line.push(c),
                    _ => line.push('?'),
                }
            }
            lines.push(line);
        }
        // ไฟล์ที่จบด้วย \n จะได้บรรทัดว่างเกินมาหนึ่งบรรทัดตอนท้าย ตัดทิ้ง
        if lines.len() > 1 && lines.last().map_or(false, |l| l.is_empty()) {
            lines.pop();
        }
        let mut editor = Editor {
            name: String::from(name),
            language: syntax::language(name, lines.first().map_or("", |l| l.as_str())),
            states: Vec::new(),
            lines,
            row: 0,
            col: 0,
            want_col: 0,
            top: 0,
            left: 0,
            modified: false,
            anchor: None,
            quit_armed: false,
            undo: Vec::new(),
            redo: Vec::new(),
            typing: false,
            message,
            wants_close: false,
            cred: crate::tasks::cred(),
            saved: false,
            view_cols: VIEW_COLS,
            view_rows: VIEW_ROWS,
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
        };
        editor.rescan();
        editor
    }

    // อ่านทั้งไฟล์ใหม่ จำสถานะที่ต้นทุกบรรทัด (256 KB ใช้ไม่กี่มิลลิวินาที)
    fn rescan(&mut self) {
        self.states.clear();
        let Some(language) = self.language else { return };
        if self.lines.iter().map(|l| l.len() + 1).sum::<usize>() > MAX_COLORED {
            return;
        }
        let mut state = 0;
        for line in &self.lines {
            self.states.push(state);
            state = syntax::scan(language, line, state, |_, _, _| {});
        }
    }

    pub fn key(&mut self, key: Key) {
        self.handle_key(key);
        if matches!(key, Key::Char(_) | Key::Delete | Key::Ctrl(_)) {
            self.rescan();
        }
    }

    fn handle_key(&mut self, key: Key) {
        let quit_pressed = matches!(key, Key::Ctrl('q') | Key::Escape);
        match key {
            Key::Ctrl('z') => return self.undo_redo(true),
            Key::Ctrl('y') => return self.undo_redo(false),
            _ => {}
        }
        // แป้นที่อาจแก้ข้อความ: ถ่ายภาพเก็บไว้ก่อน (พิมพ์ตัวอักษรต่อเนื่อง = ใช้ภาพเดิม ไม่ถ่ายใหม่)
        let edits = matches!(key, Key::Char(_) | Key::Delete | Key::Ctrl('x') | Key::Ctrl('v'));
        let letter = matches!(key, Key::Char(c) if !c.is_control() && c != ' ') && self.anchor.is_none();
        let snapped = edits && !(letter && self.typing);
        if snapped {
            self.snapshot();
        }
        self.typing = letter;
        let mut vertical = false; // ขยับขึ้น/ลง: ไม่ต้องจำคอลัมน์ใหม่
        let moving = matches!(key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown);
        if moving {
            // Shift + ลูกศร = ขยายส่วนที่เลือก, ลูกศรเฉย ๆ = เลิกเลือก
            if crate::keyboard::shift_held() {
                if self.anchor.is_none() {
                    self.anchor = Some((self.row, self.col));
                }
            } else {
                self.anchor = None;
            }
        }
        match key {
            Key::Ctrl('a') => {
                // เลือกทั้งหมด: anchor ที่ต้นไฟล์ เคอร์เซอร์ไปท้ายไฟล์
                self.anchor = Some((0, 0));
                self.row = self.lines.len() - 1;
                self.col = self.lines[self.row].len();
            }
            Key::Ctrl('c') | Key::Ctrl('x') => {
                if let Some(text) = self.selected_text() {
                    crate::clipboard::set(&text);
                    if key == Key::Ctrl('x') {
                        self.delete_selection();
                    }
                    self.message = alloc::format!("Copied {} characters", text.chars().count());
                }
            }
            Key::Ctrl('v') => {
                let text = crate::clipboard::get();
                self.delete_selection();
                self.insert_text(&text);
            }
            // พิมพ์/ลบตอนมีส่วนที่เลือก: ลบส่วนนั้นก่อน (Backspace/Delete ลบอย่างเดียว)
            Key::Char('\u{8}') | Key::Delete if self.delete_selection() => {}
            Key::Char('\n') => {
                self.delete_selection();
                // บรรทัดใหม่เยื้องเท่าบรรทัดเดิม และลึกขึ้นหนึ่งขั้นหลัง : ของ Python หรือ {
                let before = &self.lines[self.row][..self.col];
                let mut indent = before.len() - before.trim_start_matches(' ').len();
                let opens = match self.language {
                    Some(Language::Python) => before.trim_end().ends_with(':'),
                    Some(Language::Shell | Language::Lua) | None => false,
                    Some(_) => before.trim_end().ends_with('{'),
                };
                if opens {
                    indent += 4;
                }
                // ผ่าบรรทัดที่เคอร์เซอร์: split_off = ตัดส่วนท้ายออกมาเป็น String ใหม่
                let rest = self.lines[self.row].split_off(self.col);
                self.lines.insert(self.row + 1, " ".repeat(indent) + &rest);
                self.row += 1;
                self.col = indent;
                self.modified = true;
            }
            Key::Char('\u{8}') => {
                let before = &self.lines[self.row][..self.col];
                if self.language.is_some() && self.col > 0 && before.bytes().all(|b| b == b' ') {
                    // ในช่องเยื้องต้นบรรทัดของโค้ด: ถอยทีละขั้น (4 ช่อง)
                    let keep = (self.col - 1) / 4 * 4;
                    self.lines[self.row].replace_range(keep..self.col, "");
                    self.col = keep;
                    self.modified = true;
                } else if self.col > 0 {
                    // ลบทีละตัว (ไทย: ลบวรรณยุกต์/สระก่อน แล้วค่อยพยัญชนะ)
                    self.col = prev_char(&self.lines[self.row], self.col);
                    self.lines[self.row].remove(self.col);
                    self.modified = true;
                } else if self.row > 0 {
                    // ต้นบรรทัด: เอาบรรทัดนี้ไปต่อท้ายบรรทัดบน
                    let line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                    self.lines[self.row].push_str(&line);
                    self.modified = true;
                }
            }
            Key::Delete => {
                if self.col < self.lines[self.row].len() {
                    // ลบทั้งกลุ่ม (พยัญชนะ + สระบน/ล่าง + วรรณยุกต์)
                    let end = next_cluster(&self.lines[self.row], self.col);
                    self.lines[self.row].replace_range(self.col..end, "");
                    self.modified = true;
                } else if self.row + 1 < self.lines.len() {
                    let next = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next);
                    self.modified = true;
                }
            }
            Key::Char('\t') => {
                self.delete_selection();
                self.lines[self.row].insert_str(self.col, "    ");
                self.col += 4;
                self.modified = true;
            }
            Key::Char(c) if !c.is_control() => {
                self.delete_selection(); // พิมพ์ทับส่วนที่เลือก
                self.lines[self.row].insert(self.col, c);
                self.col += c.len_utf8(); // len_utf8 = ตัวนี้กินกี่ไบต์ (ไทย = 3)
                self.modified = true;
            }
            Key::Left => {
                if self.col > 0 {
                    self.col = prev_cluster(&self.lines[self.row], self.col);
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.lines[self.row].len();
                }
            }
            Key::Right => {
                if self.col < self.lines[self.row].len() {
                    self.col = next_cluster(&self.lines[self.row], self.col);
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            Key::Up => {
                self.row = self.row.saturating_sub(1);
                vertical = true;
            }
            Key::Down => {
                self.row = (self.row + 1).min(self.lines.len() - 1);
                vertical = true;
            }
            Key::PageUp => {
                self.row = self.row.saturating_sub(self.view_rows - 1);
                vertical = true;
            }
            Key::PageDown => {
                self.row = (self.row + self.view_rows - 1).min(self.lines.len() - 1);
                vertical = true;
            }
            Key::Home => self.col = 0,
            Key::End => self.col = self.lines[self.row].len(),
            Key::Ctrl('s') => self.save(),
            Key::Ctrl('q') | Key::Escape => {
                if self.modified && !self.quit_armed {
                    self.message = String::from("Not saved! Ctrl+Q again = quit anyway, Ctrl+S = save");
                    self.quit_armed = true;
                    return;
                }
                self.wants_close = true;
            }
            _ => {}
        }
        // ถ่ายภาพไว้แต่ไม่มีอะไรเปลี่ยน (เช่น Backspace ที่ต้นไฟล์) ทิ้งภาพนั้น
        if snapped && self.undo.last().map_or(false, |s| s.lines == self.lines) {
            self.undo.pop();
        } else if snapped {
            self.redo.clear();
        }
        if !quit_pressed {
            self.quit_armed = false;
        }
        if vertical {
            // ขึ้น/ลง: พยายามอยู่คอลัมน์เดิม แต่ไม่เกินความยาวบรรทัดใหม่
            self.col = byte_at_cell(&self.lines[self.row], self.want_col);
        } else {
            self.want_col = self.cursor_cell();
        }
        self.scroll_to_cursor();
    }

    // ---------- undo / redo ----------

    fn snapshot(&mut self) {
        self.undo.push(Snapshot { lines: self.lines.clone(), row: self.row, col: self.col });
        // เกินโควตา: ทิ้งของเก่าสุด (iter().map().sum() = รวมขนาดทุกภาพ)
        let size = |s: &Snapshot| s.lines.iter().map(|l| l.len() + 24).sum::<usize>();
        while self.undo.len() > 1 && (self.undo.len() > UNDO_STEPS || self.undo.iter().map(size).sum::<usize>() > UNDO_BYTES) {
            self.undo.remove(0);
        }
    }

    // undo = true: ย้อนหนึ่งครั้ง, false: ทำซ้ำ (redo) ภาพปัจจุบันย้ายไปอีกกอง สลับกันไปมาได้
    fn undo_redo(&mut self, undo: bool) {
        let (from, to) = if undo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(snap) = from.pop() else {
            self.message = String::from(if undo { "Nothing to undo" } else { "Nothing to redo" });
            return;
        };
        // core::mem::replace = ใส่ค่าใหม่แล้วได้ค่าเก่าคืนมา (ย้ายข้อความทั้งก้อนโดยไม่ต้องก๊อป)
        let lines = core::mem::replace(&mut self.lines, snap.lines);
        to.push(Snapshot { lines, row: self.row, col: self.col });
        self.row = snap.row.min(self.lines.len() - 1);
        self.col = snap.col.min(self.lines[self.row].len());
        self.anchor = None;
        self.typing = false;
        self.modified = true;
        self.message = alloc::format!("{} ({} more)  Ctrl+Z undo  Ctrl+Y redo", if undo { "Undo" } else { "Redo" }, if undo { self.undo.len() } else { self.redo.len() });
        self.want_col = self.cursor_cell();
        self.scroll_to_cursor();
    }

    // ---------- เลือกข้อความ + คลิปบอร์ด ----------

    // ส่วนที่เลือก (ต้น, ท้าย) เรียงแล้ว, None = ไม่ได้เลือกหรือเลือกว่าง
    fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        let b = (self.row, self.col);
        if a == b {
            return None;
        }
        // tuple เทียบกันได้: เทียบบรรทัดก่อน ถ้าเท่ากันเทียบไบต์
        Some(if a < b { (a, b) } else { (b, a) })
    }

    fn selected_text(&self) -> Option<String> {
        let ((r1, c1), (r2, c2)) = self.selection()?;
        if r1 == r2 {
            return Some(String::from(&self.lines[r1][c1..c2]));
        }
        let mut out = String::from(&self.lines[r1][c1..]);
        for r in r1 + 1..r2 {
            out.push('\n');
            out.push_str(&self.lines[r]);
        }
        out.push('\n');
        out.push_str(&self.lines[r2][..c2]);
        Some(out)
    }

    // ลบส่วนที่เลือก คืน true ถ้ามีอะไรถูกลบ
    fn delete_selection(&mut self) -> bool {
        let Some(((r1, c1), (r2, c2))) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let tail = String::from(&self.lines[r2][c2..]);
        self.lines[r1].truncate(c1);
        self.lines[r1].push_str(&tail);
        // drain(ช่วง) = เอาบรรทัดกลาง ๆ ออกจาก Vec ทีเดียว
        self.lines.drain(r1 + 1..=r2);
        self.row = r1;
        self.col = c1;
        self.anchor = None;
        self.modified = true;
        true
    }

    // วางข้อความ (หลายบรรทัดได้) ที่เคอร์เซอร์
    fn insert_text(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => {
                    let rest = self.lines[self.row].split_off(self.col);
                    self.lines.insert(self.row + 1, rest);
                    self.row += 1;
                    self.col = 0;
                }
                '\t' => {
                    self.lines[self.row].insert_str(self.col, "    ");
                    self.col += 4;
                }
                c if !c.is_control() => {
                    self.lines[self.row].insert(self.col, c);
                    self.col += c.len_utf8();
                }
                _ => {} // \r และตัวควบคุมอื่นทิ้ง
            }
        }
        self.modified = true;
    }

    // ตำแหน่งในข้อความที่จุด (x, y) นับจากมุมแอป
    fn pos_at(&self, x: i32, y: i32) -> Pos {
        let gw = GLYPH_WIDTH as i32;
        let gh = GLYPH_HEIGHT as i32;
        let screen_row = ((y - PADDING).max(0) / gh) as usize;
        let row = (self.top + screen_row).min(self.lines.len() - 1);
        let text_x = PADDING + GUTTER as i32 * gw;
        // + gw/2 = คลิกครึ่งขวาของตัวอักษร เคอร์เซอร์ไปหลังตัวนั้น
        let cell = self.left + ((x - text_x + gw / 2).max(0) / gw) as usize;
        (row, byte_at_cell(&self.lines[row], cell))
    }

    // กดเมาส์: วางเคอร์เซอร์ (Shift+คลิก = เลือกจากเคอร์เซอร์เดิมถึงตรงนี้)
    pub fn press(&mut self, x: i32, y: i32) {
        let (row, col) = self.pos_at(x, y);
        self.typing = false; // ย้ายเคอร์เซอร์ = เริ่ม undo กลุ่มใหม่
        if crate::keyboard::shift_held() {
            if self.anchor.is_none() {
                self.anchor = Some((self.row, self.col));
            }
        } else {
            self.anchor = Some((row, col)); // จุดเริ่ม ถ้าลากต่อ = เลือก
        }
        self.row = row;
        self.col = col;
        self.want_col = self.cursor_cell();
    }

    // ลากเมาส์ค้าง: เคอร์เซอร์ตามเมาส์ ส่วนที่เลือกขยายตาม
    pub fn drag_to(&mut self, x: i32, y: i32) {
        let (row, col) = self.pos_at(x, y);
        self.row = row;
        self.col = col;
        self.want_col = self.cursor_cell();
        self.scroll_to_cursor();
    }

    // หน้าต่างเปลี่ยนขนาด: คำนวณจำนวนบรรทัด/ช่องที่เห็นใหม่
    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w;
        self.height = h;
        self.view_cols = ((w - 2 * PADDING) / GLYPH_WIDTH as i32 - GUTTER as i32).max(10) as usize;
        self.view_rows = ((h - 2 * PADDING - STATUS_HEIGHT) / GLYPH_HEIGHT as i32).max(3) as usize;
        self.scroll_to_cursor();
    }

    // เคอร์เซอร์อยู่ช่องที่เท่าไรบนจอ
    fn cursor_cell(&self) -> usize {
        str_cells(&self.lines[self.row][..self.col])
    }

    // ล้อเมาส์: เลื่อนหน้าจอ lines บรรทัด (ลบ = ขึ้น) เคอร์เซอร์อยู่ที่เดิม
    pub fn scroll(&mut self, lines: i32) {
        let max_top = self.lines.len().saturating_sub(self.view_rows) as i32;
        self.top = (self.top as i32 + lines).clamp(0, max_top) as usize;
    }

    // เลื่อนหน้าต่างมองให้เห็นเคอร์เซอร์เสมอ
    fn scroll_to_cursor(&mut self) {
        let col = self.cursor_cell();
        if self.row < self.top {
            self.top = self.row;
        }
        if self.row >= self.top + self.view_rows {
            self.top = self.row + 1 - self.view_rows;
        }
        if col < self.left {
            self.left = col;
        }
        if col >= self.left + self.view_cols {
            self.left = col + 1 - self.view_cols;
        }
    }

    // เมนู Edit: (ย้อนได้ไหม, ทำซ้ำได้ไหม, มีข้อความที่เลือกไหม)
    pub fn can_edit(&self) -> (bool, bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty(), self.selected_text().is_some())
    }

    pub fn is_modified(&self) -> bool {
        self.modified
    }

    fn save(&mut self) {
        // join = ต่อทุกบรรทัดด้วย \n คั่น (ไฟล์ข้อความแบบ Unix จบด้วย \n)
        let mut text = self.lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        if text.len() > MAX_FILE {
            self.message = String::from("File too large to save (max 1 MB)");
            return;
        }
        let result = {
            let _as = crate::tasks::AsUser::new(self.cred);
            crate::fs::write_any(&self.name, text.as_bytes())
        };
        self.message = match result {
            Ok(()) => {
                self.modified = false;
                self.saved = true;
                alloc::format!("Saved {} bytes to {}", text.len(), self.name)
            }
            Err(e) => alloc::format!("Cannot save: {}", e),
        };
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, focused: bool) {
        let gw = GLYPH_WIDTH as i32;
        let gh = GLYPH_HEIGHT as i32;
        let text_height = self.height - STATUS_HEIGHT;
        let gutter_width = GUTTER as i32 * gw + PADDING;
        c.fill_rect(Rect::new(x, y, self.width, text_height), PAGE.now());
        c.fill_rect(Rect::new(x, y, gutter_width, text_height), GUTTER_BG.now());

        let text_x = x + PADDING + GUTTER as i32 * gw;
        for screen_row in 0..self.view_rows {
            let index = self.top + screen_row;
            if index >= self.lines.len() {
                break;
            }
            let py = y + PADDING + screen_row as i32 * gh;
            if index == self.row && focused {
                c.fill_rect(Rect::new(gutter_width + x, py, self.width - gutter_width, gh), CURRENT_LINE.now());
            }
            // พื้นสีฟ้าใต้ส่วนที่เลือก (บรรทัดกลาง ๆ เลือกทั้งบรรทัด + ช่องท้ายแทนตัวขึ้นบรรทัด)
            if let Some(((r1, c1), (r2, c2))) = self.selection() {
                if index >= r1 && index <= r2 {
                    let line = &self.lines[index];
                    let from = if index == r1 { str_cells(&line[..c1]) } else { 0 };
                    let to = if index == r2 { str_cells(&line[..c2]) } else { str_cells(line) + 1 };
                    let from = from.max(self.left) as i32 - self.left as i32;
                    let to = to.min(self.left + self.view_cols) as i32 - self.left as i32;
                    if to > from {
                        let sx = x + PADDING + GUTTER as i32 * gw + from * gw;
                        c.fill_rect(Rect::new(sx, py, (to - from) * gw, gh), SELECTION.now());
                    }
                }
            }
            // เลขบรรทัด ชิดขวาในช่อง 4 ตัว
            let number = alloc::format!("{:4}", index + 1);
            c.draw_text_mono(x + PADDING, py, &number, GUTTER_TEXT.now());
            // เฉพาะส่วนที่อยู่ในหน้าต่างมอง (เลื่อนแนวนอนแล้ว)
            let line = &self.lines[index];
            let start = byte_at_cell(line, self.left);
            if start < line.len() {
                let end = byte_at_cell(line, self.left + self.view_cols);
                match (self.language, self.states.get(index)) {
                    (Some(language), Some(&state)) => {
                        syntax::scan(language, line, state, |from, to, kind: Kind| {
                            let (from, to) = (from.max(start), to.min(end));
                            if from < to {
                                let cell = str_cells(&line[start..from]) as i32;
                                c.draw_text_mono(text_x + cell * gw, py, &line[from..to], kind.color());
                            }
                        });
                    }
                    _ => {
                        c.draw_text_mono(text_x, py, &line[start..end], TEXT.now());
                    }
                }
            }
        }
        if focused {
            // เคอร์เซอร์อาจอยู่นอกจอได้ถ้าเพิ่งเลื่อนด้วยล้อเมาส์ (ไม่วาด)
            if self.row >= self.top && self.row < self.top + self.view_rows {
                let cx = text_x + (self.cursor_cell() - self.left) as i32 * gw;
                let cy = y + PADDING + (self.row - self.top) as i32 * gh;
                c.fill_rect(Rect::new(cx, cy, 2, gh), CURSOR.now());
            }
        }

        // แถบสถานะล่าง: ชื่อไฟล์ [+] = ยังไม่บันทึก, ตำแหน่งเคอร์เซอร์, ข้อความ
        let sy = y + text_height;
        c.fill_rect(Rect::new(x, sy, self.width, STATUS_HEIGHT), STATUS_BG.now());
        let left = alloc::format!(
            "{}{}   Ln {}, Col {}",
            self.name,
            if self.modified { " [+]" } else { "" },
            self.row + 1,
            self.cursor_cell() + 1
        );
        c.draw_text(x + 8, sy + 4, &left, STATUS_TEXT.now());
        let message_x = x + self.width - 8 - crate::gfx::text_width(&self.message);
        c.draw_text(message_x.max(x + 8 + crate::gfx::text_width(&left) + 16), sy + 4, &self.message, STATUS_DIM.now());
    }
}
