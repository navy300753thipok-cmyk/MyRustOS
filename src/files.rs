// files.rs — แอป Files: ดูไฟล์และโฟลเดอร์ (แบบ Finder/File Explorer)
//
// แนวคิด:
// - แอปจำแค่ "อยู่โฟลเดอร์ไหน" (dir) แล้วถามระบบไฟล์ว่าข้างในมีอะไร (list_dir)
//   ไฟล์เปลี่ยนเมื่อไร (เลขรุ่นของ FS เปลี่ยน) desktop เรียก refresh() ให้ อ่านใหม่ทีเดียว ไม่ถามทุกเฟรม
// - ย้อนกลับ (Back) ใช้ Vec เป็น stack: เข้าโฟลเดอร์ใหม่ = push ที่เดิม, กด Back = pop
// - แอปไม่เปิดหน้าต่างอื่นเอง: ขอให้ desktop เปิดให้ผ่าน Action (แบบเดียวกับ Request ของ terminal)

use crate::art::Icon;
use crate::fs::{self, Entry, FS};
use crate::gfx::{text_width, Canvas, Rect, Rgb};
use crate::theme::Tone;
use crate::keyboard::Key;
use alloc::string::String;
use alloc::vec::Vec;

pub const PIXEL_WIDTH: i32 = 600;
pub const PIXEL_HEIGHT: i32 = 380;

const TOOLBAR_H: i32 = 40;
const SIDEBAR_W: i32 = 150;
const HEADER_H: i32 = 24;
const ROW_H: i32 = 22;
const STATUS_H: i32 = 24;
const PLACE_H: i32 = 24;
const DOUBLE_CLICK_TICKS: u64 = 50;

const PAGE: Tone = crate::theme::PAGE;
const BAR: Tone = crate::theme::BAR;
const SIDE: Tone = crate::theme::SIDE;
const LINE: Tone = crate::theme::LINE;
const TEXT: Tone = crate::theme::TEXT;
const DIM: Tone = crate::theme::DIM;
const SELECT: Tone = crate::theme::SELECT;
const ACCENT: Rgb = crate::theme::ACCENT;

// สิ่งที่แอปขอให้ desktop ทำ
pub enum Action {
    Open(String),  // เปิดไฟล์ (path เต็ม) ด้วยแอปที่เหมาะ
    Toast(String), // แจ้งเตือน (เช่น ลบไม่ได้)
}

pub struct Files {
    home: String,          // บ้านของผู้ใช้ (ช่องแรกใน sidebar)
    bin: String,           // ถังขยะของเขา
    problem: Option<fs::FsError>, // เปิดโฟลเดอร์นี้ไม่ได้เพราะอะไร
    pub dir: String,       // โฟลเดอร์ที่ดูอยู่ ("" = ราก)
    entries: Vec<Entry>,   // ของข้างใน (ก๊อปมาจาก FS แล้ว ไม่ต้องล็อกตอนวาด)
    drives: Vec<String>,   // แฟลชไดรฟ์ที่เสียบอยู่ (แสดงต่อจาก Home)
    places: Vec<String>,   // โฟลเดอร์ชั้นบนสุด (แสดงใน sidebar)
    selected: Option<usize>, // แถวที่ "เคอร์เซอร์" อยู่ (ใช้กับ Open/Rename/Shift+คลิก)
    chosen: Vec<String>,     // ชื่อทุกแถวที่ถูกเลือก (เลือกหลายแถวได้ด้วย Ctrl/Shift+คลิก, Ctrl+A)
    scroll: usize,         // แถวแรกที่เห็น
    back: Vec<String>,     // ประวัติไว้กด Back
    width: i32,
    height: i32,
    renaming: Option<(usize, String)>,
    rename_fresh: bool, // ชื่อเดิมถูกเลือกทั้งหมด พิมพ์ตัวแรกแทนทั้งชื่อ
    last_click: Option<(usize, u64)>,
}

impl Files {
    pub fn new(dir: &str) -> Files {
        let mut f = Files {
            home: crate::users::home(),
            bin: crate::users::trash_dir(),
            problem: None,
            dir: String::from(dir),
            entries: Vec::new(),
            drives: Vec::new(),
            places: Vec::new(),
            selected: None,
            chosen: Vec::new(),
            scroll: 0,
            back: Vec::new(),
            width: PIXEL_WIDTH,
            height: PIXEL_HEIGHT,
            renaming: None,
            rename_fresh: false,
            last_click: None,
        };
        f.refresh();
        f
    }

    // ชื่อหน้าต่าง: "docs - Files"
    pub fn title(&self) -> String {
        if self.dir == self.home {
            String::from("Files")
        } else if self.dir.is_empty() {
            String::from("Computer - Files")
        } else if self.dir == self.bin {
            String::from("Trash - Files")
        } else {
            alloc::format!("{} - Files", fs::base_name(&self.dir))
        }
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        self.width = w;
        self.height = h;
        self.clamp_scroll();
    }

    // อ่านรายการใหม่จาก FS (เรียกเมื่อไฟล์เปลี่ยน)
    pub fn refresh(&mut self) {
        let selected_name = self.selected.and_then(|i| self.entries.get(i)).map(|e| e.name.clone());
        {
            let fs = FS.lock();
            // ถังขยะยังไม่เคยถูกสร้าง (ยังไม่เคยลบอะไร) ก็ยังเปิดดูได้ = ถังว่าง
            if !fs.is_dir(&self.dir) && self.dir != self.bin {
                self.dir = self.home.clone(); // โฟลเดอร์ที่ดูอยู่ถูกลบ/ย้าย: กลับบ้าน
            }
            self.problem = fs.check(&self.dir, fs::R | fs::X).err().filter(|e| matches!(e, fs::FsError::Denied));
            // retain = เก็บเฉพาะตัวที่เงื่อนไขจริง (ซ่อนไฟล์ตั้งค่า .cfg)
            self.entries = fs.list_dir(&self.dir);
            self.entries.retain(|e| !fs::is_hidden(&e.name));
            self.drives = crate::fat::names();
            self.places = fs.list_dir(&self.home).into_iter().filter(|e| e.is_dir && !fs::is_hidden(&e.name)).map(|e| e.name).collect();
        }
        self.selected = selected_name.and_then(|n| self.entries.iter().position(|e| e.name == n));
        // ชื่อที่หายไปแล้ว (ถูกลบ/ย้าย) ไม่นับว่าเลือกอยู่
        let entries = &self.entries;
        self.chosen.retain(|n| entries.iter().any(|e| &e.name == n));
        if matches!(self.renaming, Some((i, _)) if i >= self.entries.len()) {
            self.renaming = None;
        }
        self.clamp_scroll();
    }

    fn navigate(&mut self, dir: String) {
        if dir == self.dir {
            return;
        }
        let old = core::mem::replace(&mut self.dir, dir); // replace = ใส่ค่าใหม่ ได้ค่าเก่าคืนมา
        self.back.push(old);
        self.pick(None);
        self.scroll = 0;
        self.renaming = None;
        self.refresh();
    }

    fn go_up(&mut self) {
        if !self.dir.is_empty() {
            let up = String::from(fs::parent(&self.dir));
            self.navigate(up);
        }
    }

    fn go_back(&mut self) {
        if let Some(dir) = self.back.pop() {
            self.dir = dir;
            self.pick(None);
            self.scroll = 0;
            self.renaming = None;
            self.refresh();
        }
    }

    // ---------- ตำแหน่งของส่วนต่าง ๆ (นับจากมุมซ้ายบนของแอป) ----------

    fn list_rect(&self) -> Rect {
        Rect::new(SIDEBAR_W, TOOLBAR_H + HEADER_H, self.width - SIDEBAR_W, self.height - TOOLBAR_H - HEADER_H - STATUS_H)
    }

    fn visible_rows(&self) -> usize {
        (self.list_rect().h / ROW_H).max(1) as usize
    }

    fn row_rect(&self, i: usize) -> Rect {
        let list = self.list_rect();
        Rect::new(list.x, list.y + (i as i32 - self.scroll as i32) * ROW_H, list.w, ROW_H)
    }

    fn back_button(&self) -> Rect {
        Rect::new(8, 6, 28, 28)
    }

    fn up_button(&self) -> Rect {
        Rect::new(40, 6, 28, 28)
    }

    fn new_folder_button(&self) -> Rect {
        Rect::new(self.width - 108, 6, 100, 28)
    }

    // แถวใน sidebar: 0 = Home (บ้าน), แฟลชไดรฟ์, โฟลเดอร์ในบ้าน, แล้ว Trash, แถวสุดท้าย = Computer (ราก)
    fn place_count(&self) -> usize {
        self.drives.len() + self.places.len() + 3
    }

    fn place_rect(&self, k: usize) -> Rect {
        Rect::new(4, TOOLBAR_H + 28 + k as i32 * PLACE_H, SIDEBAR_W - 8, PLACE_H)
    }

    fn place_path(&self, k: usize) -> Option<String> {
        let Some(k) = k.checked_sub(1) else { return Some(self.home.clone()) };
        if let Some(name) = self.drives.get(k) {
            return Some(fs::join(fs::MOUNT_DIR, name));
        }
        let k = k - self.drives.len();
        match self.places.get(k) {
            Some(name) => Some(fs::join(&self.home, name)),
            None if k == self.places.len() => Some(self.bin.clone()),
            None => Some(String::new()),
        }
    }

    fn path_of(&self, i: usize) -> Option<String> {
        self.entries.get(i).map(|e| fs::join(&self.dir, &e.name))
    }

    fn clamp_scroll(&mut self) {
        let max = self.entries.len().saturating_sub(self.visible_rows());
        self.scroll = self.scroll.min(max);
    }

    // เลื่อนให้แถวที่เลือกอยู่ในจอ
    fn show_selected(&mut self) {
        if let Some(i) = self.selected {
            let rows = self.visible_rows();
            if i < self.scroll {
                self.scroll = i;
            } else if i >= self.scroll + rows {
                self.scroll = i + 1 - rows;
            }
        }
    }

    // ---------- เมาส์ ----------

    pub fn click(&mut self, x: i32, y: i32, now: u64) -> Option<Action> {
        if let Some((i, _)) = self.renaming {
            if self.row_rect(i).contains(x, y) {
                return None;
            }
            if let Some(action) = self.commit_rename() {
                return Some(action);
            }
        }
        if self.back_button().contains(x, y) {
            self.go_back();
            return None;
        }
        if self.up_button().contains(x, y) {
            self.go_up();
            return None;
        }
        if self.new_folder_button().contains(x, y) {
            return self.new_folder();
        }
        if x < SIDEBAR_W {
            let k = (0..self.place_count()).find(|&k| self.place_rect(k).contains(x, y))?;
            let dir = self.place_path(k)?;
            self.navigate(dir);
            return None;
        }
        let list = self.list_rect();
        if !list.contains(x, y) {
            return None;
        }
        let i = self.scroll + ((y - list.y) / ROW_H) as usize;
        if i >= self.entries.len() {
            self.pick(None);
            self.last_click = None;
            return None;
        }
        let name = self.entries[i].name.clone();
        if crate::keyboard::ctrl_held() {
            // Ctrl+คลิก = เลือกเพิ่ม/เอาออกทีละแถว
            match self.chosen.iter().position(|n| *n == name) {
                Some(k) => {
                    self.chosen.remove(k);
                }
                None => self.chosen.push(name),
            }
            self.selected = Some(i);
            self.last_click = None;
            return None;
        }
        if let (true, Some(from)) = (crate::keyboard::shift_held(), self.selected) {
            // Shift+คลิก = เลือกทั้งช่วงจากแถวเดิมถึงแถวนี้
            let (a, b) = (from.min(i), from.max(i));
            self.chosen = self.entries[a..=b].iter().map(|e| e.name.clone()).collect();
            self.last_click = None;
            return None;
        }
        // คลิกแถวที่เลือกไว้แล้ว (ในกลุ่ม) = คงกลุ่มไว้ เผื่อจะลากทั้งกลุ่ม
        if !(self.chosen.len() > 1 && self.chosen.contains(&name)) {
            self.pick(Some(i));
        } else {
            self.selected = Some(i);
        }
        if matches!(self.last_click, Some((j, t)) if j == i && now - t <= DOUBLE_CLICK_TICKS) {
            self.last_click = None;
            return self.open(i);
        }
        self.last_click = Some((i, now));
        None
    }

    // คลิกขวา: None = ไม่ได้คลิกในรายการ, Some(Some(i)) = บนแถว i (เลือกให้ด้วย), Some(None) = ที่ว่าง
    pub fn right_click(&mut self, x: i32, y: i32) -> Option<Option<usize>> {
        let list = self.list_rect();
        if !list.contains(x, y) {
            return None;
        }
        let i = self.scroll + ((y - list.y) / ROW_H) as usize;
        if i < self.entries.len() {
            if !self.is_chosen(i) {
                self.pick(Some(i)); // คลิกขวานอกกลุ่ม = เลือกแถวนี้แถวเดียว
            }
            self.selected = Some(i);
            Some(Some(i))
        } else {
            self.pick(None);
            Some(None)
        }
    }

    pub fn wheel(&mut self, lines: i32) {
        let max = self.entries.len().saturating_sub(self.visible_rows()) as i32;
        self.scroll = (self.scroll as i32 + lines).clamp(0, max.max(0)) as usize;
    }

    // ---------- แป้นพิมพ์ ----------

    pub fn key(&mut self, key: Key) -> Option<Action> {
        if self.renaming.is_some() {
            let fresh = core::mem::replace(&mut self.rename_fresh, false);
            if fresh && matches!(key, Key::Char(c) if c != '\n') {
                if let Some((_, text)) = &mut self.renaming {
                    text.clear(); // แป้นแรก: ลบชื่อเดิมทั้งหมดก่อน
                }
                if key == Key::Char('\u{8}') {
                    return None;
                }
            }
            match key {
                Key::Char('\n') => return self.commit_rename(),
                Key::Escape => self.renaming = None,
                Key::Char('\u{8}') => {
                    if let Some((_, text)) = &mut self.renaming {
                        text.pop();
                    }
                }
                Key::Char(c) if !c.is_control() && !c.is_whitespace() && c != '/' && c != '>' => {
                    if let Some((_, text)) = &mut self.renaming {
                        if text.len() + c.len_utf8() <= fs::MAX_NAME {
                            text.push(c);
                        }
                    }
                }
                _ => {}
            }
            return None;
        }
        let n = self.entries.len();
        match key {
            Key::Down if n > 0 => {
                self.pick(Some(self.selected.map_or(0, |i| (i + 1).min(n - 1))));
                self.show_selected();
            }
            Key::Up if n > 0 => {
                self.pick(Some(self.selected.map_or(0, |i| i.saturating_sub(1))));
                self.show_selected();
            }
            Key::Ctrl('a') => {
                // เลือกทั้งหมด
                self.chosen = self.entries.iter().map(|e| e.name.clone()).collect();
                if self.selected.is_none() && n > 0 {
                    self.selected = Some(0);
                }
            }
            Key::Char('\n') => return self.selected.and_then(|i| self.open(i)),
            Key::Char('\u{8}') => self.go_up(), // Backspace = ขึ้นไปโฟลเดอร์แม่
            Key::Delete => return self.delete_selected(),
            Key::F(2) => return self.selected.and_then(|i| self.path_of(i)).and_then(|_| { self.start_rename(); None }),
            Key::F(5) => self.refresh(),
            _ => {}
        }
        None
    }

    // ---------- คำสั่ง (ใช้ทั้งจากแป้นและจากเมนูคลิกขวา) ----------

    // เปิด: โฟลเดอร์ = เข้าไปข้างใน, ไฟล์ = ให้ desktop เปิดด้วยแอปที่เหมาะ
    pub fn open(&mut self, i: usize) -> Option<Action> {
        let path = self.path_of(i)?;
        if self.entries[i].is_dir {
            self.navigate(path);
            None
        } else {
            Some(Action::Open(path))
        }
    }

    pub fn open_selected(&mut self) -> Option<Action> {
        self.selected.and_then(|i| self.open(i))
    }

    // อยู่ในถังขยะไหม (เมนูจะต่างจากโฟลเดอร์ทั่วไป)
    pub fn in_trash(&self) -> bool {
        fs::in_trash(&self.dir)
    }

    pub fn is_renaming(&self) -> bool {
        self.renaming.is_some()
    }

    pub fn entry(&self, i: usize) -> Option<&Entry> {
        self.entries.get(i)
    }

    pub fn path_at(&self, i: usize) -> Option<String> {
        self.path_of(i)
    }

    // path เต็มของแถวที่เลือก
    pub fn selected_path(&self) -> Option<String> {
        self.selected.and_then(|i| self.path_of(i))
    }

    // เลือกแถวเดียว (หรือไม่เลือกอะไร)
    fn pick(&mut self, i: Option<usize>) {
        self.selected = i;
        self.chosen = i.and_then(|i| self.entries.get(i)).map(|e| alloc::vec![e.name.clone()]).unwrap_or_default();
    }

    pub fn is_chosen(&self, i: usize) -> bool {
        self.entries.get(i).map_or(false, |e| self.chosen.contains(&e.name))
    }

    // path เต็มของทุกแถวที่เลือก (ใช้กับลบ/คัดลอก/ลากทั้งกลุ่ม)
    pub fn chosen_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self.chosen.iter().map(|n| fs::join(&self.dir, n)).collect();
        if out.is_empty() {
            out.extend(self.selected_path());
        }
        out
    }

    // แถวที่อยู่ที่จุดนี้ (ใช้เริ่มลาก) และโฟลเดอร์ที่จะรับของถ้าปล่อยที่จุดนี้
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        let list = self.list_rect();
        if !list.contains(x, y) {
            return None;
        }
        let i = self.scroll + ((y - list.y) / ROW_H) as usize;
        if i < self.entries.len() { Some(i) } else { None }
    }

    pub fn drop_dir_at(&self, x: i32, y: i32) -> Option<String> {
        if x < SIDEBAR_W {
            let k = (0..self.place_count()).find(|&k| self.place_rect(k).contains(x, y))?;
            return self.place_path(k);
        }
        if y < TOOLBAR_H {
            return None;
        }
        match self.row_at(x, y) {
            Some(i) if self.entries[i].is_dir => self.path_of(i), // ปล่อยบนแถวโฟลเดอร์ = ใส่โฟลเดอร์นั้น
            _ => Some(self.dir.clone()),                         // ที่อื่น = โฟลเดอร์ที่เปิดอยู่
        }
    }

    // ลบ = ย้ายลงถังขยะ (ในถังแล้ว = ลบถาวร)
    pub fn delete_selected(&mut self) -> Option<Action> {
        let paths = self.chosen_paths();
        if paths.is_empty() {
            return None;
        }
        let forever = self.in_trash();
        let mut done = 0;
        let mut error = None;
        // บนดิสก์ USB (/mnt) ไม่มีถังขยะ: ลบจริงเลย (แบบ Windows/Mac กับแฟลชไดรฟ์)
        let on_disk = paths.iter().any(|p| fs::is_mounted(p));
        let forever = forever || on_disk;
        if on_disk {
            for path in &paths {
                match fs::remove_tree_any(path) {
                    Ok(_) => done += 1,
                    Err(e) => error = Some(alloc::format!("Can't delete {}: {}", fs::base_name(path), e)),
                }
            }
        } else {
            let mut fs = FS.lock();
            for path in &paths {
                let result = if forever { fs.remove_tree(path) } else { fs.trash(path, &self.bin).map(|_| ()) };
                match result {
                    Ok(()) => done += 1,
                    Err(e) => error = Some(alloc::format!("Can't delete {}: {}", fs::base_name(path), e)),
                }
            }
        }
        let what = if done == 1 { String::from(fs::base_name(&paths[0])) } else { items_text(done) };
        let message = error.unwrap_or_else(|| {
            if forever { alloc::format!("Deleted {} forever", what) } else { alloc::format!("Moved {} to the Trash", what) }
        });
        self.pick(None);
        self.refresh();
        Some(Action::Toast(message))
    }

    // กู้คืนของในถังกลับที่เดิม
    pub fn restore_selected(&mut self) -> Option<Action> {
        let paths = self.chosen_paths();
        let mut last = Err(fs::FsError::NotFound);
        for path in &paths {
            last = FS.lock().restore(fs::base_name(path), &self.bin);
        }
        self.pick(None);
        self.refresh();
        Some(Action::Toast(match last {
            Ok(dest) if paths.len() == 1 => alloc::format!("Restored to /{}", dest),
            Ok(_) => alloc::format!("Restored {}", items_text(paths.len())),
            Err(e) => alloc::format!("Can't restore: {}", e),
        }))
    }

    pub fn empty_trash(&mut self) -> Option<Action> {
        FS.lock().empty_trash(&self.bin);
        self.refresh();
        Some(Action::Toast(String::from("Trash emptied")))
    }

    pub fn properties(&self) -> Option<Action> {
        let e = self.entries.get(self.selected?)?;
        Some(Action::Toast(describe(e, e.size)))
    }

    pub fn new_folder(&mut self) -> Option<Action> {
        self.create(true)
    }

    pub fn new_file(&mut self) -> Option<Action> {
        self.create(false)
    }

    // สร้างโฟลเดอร์/ไฟล์ชื่อที่ยังว่าง แล้วให้พิมพ์ชื่อทันที
    fn create(&mut self, folder: bool) -> Option<Action> {
        let (base, ext) = if folder { ("folder", "") } else { ("new", ".txt") };
        let result = {
            let fs = FS.lock();
            // (1..) = นับ 1, 2, 3 ... ไม่รู้จบ เอาเลขแรกที่ชื่อยังไม่มีใครใช้
            let name = (1..)
                .map(|n| if n == 1 { alloc::format!("{}{}", base, ext) } else { alloc::format!("{}{}{}", base, n, ext) })
                .find(|n| !fs.exists(&fs::join(&self.dir, n)))
                .unwrap_or_default();
            (name, fs::is_mounted(&self.dir))
        };
        let (name, on_disk) = result;
        let path = fs::join(&self.dir, &name);
        let result = if on_disk {
            if folder { fs::mkdir_any(&path) } else { fs::write_any(&path, &[]) }
        } else {
            let mut fs = FS.lock();
            if folder { fs.mkdir(&path) } else { fs.create(&path).map(|_| ()) }
        }
        .map(|_| name);
        match result {
            Ok(name) => {
                self.refresh();
                let i = self.entries.iter().position(|e| e.name == name);
                self.pick(i);
                self.show_selected();
                self.start_rename();
                None
            }
            Err(e) => Some(Action::Toast(alloc::format!("Can't create: {}", e))),
        }
    }

    pub fn start_rename(&mut self) {
        if let Some(i) = self.selected {
            self.renaming = Some((i, self.entries[i].name.clone()));
            self.rename_fresh = true;
        }
    }

    fn commit_rename(&mut self) -> Option<Action> {
        let (i, text) = self.renaming.take()?;
        let old = self.path_of(i)?;
        if text.is_empty() || text == self.entries[i].name {
            return None;
        }
        let new = fs::join(&self.dir, &text);
        let result = fs::rename_any(&old, &new);
        match result {
            Ok(()) => {
                self.refresh();
                let i = self.entries.iter().position(|e| e.name == text);
                self.pick(i);
                None
            }
            Err(e) => Some(Action::Toast(alloc::format!("Can't rename: {}", e))),
        }
    }

    // ---------- วาด ----------

    pub fn draw(&self, c: &mut Canvas, area: Rect) {
        let (ox, oy) = (area.x, area.y);
        // r(...) = แปลงกรอบที่นับจากมุมแอป เป็นตำแหน่งบนจอ
        let r = |rect: Rect| Rect::new(rect.x + ox, rect.y + oy, rect.w, rect.h);
        c.fill_rect(area, PAGE.now());

        // แถบเครื่องมือ: < ^ path ... + Folder
        c.fill_rect(Rect::new(ox, oy, area.w, TOOLBAR_H), BAR.now());
        c.fill_rect(Rect::new(ox, oy + TOOLBAR_H - 1, area.w, 1), LINE.now());
        for (b, label, enabled) in [
            (self.back_button(), "<", !self.back.is_empty()),
            (self.up_button(), "^", !self.dir.is_empty()),
        ] {
            let b = r(b);
            c.blend_round(b, 5, if enabled { crate::theme::BUTTON.now() } else { BAR.now() }, 255);
            c.draw_text(b.x + 10, b.y + 6, label, if enabled { TEXT.now() } else { crate::theme::FAINT.now() });
        }
        let nf = r(self.new_folder_button());
        c.blend_round(nf, 5, crate::theme::BUTTON.now(), 255);
        c.draw_text(nf.x + (nf.w - crate::gfx::text_width("+ Folder")) / 2, nf.y + 6, "+ Folder", TEXT.now());
        // path แบบ breadcrumb: / docs / work
        let inside_home = self.dir.strip_prefix(self.home.as_str()).filter(|rest| !self.home.is_empty() && (rest.is_empty() || rest.starts_with('/')));
        let mut crumbs = String::from(if inside_home.is_some() { "Home" } else { "Computer" });
        for part in inside_home.unwrap_or(&self.dir).split('/').filter(|p| !p.is_empty()) {
            crumbs.push_str(" / ");
            crumbs.push_str(if part == fs::TRASH { "Trash" } else { part });
        }
        let room = nf.x - (ox + 80) - 8;
        c.draw_text(ox + 80, oy + 12, &crate::desktop::fit_text(&crumbs, room), TEXT.now());

        // sidebar
        c.fill_rect(Rect::new(ox, oy + TOOLBAR_H, SIDEBAR_W, area.h - TOOLBAR_H), SIDE.now());
        c.fill_rect(Rect::new(ox + SIDEBAR_W - 1, oy + TOOLBAR_H, 1, area.h - TOOLBAR_H), LINE.now());
        c.draw_text(ox + 12, oy + TOOLBAR_H + 8, "Places", DIM.now());
        let drives = self.drives.len();
        let trash_row = drives + self.places.len() + 1;
        for k in 0..self.place_count() {
            let row = r(self.place_rect(k));
            if row.bottom() > area.bottom() - STATUS_H {
                break;
            }
            let Some(path) = self.place_path(k) else { continue };
            // โฟลเดอร์ที่อยู่ (หรืออยู่ข้างใน) = ไฮไลต์
            let here = if path.is_empty() || k == 0 { self.dir == path } else { self.dir == path || self.dir.starts_with(&alloc::format!("{}/", path)) };
            if here {
                c.blend_round(Rect::new(row.x + 4, row.y, row.w - 8, row.h), 5, crate::theme::CARD_HOVER.now(), 255);
            }
            if k == trash_row {
                draw_trash(c, row.x + 10, row.y + 3);
            } else if (1..=drives).contains(&k) {
                // แท่ง USB: ตัวแท่งกับหัวเสียบ
                c.blend_round(Rect::new(row.x + 8, row.y + 8, 11, 9), 2, crate::theme::ACCENT, 255);
                c.fill_rect(Rect::new(row.x + 19, row.y + 10, 5, 5), DIM.now());
            } else {
                draw_folder(c, row.x + 8, row.y + 5, 16, k == 0);
            }
            let label = match k {
                0 => String::from("Home"),
                _ if k == trash_row => String::from("Trash"),
                _ if k == trash_row + 1 => String::from("Computer"),
                _ => crate::desktop::fit_text(fs::base_name(&path), row.w - 40),
            };
            c.draw_text(row.x + 32, row.y + 4, &label, TEXT.now());
        }

        // หัวตาราง
        let list = r(self.list_rect());
        let header = Rect::new(list.x, list.y - HEADER_H, list.w, HEADER_H);
        c.draw_text(header.x + 34, header.y + 4, "Name", DIM.now());
        c.draw_text(header.right() - 104, header.y + 4, "Size", DIM.now());
        // วันที่แก้ล่าสุด แสดงเมื่อหน้าต่างกว้างพอ
        let dates = header.w > 420;
        let name_room = if dates { 270 } else { 150 };
        if dates {
            c.draw_text(header.right() - 224, header.y + 4, "Modified", DIM.now());
        }
        c.fill_rect(Rect::new(header.x, header.bottom() - 1, header.w, 1), LINE.now());

        // รายการ
        let rows = self.visible_rows();
        // บนดิสก์ FAT ไม่รู้จำนวนของในโฟลเดอร์ (ต้องอ่านดิสก์ทุกโฟลเดอร์) แสดงแค่ว่าเป็นโฟลเดอร์
        let on_disk = fs::is_mounted(&self.dir);
        for i in self.scroll..(self.scroll + rows).min(self.entries.len()) {
            let e = &self.entries[i];
            let row = r(self.row_rect(i));
            if self.is_chosen(i) {
                c.fill_rect(row, SELECT.now());
            }
            if e.is_dir {
                draw_folder(c, row.x + 10, row.y + 5, 16, false);
            } else {
                draw_small_file(c, row.x + 10, row.y + 3, &e.name);
            }
            let size = if e.is_dir && on_disk { String::from("Folder") } else if e.is_dir { items_text(e.size) } else { size_text(e.size) };
            c.draw_text(row.right() - 104, row.y + 3, &size, DIM.now());
            if dates && e.mtime != 0 {
                c.draw_text(row.right() - 224, row.y + 3, &when(e.mtime), DIM.now());
            }
            match &self.renaming {
                Some((j, text)) if *j == i => {
                    let b = Rect::new(row.x + 30, row.y + 1, (row.w - name_room).max(80), ROW_H - 2);
                    c.fill_rect(b, crate::theme::FIELD.now());
                    c.stroke_rect(b, ACCENT);
                    if self.rename_fresh {
                        c.fill_rect(Rect::new(b.x + 3, b.y + 2, text_width(text) + 2, 16), ACCENT);
                        c.draw_text(b.x + 4, b.y + 2, text, TEXT.now());
                    } else {
                        c.draw_text(b.x + 4, b.y + 2, text, TEXT.now());
                        c.fill_rect(Rect::new(b.x + 4 + text_width(text), b.y + 2, 1, 16), TEXT.now());
                    }
                }
                _ => {
                    let name = crate::desktop::fit_text(&shown_name(e), row.w - name_room);
                    c.draw_text(row.x + 34, row.y + 3, &name, TEXT.now());
                }
            }
        }
        if self.entries.is_empty() {
            let msg = if self.problem.is_some() { "You don't have permission to open this folder" } else if self.in_trash() { "The Trash is empty" } else { "This folder is empty" };
            c.draw_text(list.x + (list.w - text_width(msg)) / 2, list.y + 40, msg, DIM.now());
        }
        // แถบเลื่อนบาง ๆ เมื่อรายการยาวกว่าหน้าต่าง
        if self.entries.len() > rows {
            let total = self.entries.len() as i32;
            let h = (list.h * rows as i32 / total).max(16);
            let y = list.y + (list.h - h) * self.scroll as i32 / (total - rows as i32).max(1);
            c.fill_rect(Rect::new(list.right() - 5, y, 3, h), crate::theme::FAINT.now());
        }

        // แถบสถานะล่าง
        let status = Rect::new(ox + SIDEBAR_W, area.bottom() - STATUS_H, area.w - SIDEBAR_W, STATUS_H);
        c.fill_rect(Rect::new(status.x, status.y, status.w, 1), LINE.now());
        let place = if fs::on_disk() { "saved on disk" } else { "RAM only" };
        let text = if self.chosen.len() > 1 {
            alloc::format!("{} of {} selected  -  {}", self.chosen.len(), self.entries.len(), place)
        } else {
            alloc::format!("{}  -  {}", items_text(self.entries.len()), place)
        };
        c.draw_text(status.x + 10, status.y + 4, &text, DIM.now());
    }
}

// "1 item" / "3 items" (ภาษาอังกฤษมีเอกพจน์/พหูพจน์)
pub fn items_text(n: usize) -> String {
    if n == 1 { String::from("1 item") } else { alloc::format!("{} items", n) }
}

// บรรทัดเดียวบอกทุกอย่างของไฟล์: ชื่อ ขนาด สิทธิ์ เจ้าของ (ใช้ตอนเลือก Properties)
pub fn describe(e: &Entry, inside: usize) -> String {
    let size = if e.is_dir { items_text(inside) } else { size_text(e.size) };
    let kind = if e.link.is_some() { "l" } else if e.is_dir { "d" } else { "-" };
    alloc::format!("{} - {}  {}{}  {}  {}", shown_name(e), size, kind, e.meta.text(), crate::users::name_of(e.meta.uid), when(e.mtime))
}

// ทางลัด (symlink) บอกด้วยว่าชี้ไปไหน
fn shown_name(e: &Entry) -> String {
    match &e.link {
        Some(target) => alloc::format!("{} -> {}", e.name, target),
        None => e.name.clone(),
    }
}

// "22 Dec 14:05" (ปีอื่นบอกปีแทนเวลา)
fn when(seconds: u32) -> String {
    if seconds == 0 {
        return String::new();
    }
    let (t, now) = (crate::rtc::from_unix(seconds as u64), crate::rtc::from_unix(crate::tls::unix_now()));
    if t.year == now.year { alloc::format!("{} {} {:02}:{:02}", t.day, t.month_name(), t.hour, t.minute) } else { alloc::format!("{} {} {}", t.day, t.month_name(), t.year) }
}

// ขนาดไฟล์อ่านง่าย: 512 B, 4.2 KB, 1.3 MB
pub fn size_text(n: usize) -> String {
    if n < 1024 {
        alloc::format!("{} B", n)
    } else if n < 1024 * 1024 {
        let t = n * 10 / 1024; // ทศนิยม 1 ตำแหน่งด้วยเลขจำนวนเต็ม (ไม่ต้องใช้ float)
        alloc::format!("{}.{} KB", t / 10, t % 10)
    } else if n < 1024 * 1024 * 1024 {
        let t = n * 10 / (1024 * 1024);
        alloc::format!("{}.{} MB", t / 10, t % 10)
    } else {
        let t = n / (1024 * 1024) * 10 / 1024;
        alloc::format!("{}.{} GB", t / 10, t % 10)
    }
}

// ไอคอนโฟลเดอร์กว้างราว w จุด home = แฟ้มสีฟ้าของบ้าน
pub fn draw_folder(c: &mut Canvas, x: i32, y: i32, w: i32, home: bool) {
    let icon = if home { Icon::Files } else { Icon::Folder };
    if w >= 40 { icon.draw(c, x - 2, y - 6, 44) } else { icon.draw(c, x - 1, y - 4, 18) }
}

fn draw_small_file(c: &mut Canvas, x: i32, y: i32, name: &str) {
    let icon = crate::desktop::file_icon(name);
    if crate::theme::light() && matches!(icon, Icon::File | Icon::Page) {
        // กระดาษสีขาวบนพื้นสว่างมองไม่เห็นขอบ: รองด้วยแผ่นเทาที่ใหญ่กว่านิดเดียว
        c.blend_round(Rect::new(x + 1, y, 14, 17), 3, Rgb(150, 154, 166), 255);
    }
    icon.draw(c, x - 1, y - 1, 18);
}

pub fn draw_trash(c: &mut Canvas, x: i32, y: i32) {
    Icon::Trash.draw(c, x - 3, y - 1, 18);
}
