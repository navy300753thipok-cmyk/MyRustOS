// editor.rs — แอป Text Editor: เปิด แก้ และบันทึกไฟล์ในระบบไฟล์ RAM
//
// แนวคิด:
// - เก็บข้อความเป็น "รายการบรรทัด" (Vec<String>) แก้กลางบรรทัดได้ง่าย กด Enter = ผ่าบรรทัดเป็นสอง
//   Backspace ที่ต้นบรรทัด = ต่อบรรทัดนี้เข้ากับบรรทัดบน
// - จอแสดงได้ VIEW_ROWS x VIEW_COLS ตัวอักษร ถ้าไฟล์ยาว/กว้างกว่านั้น เลื่อน "หน้าต่างมอง" (top, left) ตามเคอร์เซอร์
// - ปุ่ม: ลูกศร Home End PageUp PageDown, Ctrl+S บันทึก, Ctrl+Q หรือ Esc ปิด (ถ้ายังไม่บันทึกต้องกดสองครั้ง)
//   Ctrl+F ค้นหา, Ctrl+H ค้นหาและแทนที่, Ctrl+R บันทึกแล้วรันใน Terminal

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
const MATCH: Tone = Tone(Rgb(96, 80, 22), Rgb(255, 232, 140)); // ทุกที่ที่ค้นเจอ
const FIND_HEIGHT: i32 = 28; // แถบค้นหาหนึ่งแถว
const RUN_WIDTH: i32 = 52;

type Pos = (usize, usize); // (บรรทัด, ไบต์ในบรรทัด)

// ภาพถ่ายของเอกสารก่อนแก้ ไว้ย้อนกลับ (undo) แบบง่ายที่สุด: เก็บทั้งข้อความ + ตำแหน่งเคอร์เซอร์
struct Snapshot {
    lines: Vec<String>,
    row: usize,
    col: usize,
}

const UNDO_STEPS: usize = 200; // จำได้กี่ครั้ง
const UNDO_BYTES: usize = 8 << 20; // รวมกันไม่เกิน 8 MB (ไฟล์ใหญ่ = จำได้น้อยครั้งลง)

// แถบค้นหา (Ctrl+F) และแทนที่ (Ctrl+H) ใต้ข้อความ
struct Find {
    text: String,
    with: String,
    replacing: bool, // มีแถวที่สอง
    in_with: bool,   // กำลังพิมพ์ในช่อง "แทนด้วย"
    focus: bool,     // แป้นไปที่แถบนี้ (คลิกในข้อความ = กลับไปแก้ข้อความ)
    fresh: bool,     // ยังไม่ได้แก้คำเดิม: พิมพ์ตัวแรก = แทนทั้งคำ
    from: Pos,       // เคอร์เซอร์อยู่ตรงไหนตอนเปิด (พิมพ์คำค้น = หาจากตรงนี้ไป)
    found: Vec<(usize, usize, usize)>, // ทุกที่ที่เจอ: (บรรทัด, ไบต์เริ่ม, ไบต์จบ) เรียงแล้ว
}

#[derive(Clone, Copy, PartialEq)]
enum Press {
    Run,
    FindField,
    WithField,
    Previous,
    Next,
    Replace,
    ReplaceAll,
    CloseFind,
}

pub struct Editor {
    pub name: String,
    find: Option<Find>,
    pub run: Option<String>, // ขอให้ desktop รันคำสั่งนี้ใน Terminal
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
    partial: bool,   // หน้านี้ไม่ใช่เนื้อไฟล์จริงทั้งหมด (ใหญ่ไป ไม่ใช่ข้อความ เปิดไม่ได้): ห้ามบันทึก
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
        // ที่เห็นไม่ใช่เนื้อไฟล์จริงทั้งหมด = ห้ามบันทึก ไม่งั้นไฟล์จริง (วิดีโอ ไฟล์ใหญ่) ถูกทับด้วยหน้าว่าง
        let mut partial = true;
        let (text, message) = match crate::fs::read_any(name) {
            Ok(data) if data.len() > MAX_FILE => (String::new(), String::from("File is too big for the editor (max 1 MB)")),
            Ok(data) => match String::from_utf8(data) {
                Ok(text) if !text.contains('\0') => {
                    partial = false;
                    (text, String::from("Ctrl+S save  Ctrl+Z undo  Ctrl+Q quit"))
                }
                Ok(text) => (text, String::from("This is not a text file: look only")),
                Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), String::from("This is not a text file (UTF-8): look only")),
            },
            Err(crate::fs::FsError::NotFound) => {
                partial = false;
                (String::new(), String::from("New file - Ctrl+S to create it"))
            }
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
            find: None,
            run: None,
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
            partial,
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
        match key {
            Key::Ctrl('f') => return self.open_find(false),
            Key::Ctrl('h') => return self.open_find(true),
            Key::Ctrl('r') | Key::F(5) => return self.run_file(),
            Key::F(3) if self.find.is_some() => return self.step(crate::keyboard::shift_held()),
            Key::F(3) => return self.open_find(false),
            // Esc ปิดแถบค้นหาก่อน กดอีกครั้งจึงปิดหน้าต่าง
            Key::Escape if self.find.is_some() => return self.close_find(),
            _ => {}
        }
        if self.find.as_ref().is_some_and(|f| f.focus) && self.find_key(key) {
            return;
        }
        self.handle_key(key);
        if matches!(key, Key::Char(_) | Key::Delete | Key::Ctrl(_)) {
            self.rescan();
            self.search();
        }
    }

    // ---------- รัน ----------

    // คำสั่งที่รันไฟล์นี้ (None = ไม่ใช่โปรแกรมที่รันได้เลย)
    fn runner(&self) -> Option<&'static str> {
        match self.language? {
            Language::Python => Some("python3"),
            Language::Lua => Some("lua"),
            Language::Shell => Some("sh"),
            _ => None,
        }
    }

    pub fn can_run(&self) -> bool {
        self.runner().is_some()
    }

    fn run_file(&mut self) {
        let Some(program) = self.runner() else {
            self.message = String::from("Only Python, Lua and shell files can be run");
            return;
        };
        self.save(); // รันจากดิสก์: ต้องเป็นรุ่นที่เห็นอยู่ และไฟล์ใหม่ต้องมีจริง
        if self.modified || !crate::fs::FS.lock().exists(&self.name) {
            return; // บันทึกไม่ได้ (ข้อความบอกเหตุอยู่ในแถบล่างแล้ว)
        }
        self.run = Some(alloc::format!("{} {}", program, crate::terminal::quoted(crate::fs::base_name(&self.name))));
    }

    // ---------- ค้นหาและแทนที่ ----------

    fn open_find(&mut self, replacing: bool) {
        let from = self.selection().map_or((self.row, self.col), |(a, _)| a);
        // เลือกคำไว้ในบรรทัดเดียว = ค้นคำนั้นเลย ไม่งั้นใช้คำที่ค้นครั้งก่อน
        let chosen = self.selected_text().filter(|t| !t.contains('\n'));
        let (old, with) = self.find.take().map_or((String::new(), String::new()), |f| (f.text, f.with));
        self.find = Some(Find { text: chosen.unwrap_or(old), with, replacing, in_with: false, focus: true, fresh: true, from, found: Vec::new() });
        self.layout();
        self.search();
        self.go_from_start();
    }

    fn close_find(&mut self) {
        // จำคำไว้ไม่ได้ถ้าทิ้งทั้งก้อน แต่เปิดใหม่มักค้นคำใหม่ หรือเลือกคำไว้ก่อน
        self.find = None;
        self.layout();
    }

    // หาทุกที่ที่ตรง (ไม่สนตัวเล็ก/ใหญ่ของอังกฤษ)
    fn search(&mut self) {
        let Some(f) = &mut self.find else { return };
        f.found.clear();
        let need = f.text.as_bytes();
        if need.is_empty() {
            return;
        }
        for (row, line) in self.lines.iter().enumerate() {
            let line = line.as_bytes();
            let mut at = 0;
            while at + need.len() <= line.len() {
                if line[at..at + need.len()].eq_ignore_ascii_case(need) {
                    f.found.push((row, at, at + need.len()));
                    at += need.len();
                } else {
                    at += 1;
                }
            }
        }
    }

    // ส่วนที่เลือกอยู่คือที่ที่เจออันไหน
    fn current_match(&self) -> Option<usize> {
        let ((r1, c1), (r2, c2)) = self.selection()?;
        self.find.as_ref()?.found.iter().position(|&m| r1 == r2 && m == (r1, c1, c2))
    }

    fn show_match(&mut self, index: usize) {
        let Some(&(row, start, end)) = self.find.as_ref().and_then(|f| f.found.get(index)) else { return };
        self.anchor = Some((row, start));
        (self.row, self.col) = (row, end);
        self.typing = false;
        self.want_col = self.cursor_cell();
        if row < self.top || row >= self.top + self.view_rows {
            self.top = row.saturating_sub(self.view_rows / 2); // กระโดดไกล: ให้อยู่กลางจอ เห็นรอบ ๆ ด้วย
        }
        self.scroll_to_cursor();
    }

    fn go_from_start(&mut self) {
        let Some(f) = &self.find else { return };
        if f.found.is_empty() {
            self.anchor = None;
            return;
        }
        let i = f.found.partition_point(|&(r, c, _)| (r, c) < f.from);
        self.show_match(i % f.found.len());
    }

    fn step(&mut self, back: bool) {
        let count = self.find.as_ref().map_or(0, |f| f.found.len());
        if count == 0 {
            return;
        }
        let next = match self.current_match() {
            Some(i) => if back { (i + count - 1) % count } else { (i + 1) % count },
            None => {
                // เคอร์เซอร์ย้ายไปที่อื่นแล้ว: นับจากตรงนั้น
                let here = (self.row, self.col);
                let i = self.find.as_ref().map_or(0, |f| f.found.partition_point(|&(r, c, _)| (r, c) < here));
                if back { (i + count - 1) % count } else { i % count }
            }
        };
        self.show_match(next);
    }

    fn replace_one(&mut self) {
        if self.current_match().is_some() {
            let with = self.find.as_ref().map_or(String::new(), |f| f.with.clone());
            self.begin_change();
            self.delete_selection();
            self.insert_text(&with);
            self.rescan();
            self.search();
        }
        self.step(false);
    }

    fn replace_all(&mut self) {
        let Some(f) = &self.find else { return };
        let (count, with) = (f.found.len(), f.with.clone());
        if count == 0 {
            return;
        }
        let found = f.found.clone();
        self.begin_change();
        for &(row, start, end) in found.iter().rev() {
            self.lines[row].replace_range(start..end, &with); // จากท้ายมาต้น ตำแหน่งที่เหลือจึงไม่เลื่อน
        }
        self.modified = true;
        self.anchor = None;
        self.col = self.col.min(self.lines[self.row].len());
        while !self.lines[self.row].is_char_boundary(self.col) {
            self.col -= 1;
        }
        self.rescan();
        self.search();
        self.want_col = self.cursor_cell();
        self.scroll_to_cursor();
        self.message = alloc::format!("Replaced {}  Ctrl+Z undo", count);
    }

    fn begin_change(&mut self) {
        self.snapshot();
        self.redo.clear();
        self.typing = false;
        self.quit_armed = false;
    }

    // แป้นขณะพิมพ์ในแถบค้นหา คืน false = ไม่ใช่ของแถบ ส่งให้ข้อความตามปกติ
    fn find_key(&mut self, key: Key) -> bool {
        let Some(f) = &mut self.find else { return false };
        let in_with = f.in_with;
        let field = if in_with { &mut f.with } else { &mut f.text };
        let old = field.clone();
        match key {
            Key::Char('\n') if in_with => {
                self.replace_one();
                return true;
            }
            Key::Char('\n') => {
                self.step(crate::keyboard::shift_held());
                return true;
            }
            Key::Down | Key::Up => {
                self.step(key == Key::Up);
                return true;
            }
            Key::Char('\t') => {
                f.in_with = f.replacing && !in_with;
                f.fresh = true;
                return true;
            }
            Key::Char('\u{8}') if f.fresh => field.clear(),
            Key::Char('\u{8}') => drop(field.pop()),
            Key::Char(c) if !c.is_control() => {
                if f.fresh {
                    field.clear();
                }
                field.push(c);
            }
            Key::Ctrl('v') => {
                let text = crate::clipboard::get();
                if f.fresh {
                    field.clear();
                }
                field.push_str(text.lines().next().unwrap_or(""));
            }
            Key::Ctrl('a') => {
                f.fresh = true;
                return true;
            }
            Key::Ctrl('c' | 'x') => return true, // ช่องสั้น ๆ ไม่มีส่วนที่เลือก: อย่าไปตัดข้อความจริงโดยไม่ตั้งใจ
            Key::Ctrl(_) => return false, // บันทึก ย้อน ทำซ้ำ ใช้ได้เหมือนเดิม
            _ => return true,
        }
        f.fresh = false;
        if !in_with && *field != old {
            self.search();
            self.go_from_start();
        }
        true
    }

    // ความสูงของแถบค้นหา (0 = ปิดอยู่)
    fn find_height(&self) -> i32 {
        self.find.as_ref().map_or(0, |f| if f.replacing { 2 * FIND_HEIGHT } else { FIND_HEIGHT })
    }

    // ทุกอย่างที่กดได้นอกข้อความ (นับจากมุมแอป) ใช้ที่เดียวทั้งวาดและคลิก
    fn buttons(&self) -> Vec<(Rect, Press)> {
        let mut out = Vec::new();
        if self.can_run() {
            out.push((Rect::new(self.width - RUN_WIDTH - 4, self.height - STATUS_HEIGHT + 3, RUN_WIDTH, STATUS_HEIGHT - 6), Press::Run));
        }
        let Some(f) = &self.find else { return out };
        let y = self.height - STATUS_HEIGHT - self.find_height() + 3;
        let (h, right) = (FIND_HEIGHT - 6, self.width - 6);
        let field = Rect::new(68, y, (right - 200 - 68).max(60), h);
        out.push((field, Press::FindField));
        out.push((Rect::new(right - 86, y, 26, h), Press::Previous));
        out.push((Rect::new(right - 56, y, 26, h), Press::Next));
        out.push((Rect::new(right - 26, y, 26, h), Press::CloseFind));
        if f.replacing {
            let y = y + FIND_HEIGHT;
            out.push((Rect { y, ..field }, Press::WithField));
            out.push((Rect::new(right - 116, y, 64, h), Press::Replace));
            out.push((Rect::new(right - 48, y, 48, h), Press::ReplaceAll));
        }
        out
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

    // กดเมาส์: วางเคอร์เซอร์ (Shift+คลิก = เลือกจากเคอร์เซอร์เดิมถึงตรงนี้) คืน true = กดในข้อความ ลากต่อเพื่อเลือกได้
    pub fn press(&mut self, x: i32, y: i32) -> bool {
        if y >= self.height - STATUS_HEIGHT - self.find_height() {
            let hit = self.buttons().into_iter().find(|(r, _)| r.contains(x, y)).map(|(_, b)| b);
            match hit {
                Some(Press::Run) => self.run_file(),
                Some(Press::Previous) => self.step(true),
                Some(Press::Next) => self.step(false),
                Some(Press::Replace) => self.replace_one(),
                Some(Press::ReplaceAll) => self.replace_all(),
                Some(Press::CloseFind) => self.close_find(),
                Some(field @ (Press::FindField | Press::WithField)) => {
                    if let Some(f) = &mut self.find {
                        (f.focus, f.in_with, f.fresh) = (true, field == Press::WithField, false);
                    }
                }
                None => {}
            }
            return false;
        }
        if let Some(f) = &mut self.find {
            f.focus = false;
        }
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
        true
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
        self.layout();
    }

    fn layout(&mut self) {
        let (w, h) = (self.width, self.height - self.find_height());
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
        if self.partial {
            self.message = String::from("Not saved: that would destroy the real file");
            return;
        }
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
        let text_height = self.height - STATUS_HEIGHT - self.find_height();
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
            if let Some(f) = &self.find {
                let line = &self.lines[index];
                let first = f.found.partition_point(|m| m.0 < index);
                for &(_, start, end) in f.found[first..].iter().take_while(|m| m.0 == index) {
                    let cell = |at: usize| str_cells(&line[..at]).clamp(self.left, self.left + self.view_cols) - self.left;
                    let (from, to) = (cell(start) as i32, cell(end) as i32);
                    c.fill_rect(Rect::new(text_x + from * gw, py, (to - from) * gw, gh), MATCH.now());
                }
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
        if focused && !self.find.as_ref().is_some_and(|f| f.focus) {
            // เคอร์เซอร์อาจอยู่นอกจอได้ถ้าเพิ่งเลื่อนด้วยล้อเมาส์ (ไม่วาด)
            if self.row >= self.top && self.row < self.top + self.view_rows {
                let cx = text_x + (self.cursor_cell() - self.left) as i32 * gw;
                let cy = y + PADDING + (self.row - self.top) as i32 * gh;
                c.fill_rect(Rect::new(cx, cy, 2, gh), CURSOR.now());
            }
        }

        // แถบสถานะล่าง: ชื่อไฟล์ [+] = ยังไม่บันทึก, ตำแหน่งเคอร์เซอร์, ข้อความ
        self.draw_find(c, x, y, focused);
        let sy = y + self.height - STATUS_HEIGHT;
        c.fill_rect(Rect::new(x, sy, self.width, STATUS_HEIGHT), STATUS_BG.now());
        let left = alloc::format!(
            "{}{}   Ln {}, Col {}",
            self.name,
            if self.modified { " [+]" } else { "" },
            self.row + 1,
            self.cursor_cell() + 1
        );
        c.draw_text(x + 8, sy + 4, &left, STATUS_TEXT.now());
        let mut right = x + self.width - 8;
        if let Some((r, _)) = self.buttons().into_iter().find(|b| b.1 == Press::Run) {
            let r = Rect::new(r.x + x, r.y + y, r.w, r.h);
            c.blend_round(r, 5, crate::theme::ACCENT, 255);
            c.draw_text(r.x + (r.w - crate::gfx::text_width("Run")) / 2, r.y + 1, "Run", crate::gfx::Rgb(255, 255, 255));
            right = r.x - 12;
        }
        let message_x = right - crate::gfx::text_width(&self.message);
        c.draw_text(message_x.max(x + 8 + crate::gfx::text_width(&left) + 16), sy + 4, &self.message, STATUS_DIM.now());
    }

    fn draw_find(&self, c: &mut Canvas, x: i32, y: i32, focused: bool) {
        let Some(f) = &self.find else { return };
        let top = y + self.height - STATUS_HEIGHT - self.find_height();
        c.fill_rect(Rect::new(x, top, self.width, self.find_height()), GUTTER_BG.now());
        c.fill_rect(Rect::new(x, top, self.width, 1), STATUS_BG.now());
        c.draw_text(x + 10, top + 6, "Find", STATUS_DIM.now());
        if f.replacing {
            c.draw_text(x + 10, top + FIND_HEIGHT + 6, "Replace", STATUS_DIM.now());
        }
        for (r, what) in self.buttons() {
            let r = Rect::new(r.x + x, r.y + y, r.w, r.h);
            let (label, dim) = match what {
                Press::Run => continue,
                Press::FindField | Press::WithField => {
                    let with = what == Press::WithField;
                    let active = focused && f.focus && f.in_with == with;
                    let text = if with { &f.with } else { &f.text };
                    c.fill_rect(r, PAGE.now());
                    c.stroke_rect(r, if active { CURSOR.now() } else { STATUS_BG.now() });
                    // คำยาวกว่าช่อง: เห็นส่วนท้าย (ที่กำลังพิมพ์)
                    let mut from = 0;
                    while crate::gfx::text_width(&text[from..]) > r.w - 14 {
                        from = next_cluster(text, from);
                    }
                    let shown = &text[from..];
                    let wide = crate::gfx::text_width(shown);
                    if active && f.fresh && wide > 0 {
                        c.fill_rect(Rect::new(r.x + 5, r.y + 3, wide + 2, r.h - 6), SELECTION.now());
                    }
                    c.draw_text(r.x + 6, r.y + 3, shown, TEXT.now());
                    if active {
                        c.fill_rect(Rect::new(r.x + 7 + wide, r.y + 4, 2, r.h - 8), CURSOR.now());
                    }
                    continue;
                }
                Press::Previous => ("<", f.found.is_empty()),
                Press::Next => (">", f.found.is_empty()),
                Press::Replace => ("Replace", self.current_match().is_none()),
                Press::ReplaceAll => ("All", f.found.is_empty()),
                Press::CloseFind => ("x", false),
            };
            c.fill_rect(r, STATUS_BG.now());
            c.draw_text(r.x + (r.w - crate::gfx::text_width(label)) / 2, r.y + 3, label, if dim { GUTTER_TEXT.now() } else { STATUS_TEXT.now() });
        }
        let count = match (f.text.is_empty(), self.current_match()) {
            (true, _) => String::new(),
            _ if f.found.is_empty() => String::from("Not found"),
            (_, Some(i)) => alloc::format!("{} of {}", i + 1, f.found.len()),
            _ => alloc::format!("{} found", f.found.len()),
        };
        c.draw_text(x + self.width - 6 - 96 - crate::gfx::text_width(&count), top + 6, &count, STATUS_DIM.now());
    }
}
