// fs.rs — ระบบไฟล์ใน RAM แบบง่ายที่สุด (ไฟล์หายเมื่อปิดเครื่อง)
//
// แนวคิด OS:
// - ระบบไฟล์ = วิธีจัดเก็บ "ชื่อ → ข้อมูล" ของ OS แบบ Unix ทุกอย่างเริ่มจากตรงนี้ (ls, cat, echo > file)
// - โฟลเดอร์: ไฟล์ทุกไฟล์เก็บด้วย "path เต็ม" เช่น "docs/notes.txt" (ไม่มี / นำหน้า, "" = โฟลเดอร์ราก)
//   และจดรายชื่อโฟลเดอร์ไว้แยก (โฟลเดอร์ว่างจะได้ยังอยู่) ระบบไฟล์จริง (ext4, NTFS) ใช้ต้นไม้ของ inode
//   แต่แบบนี้ง่ายกว่าและพอสำหรับไฟล์ไม่กี่พันไฟล์
// - ตอนบันทึกลงดิสก์ โฟลเดอร์เป็นรายการที่ชื่อลงท้ายด้วย / (ข้อมูลว่าง) ดิสก์รุ่นเก่าที่ไม่มีโฟลเดอร์จึงอ่านได้เหมือนเดิม
// - ตอนนี้มี heap แล้ว: จำนวนไฟล์และขนาดไฟล์ไม่ตายตัว ใช้ได้จน RAM หมด
//   (ชื่อยังจำกัด 24 ตัว เพื่อให้ตารางในแอป Files กับ ls -l ไม่ล้น)
// - ไฟล์ทำงานใน RAM เหมือนเดิม (เร็ว) แต่ถ้ามีดิสก์ ทุกครั้งที่ไฟล์เปลี่ยนจะจด dirty ไว้
//   แล้ว main loop เรียก sync() บันทึกทั้งหมดลงดิสก์ (ดู storage.rs)

use crate::spin::SpinLock;
// alloc = ส่วนของไลบรารี Rust ที่ต้องใช้ heap (ไม่อยู่ใน core) ใช้ได้เพราะเรามี #[global_allocator] แล้ว
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

pub const MAX_NAME: usize = 24; // ชื่อแต่ละท่อน (ไฟล์หรือโฟลเดอร์)
pub const MAX_PATH: usize = 200; // path เต็ม (บนดิสก์เก็บความยาวชื่อใน 1 ไบต์ ต้องไม่เกิน 255)

struct File {
    name: String,  // ข้อความที่ยาวได้ไม่จำกัด (เก็บบน heap)
    data: Vec<u8>, // array ที่โตได้เรื่อย ๆ (เก็บบน heap)
}

// สิ่งที่ผิดพลาดได้ (enum ไม่มีข้อมูลข้างใน ใช้เป็น "รหัส error")
#[derive(Clone, Copy, Debug)]
pub enum FsError {
    NotFound,
    InvalidName,
    Exists,   // ชื่อนี้มีอยู่แล้ว
    NoFolder, // โฟลเดอร์ที่จะใส่ไม่มี
    IsFolder, // เป็นโฟลเดอร์ ใช้แบบไฟล์ไม่ได้
    NotEmpty, // ลบโฟลเดอร์ที่ยังมีของข้างใน
    ReadOnly, // ดิสก์/ไฟล์อ่านอย่างเดียว
    DiskFull,
    DiskIo,   // อ่าน/เขียนดิสก์ไม่สำเร็จ
    Damaged,  // โครงสร้างบนดิสก์เพี้ยน
    TooBig,
    Stopped,  // ผู้ใช้สั่งหยุดกลางคัน
    CrossDisk, // ย้ายข้ามดิสก์ด้วยการเปลี่ยนชื่อไม่ได้
}

// Display = วิธีแสดงผลด้วย {} ใน format เช่น writeln!(t, "error: {}", e)
impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let text = match self {
            FsError::NotFound => "No such file",
            FsError::InvalidName => "Invalid name (1-24 chars, no spaces, / or >)",
            FsError::Exists => "That name is already used",
            FsError::NoFolder => "No such folder",
            FsError::IsFolder => "Is a folder",
            FsError::NotEmpty => "Folder is not empty",
            FsError::ReadOnly => "Read-only (use: mount -w NAME)",
            FsError::DiskFull => "Disk is full",
            FsError::DiskIo => "Disk read/write failed",
            FsError::Damaged => "File system on the disk looks damaged",
            FsError::TooBig => "File is too big",
            FsError::Stopped => "Stopped",
            FsError::CrossDisk => "Can't rename across disks (copy it instead)",
        };
        f.write_str(text)
    }
}

pub struct RamFs {
    files: Vec<File>,
    dirs: Vec<String>, // path เต็มของทุกโฟลเดอร์ (ไม่รวมราก)
    dirty: bool, // มีการเปลี่ยนแปลงที่ยังไม่ได้บันทึกลงดิสก์
    // เลขรุ่น: เพิ่มทุกครั้งที่ไฟล์เปลี่ยน (desktop ดูเลขนี้ว่าต้องวาดไอคอนใหม่ไหม ไม่ต้องเทียบรายชื่อทุกรอบ)
    version: u64,
}

// Vec::new() ไม่ได้ขอหน่วยความจำทันที (ขอตอนใส่ของชิ้นแรก) จึงใช้สร้าง static ได้ก่อนเปิด heap
pub static FS: SpinLock<RamFs> = SpinLock::new(RamFs { files: Vec::new(), dirs: Vec::new(), dirty: false, version: 0 });

// บันทึกลงดิสก์ถ้ามีอะไรเปลี่ยน (main loop เรียกทุกรอบ ถ้าไม่มีอะไรเปลี่ยนก็จบทันที)
pub fn sync() {
    let data = {
        let mut fs = FS.lock();
        if !fs.dirty {
            return;
        }
        fs.dirty = false;
        fs.to_bytes()
    }; // ปลดล็อก FS ก่อนเขียนดิสก์ (เขียนดิสก์ช้า ไม่ควรถือล็อกนาน)
    match crate::storage::save(&data) {
        Ok(()) => serial_println!("disk: saved {} bytes", data.len()),
        Err(crate::ata::DiskError::NoDisk) => {} // ไม่มีดิสก์: อยู่ใน RAM อย่างเดียว
        Err(e) => serial_println!("disk: save failed: {}", e.message()),
    }
}

// มีดิสก์ให้บันทึกไหม (ใช้บอกผู้ใช้ในแอป Files)
pub fn on_disk() -> bool {
    crate::storage::info().is_some()
}

// ---------- path ----------

// โฟลเดอร์แม่: "docs/a.txt" → "docs", "a.txt" → "" (ราก)
pub fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

// ชื่อท่อนสุดท้าย: "docs/a.txt" → "a.txt"
pub fn base_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

// ต่อชื่อเข้ากับโฟลเดอร์
pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { String::from(name) } else { alloc::format!("{}/{}", dir, name) }
}

// แปลงสิ่งที่ผู้ใช้พิมพ์เป็น path เต็ม: "/" นำหน้า = เริ่มจากราก ไม่งั้นเริ่มจาก cwd
// "." = ที่เดิม, ".." = ขึ้นไปหนึ่งชั้น (ที่รากแล้วก็อยู่ที่ราก แบบ Unix)
pub fn resolve(cwd: &str, input: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !input.starts_with('/') {
        parts.extend(cwd.split('/').filter(|p| !p.is_empty()));
    }
    for part in input.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

// ซ่อนจาก desktop/แอป Files/ls: ไฟล์ตั้งค่า (.cfg) และชื่อที่ขึ้นต้นด้วยจุด (แบบ Unix เช่น .trash)
pub fn is_hidden(name: &str) -> bool {
    name.ends_with(".cfg") || name.starts_with('.')
}

// ถังขยะ: โฟลเดอร์ซ่อน ".trash" ที่ราก ของที่ลบถูกย้ายมาไว้ที่นี่ (กู้คืนได้)
// ที่มาเดิมจดไว้ในไฟล์ ".trash/.origins" บรรทัดละ "ชื่อในถัง<Tab>path เดิม"
pub const TRASH: &str = ".trash";
const ORIGINS: &str = ".trash/.origins";

pub fn in_trash(path: &str) -> bool {
    path == TRASH || path.starts_with(".trash/")
}

// ชื่อ "a.txt" → "a-2.txt" (ส่วนขยายอยู่ท้ายเหมือนเดิม) ตัดให้ไม่เกิน MAX_NAME
fn numbered(name: &str, n: usize) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let tail = alloc::format!("-{}{}", n, ext);
    let mut stem = String::from(stem);
    while stem.len() + tail.len() > MAX_NAME && !stem.is_empty() {
        stem.pop(); // pop ตัดทีละตัวอักษร (ไม่ตัดกลางตัวไทย)
    }
    alloc::format!("{}{}", stem, tail)
}

// หนึ่งรายการในโฟลเดอร์ (ใช้แสดงผล)
#[derive(Clone)]
pub struct Entry {
    pub name: String, // ชื่อท่อนสุดท้าย
    pub is_dir: bool,
    pub size: usize, // ไฟล์ = ขนาด, โฟลเดอร์ = จำนวนของข้างใน
}

impl RamFs {
    // แปลงไฟล์ทั้งหมดเป็นไบต์ก้อนเดียว: [จำนวนไฟล์ 4 ไบต์] แล้วต่อด้วยแต่ละไฟล์
    // [ความยาวชื่อ 1 ไบต์][ชื่อ][ความยาวข้อมูล 4 ไบต์][ข้อมูล]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&((self.files.len() + self.dirs.len()) as u32).to_le_bytes());
        // โฟลเดอร์ก่อน (ชื่อลงท้าย / ไม่มีข้อมูล) ตอนอ่านกลับจะได้สร้างโฟลเดอร์แม่ก่อนไฟล์ข้างใน
        for d in &self.dirs {
            out.push(d.len() as u8 + 1);
            out.extend_from_slice(d.as_bytes());
            out.push(b'/');
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        for f in &self.files {
            out.push(f.name.len() as u8);
            out.extend_from_slice(f.name.as_bytes());
            out.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&f.data);
        }
        out
    }

    // อ่านไบต์ก้อนนั้นกลับเป็นไฟล์ คืน false ถ้ารูปแบบไม่ถูกต้อง (ไม่แตะไฟล์เดิม)
    pub fn load_bytes(&mut self, bytes: &[u8]) -> bool {
        // closure ที่อ่านทีละท่อน: เลื่อนตำแหน่ง pos ไปเรื่อย ๆ ถ้าข้อมูลไม่พอคืน None
        let mut pos = 0;
        let mut take = |n: usize| -> Option<&[u8]> {
            let part = bytes.get(pos..pos + n)?;
            pos += n;
            Some(part)
        };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        // บล็อกที่คืน Option: ใช้ ? ข้างในได้ (ถ้าข้อมูลขาดตรงไหน ทั้งบล็อกได้ None)
        let parsed = (|| -> Option<()> {
            let count = u32::from_le_bytes(take(4)?.try_into().ok()?);
            for _ in 0..count {
                let name_len = take(1)?[0] as usize;
                let name = core::str::from_utf8(take(name_len)?).ok()?;
                let size = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
                let data = take(size)?;
                // strip_suffix = ตัดท้ายถ้าลงท้ายด้วยสิ่งนี้ ได้ Some(ส่วนที่เหลือ) ไม่งั้น None
                match name.strip_suffix('/') {
                    Some(dir) => dirs.push(String::from(dir)),
                    None => files.push(File { name: String::from(name), data: Vec::from(data) }),
                }
            }
            Some(())
        })();
        if parsed.is_none() {
            return false;
        }
        self.files = files;
        self.dirs = dirs;
        self.dirty = false;
        self.version += 1;
        true
    }

    // ใส่ไฟล์ตัวอย่าง (ใช้ตอนไม่มีดิสก์ หรือดิสก์ใหม่) ต้องเรียกหลังเปิด heap แล้ว
    pub fn seed(&mut self) {
        let _ = self.mkdir("docs");
        let _ = self.write("docs/folders.txt", b"Folders work like on Unix:\n  cd docs, cd .., mkdir NAME, mv FILE FOLDER\n", false);
        let _ = self.write(
            "readme.txt",
            b"Welcome to My Rust OS!\n\
              Files are saved on the disk (disk.img), so they stay after a restart.\n\
              Try: ls -l, cat todo.txt, echo hello > note.txt, edit note.txt, df\n",
            false,
        );
        let _ = self.write(
            "todo.txt",
            b"Ideas for this OS:\n- user programs in their own memory space\n- folders\n\
              - networking\n- sound\n",
            false,
        );
    }

    // ชื่อที่ใช้ได้: 1-24 ตัว ห้ามมีช่องว่าง / หรือ >
    fn check_name(name: &str) -> Result<(), FsError> {
        let bad = name.is_empty()
            || name == "."
            || name == ".."
            || name.len() > MAX_NAME
            || name.chars().any(|c| c == '/' || c == '>' || c.is_whitespace() || c.is_control());
        if bad { Err(FsError::InvalidName) } else { Ok(()) }
    }

    // path ใช้ได้ไหม: ทุกท่อนผ่านกติกาชื่อ, ไม่ยาวเกิน, และโฟลเดอร์แม่ต้องมีอยู่
    fn check_path(&self, path: &str) -> Result<(), FsError> {
        if path.is_empty() || path.len() > MAX_PATH {
            return Err(FsError::InvalidName);
        }
        for part in path.split('/') {
            Self::check_name(part)?;
        }
        if !self.is_dir(parent(path)) {
            return Err(FsError::NoFolder);
        }
        Ok(())
    }

    pub fn is_dir(&self, path: &str) -> bool {
        match mounted(path) {
            Some(Mount::List) => return true,
            Some(Mount::In(v, inner)) => return crate::fat::with(v, |vol| Ok(vol.is_dir(&inner))).unwrap_or(false),
            None => {}
        }
        path.is_empty() || self.dirs.iter().any(|d| d == path)
    }

    // บอก desktop/Files ว่ามีอะไรเปลี่ยน (เช่นเขียนไฟล์ลง USB) โดยไม่ต้องบันทึก RAM FS ลงดิสก์
    pub fn touch(&mut self) {
        self.version += 1;
    }

    // หาลำดับของไฟล์ชื่อนี้
    // .position() = ไล่หาตัวแรกที่เงื่อนไขเป็นจริง แล้วคืนลำดับของมัน
    fn find(&self, name: &str) -> Option<usize> {
        self.files.iter().position(|f| f.name == name)
    }

    // สร้างไฟล์ว่าง (ถ้ามีอยู่แล้วไม่ทำอะไร) คืนลำดับ
    // Result<T, E> = สำเร็จได้ Ok(ค่า) หรือผิดพลาดได้ Err(error)
    pub fn create(&mut self, name: &str) -> Result<usize, FsError> {
        if let Some(i) = self.find(name) {
            return Ok(i);
        }
        if self.is_dir(name) {
            return Err(FsError::IsFolder);
        }
        self.check_path(name)?; // ? = ถ้าเป็น Err ให้คืน Err นั้นออกจากฟังก์ชันทันที
        // String::from = ก๊อปข้อความ &str (ที่ยืมมา) ไปเป็น String ของเราเองบน heap
        self.files.push(File { name: String::from(name), data: Vec::new() });
        self.changed();
        Ok(self.files.len() - 1)
    }

    // เขียนข้อมูลลงไฟล์ (สร้างให้ถ้ายังไม่มี) append = true ต่อท้าย, false เขียนทับ
    pub fn write(&mut self, name: &str, data: &[u8], append: bool) -> Result<(), FsError> {
        let i = self.create(name)?;
        let file = &mut self.files[i];
        if !append {
            file.data.clear();
        }
        // extend_from_slice = ต่อท้ายด้วยข้อมูลชุดนี้ ถ้าที่ไม่พอ Vec จะขอที่ใหม่จาก heap ให้เอง
        file.data.extend_from_slice(data);
        self.changed();
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<&[u8], FsError> {
        if self.is_dir(name) {
            return Err(FsError::IsFolder);
        }
        let i = self.find(name).ok_or(FsError::NotFound)?;
        Ok(&self.files[i].data)
    }

    pub fn remove(&mut self, name: &str) -> Result<(), FsError> {
        if self.is_dir(name) {
            return Err(FsError::IsFolder);
        }
        let i = self.find(name).ok_or(FsError::NotFound)?;
        // remove = เอาออกจาก Vec (ตัวข้างหลังเลื่อนขึ้นมา) แล้ว File ที่ออกมาถูก drop
        // = ชื่อและข้อมูลของมันคืนให้ heap อัตโนมัติ ไม่ต้องสั่ง free เอง
        self.files.remove(i);
        self.changed();
        Ok(())
    }

    // ชื่อที่ยังว่างในโฟลเดอร์นี้: ชื่อเดิม ถ้ามีแล้วเป็น name-2, name-3 ... คืน path เต็ม
    pub fn free_name(&self, dir: &str, name: &str) -> String {
        let first = join(dir, name);
        if !self.exists(&first) {
            return first;
        }
        (2..).map(|n| join(dir, &numbered(name, n))).find(|p| !self.exists(p)).unwrap_or(first)
    }

    // ลบทั้งก้อน (แบบ rm -r): ไฟล์ = ลบ, โฟลเดอร์ = ลบทุกอย่างข้างในด้วย
    pub fn remove_tree(&mut self, path: &str) -> Result<(), FsError> {
        if !self.is_dir(path) || path.is_empty() {
            return self.remove(path);
        }
        let prefix = alloc::format!("{}/", path);
        // retain = เก็บเฉพาะตัวที่ไม่ได้อยู่ใต้โฟลเดอร์นี้
        self.files.retain(|f| !f.name.starts_with(prefix.as_str()));
        self.dirs.retain(|d| d != path && !d.starts_with(prefix.as_str()));
        self.changed();
        Ok(())
    }

    // คัดลอก (ไฟล์ หรือโฟลเดอร์ทั้งก้อน) ไปเป็นชื่อใหม่ ปลายทางต้องยังไม่มี
    pub fn copy(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        if self.exists(to) {
            return Err(FsError::Exists);
        }
        if let Some(i) = self.find(from) {
            self.check_path(to)?;
            let data = self.files[i].data.clone(); // clone = ก๊อปข้อมูลทั้งก้อนเป็นของใหม่
            self.files.push(File { name: String::from(to), data });
            self.changed();
            return Ok(());
        }
        if !self.is_dir(from) || from.is_empty() {
            return Err(FsError::NotFound);
        }
        let prefix = alloc::format!("{}/", from);
        if to.starts_with(prefix.as_str()) {
            return Err(FsError::InvalidName); // ก๊อปโฟลเดอร์ลงในตัวเองไม่ได้ (จะวนไม่จบ)
        }
        self.mkdir(to)?;
        // โฟลเดอร์ย่อย: เรียงตามความยาว แม่ (สั้นกว่า) ถูกสร้างก่อนลูกเสมอ
        let mut dirs: Vec<String> = self.dirs.iter().filter(|d| d.starts_with(prefix.as_str())).cloned().collect();
        dirs.sort_by_key(|d| d.len());
        for d in dirs {
            let new = alloc::format!("{}/{}", to, &d[prefix.len()..]);
            self.mkdir(&new)?;
        }
        let files: Vec<(String, Vec<u8>)> = self
            .files
            .iter()
            .filter(|f| f.name.starts_with(prefix.as_str()))
            .map(|f| (alloc::format!("{}/{}", to, &f.name[prefix.len()..]), f.data.clone()))
            .collect();
        for (name, data) in files {
            if name.len() > MAX_PATH {
                return Err(FsError::InvalidName);
            }
            self.files.push(File { name, data });
        }
        self.changed();
        Ok(())
    }

    // ย้ายไปถังขยะ คืนชื่อในถัง
    pub fn trash(&mut self, path: &str) -> Result<String, FsError> {
        if path.is_empty() || in_trash(path) {
            return Err(FsError::InvalidName);
        }
        if !self.exists(path) {
            return Err(FsError::NotFound);
        }
        if !self.is_dir(TRASH) {
            self.mkdir(TRASH)?;
        }
        let dest = self.free_name(TRASH, base_name(path));
        self.rename(path, &dest)?;
        let line = alloc::format!("{}\t{}\n", base_name(&dest), path);
        self.write(ORIGINS, line.as_bytes(), true)?;
        Ok(String::from(base_name(&dest)))
    }

    // ที่มาเดิมของของในถัง (ไม่รู้ = None)
    fn origin_of(&self, name: &str) -> Option<String> {
        let data = self.read(ORIGINS).ok()?;
        let text = core::str::from_utf8(data).ok()?;
        // rev() = ไล่จากท้าย เอาบันทึกล่าสุดของชื่อนี้
        text.lines().rev().filter_map(|l| l.split_once('\t')).find(|(n, _)| *n == name).map(|(_, o)| String::from(o))
    }

    // กู้คืนจากถัง: กลับที่เดิม (ถ้าโฟลเดอร์เดิมหายไปแล้ว กลับไปที่ราก) ชื่อชนกันได้ชื่อ -2 คืน path ใหม่
    pub fn restore(&mut self, name: &str) -> Result<String, FsError> {
        let from = join(TRASH, name);
        if !self.exists(&from) {
            return Err(FsError::NotFound);
        }
        let origin = self.origin_of(name).unwrap_or_else(|| String::from(name));
        let dir = if self.is_dir(parent(&origin)) && !in_trash(&origin) { parent(&origin) } else { "" };
        let dest = self.free_name(dir, base_name(&origin));
        self.rename(&from, &dest)?;
        // เอาบรรทัดของชื่อนี้ออกจากบันทึก
        if let Ok(data) = self.read(ORIGINS) {
            let text = String::from_utf8_lossy(data).into_owned();
            let kept: String = text
                .lines()
                .filter(|l| l.split_once('\t').map_or(true, |(n, _)| n != name))
                .map(|l| alloc::format!("{}\n", l))
                .collect();
            let _ = self.write(ORIGINS, kept.as_bytes(), false);
        }
        Ok(dest)
    }

    pub fn empty_trash(&mut self) {
        let _ = self.remove_tree(TRASH);
    }

    // สร้างโฟลเดอร์ (แม่ต้องมีอยู่แล้ว แบบ mkdir ของ Unix)
    pub fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        if self.exists(path) {
            return Err(FsError::Exists);
        }
        self.check_path(path)?;
        self.dirs.push(String::from(path));
        self.changed();
        Ok(())
    }

    // ลบโฟลเดอร์ว่าง (มีของข้างในลบไม่ได้ กันลบทีเดียวหายหมด)
    pub fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        let i = self.dirs.iter().position(|d| d == path).ok_or(FsError::NotFound)?;
        if self.count_in(path) > 0 {
            return Err(FsError::NotEmpty);
        }
        self.dirs.remove(i);
        self.changed();
        Ok(())
    }

    // เปลี่ยนชื่อหรือย้าย (ไฟล์หรือโฟลเดอร์) ย้ายโฟลเดอร์ = ของข้างในย้ายตามทั้งหมด
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), FsError> {
        if old == new {
            return if self.exists(old) { Ok(()) } else { Err(FsError::NotFound) };
        }
        if !self.exists(old) || old.is_empty() {
            return Err(FsError::NotFound);
        }
        if self.exists(new) {
            return Err(FsError::Exists);
        }
        self.check_path(new)?;
        if let Some(i) = self.find(old) {
            self.files[i].name = String::from(new);
        } else {
            let prefix = alloc::format!("{}/", old);
            if new.starts_with(prefix.as_str()) {
                return Err(FsError::InvalidName); // ย้ายโฟลเดอร์เข้าไปในตัวเองไม่ได้
            }
            // เปลี่ยนต้นของ path ทุกตัวที่อยู่ข้างใน: "old/x" → "new/x"
            let moved = |path: &mut String| {
                if path == old {
                    *path = String::from(new);
                } else if let Some(rest) = path.strip_prefix(prefix.as_str()) {
                    *path = alloc::format!("{}/{}", new, rest);
                }
            };
            for d in self.dirs.iter_mut() {
                moved(d);
            }
            for f in self.files.iter_mut() {
                moved(&mut f.name);
            }
        }
        self.changed();
        Ok(())
    }

    // ของในโฟลเดอร์นี้ (ชั้นเดียว) โฟลเดอร์ก่อน แล้วเรียงตามชื่อ
    pub fn list_dir(&self, dir: &str) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        match mounted(dir) {
            Some(Mount::List) => {
                return crate::fat::names().into_iter().map(|name| Entry { name, is_dir: true, size: 0 }).collect();
            }
            Some(Mount::In(v, inner)) => return crate::fat::with(v, |vol| vol.list(&inner)).unwrap_or_default(),
            None => {}
        }
        // ดิสก์ FAT ที่เจอ (USB stick ฯลฯ) อยู่ในโฟลเดอร์ mnt ที่รากเสมอ
        if dir.is_empty() && !crate::fat::names().is_empty() && !self.dirs.iter().any(|d| d == MOUNT_DIR) {
            out.push(Entry { name: String::from(MOUNT_DIR), is_dir: true, size: crate::fat::names().len() });
        }
        for d in self.dirs.iter().filter(|d| parent(d) == dir) {
            // ขนาดของโฟลเดอร์ = จำนวนของข้างในที่มองเห็น (ไม่นับไฟล์ซ่อน)
            let shown = self.list_names(d).filter(|n| !is_hidden(n)).count();
            out.push(Entry { name: String::from(base_name(d)), is_dir: true, size: shown });
        }
        for f in self.files.iter().filter(|f| parent(&f.name) == dir) {
            out.push(Entry { name: String::from(base_name(&f.name)), is_dir: false, size: f.data.len() });
        }
        // sort_by: เทียบ (ไม่ใช่โฟลเดอร์, ชื่อ) โฟลเดอร์ (false) มาก่อนไฟล์ (true)
        out.sort_by(|a, b| (!a.is_dir, &a.name).cmp(&(!b.is_dir, &b.name)));
        out
    }

    // จำนวนของที่อยู่ในโฟลเดอร์นี้โดยตรง
    // ชื่อ (ท่อนสุดท้าย) ของทุกอย่างในโฟลเดอร์นี้โดยตรง
    // chain = ต่อ iterator สองตัวเป็นตัวเดียว (โฟลเดอร์แล้วต่อด้วยไฟล์)
    fn list_names<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.dirs
            .iter()
            .map(|d| d.as_str())
            .chain(self.files.iter().map(|f| f.name.as_str()))
            .filter(move |p| parent(p) == dir)
            .map(base_name)
    }

    pub fn count_in(&self, dir: &str) -> usize {
        self.dirs.iter().filter(|d| parent(d) == dir).count() + self.files.iter().filter(|f| parent(&f.name) == dir).count()
    }

    // จดว่ามีอะไรเปลี่ยน: ต้องบันทึกลงดิสก์ + เลขรุ่นเพิ่ม
    fn changed(&mut self) {
        self.dirty = true;
        self.version += 1;
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    // มีไฟล์หรือโฟลเดอร์ชื่อนี้ไหม
    pub fn exists(&self, name: &str) -> bool {
        if let Some(Mount::In(v, inner)) = mounted(name) {
            return crate::fat::with(v, |vol| vol.list(crate::fs::parent(&inner)))
                .map_or(false, |list| list.iter().any(|e| e.name.eq_ignore_ascii_case(base_name(&inner))));
        }
        self.find(name).is_some() || (!name.is_empty() && self.is_dir(name))
    }

    pub fn count(&self) -> usize {
        self.files.len()
    }

    // ขนาดรวมของทุกไฟล์
    pub fn total_bytes(&self) -> usize {
        self.files.iter().map(|f| f.data.len()).sum()
    }
}

// ---------- ดิสก์ FAT ที่ต่อไว้ใต้ /mnt (ดู fat.rs) ----------
// ทุก path ใต้ mnt/ไม่ได้อยู่ใน RAM: ไฟล์อ่าน/เขียนกับดิสก์โดยตรงทุกครั้ง
// ส่วนอื่นของ OS ใช้ฟังก์ชันด้านล่าง (read_any, write_any, ...) ซึ่งเลือกให้เองว่าไป RAM หรือดิสก์

pub const MOUNT_DIR: &str = "mnt";
pub const MAX_FILE: usize = 64 * 1024 * 1024; // อ่านทั้งไฟล์เข้า RAM ได้ไม่เกินนี้

pub enum Mount {
    List,              // "mnt" เอง: รายชื่อดิสก์
    In(usize, String), // (ลำดับ volume, path ข้างในดิสก์)
}

// path นี้อยู่ในดิสก์ FAT ไหม ("mnt/usb/photos/a.jpg" → In(0, "photos/a.jpg"))
pub fn mounted(path: &str) -> Option<Mount> {
    if path == MOUNT_DIR {
        return if crate::fat::names().is_empty() { None } else { Some(Mount::List) };
    }
    let rest = path.strip_prefix("mnt/")?;
    let (name, inner) = rest.split_once('/').unwrap_or((rest, ""));
    let index = crate::fat::index_of(name)?;
    Some(Mount::In(index, String::from(inner)))
}

pub fn is_mounted(path: &str) -> bool {
    mounted(path).is_some()
}

fn notify_changed() {
    FS.lock().touch();
}

// อ่านไฟล์ทั้งไฟล์ (ได้สำเนาของเราเอง) ไม่ถือกุญแจ FS ระหว่างอ่านดิสก์
pub fn read_any(path: &str) -> Result<Vec<u8>, FsError> {
    match mounted(path) {
        Some(Mount::List) => Err(FsError::IsFolder),
        Some(Mount::In(v, inner)) => crate::fat::read_file(v, &inner),
        None => FS.lock().read(path).map(Vec::from),
    }
}

// เขียนทับทั้งไฟล์ (สร้างถ้ายังไม่มี)
pub fn write_any(path: &str, data: &[u8]) -> Result<(), FsError> {
    match mounted(path) {
        Some(Mount::List) => Err(FsError::IsFolder),
        Some(Mount::In(v, inner)) => {
            let result = crate::fat::write_file(v, &inner, data);
            notify_changed();
            result
        }
        None => FS.lock().write(path, data, false),
    }
}

pub fn mkdir_any(path: &str) -> Result<(), FsError> {
    match mounted(path) {
        Some(Mount::List) => Err(FsError::Exists),
        Some(Mount::In(v, inner)) => {
            let result = crate::fat::with(v, |vol| vol.mkdir(&inner));
            notify_changed();
            result
        }
        None => FS.lock().mkdir(path),
    }
}

// ลบไฟล์หรือโฟลเดอร์ว่าง (บนดิสก์ FAT ลบจริง ไม่มีถังขยะ)
pub fn remove_any(path: &str) -> Result<(), FsError> {
    match mounted(path) {
        Some(Mount::List) => Err(FsError::ReadOnly),
        Some(Mount::In(v, inner)) => {
            if inner.is_empty() {
                return Err(FsError::ReadOnly);
            }
            let result = crate::fat::with(v, |vol| vol.remove(&inner));
            notify_changed();
            result
        }
        None => {
            let mut fs = FS.lock();
            if fs.is_dir(path) { fs.rmdir(path) } else { fs.remove(path) }
        }
    }
}

// เปลี่ยนชื่อ/ย้าย: ดิสก์เดียวกันทำตรง ๆ ข้ามดิสก์ต้องใช้ copy_any + remove_tree_any (งานเบื้องหลัง)
pub fn rename_any(old: &str, new: &str) -> Result<(), FsError> {
    match (mounted(old), mounted(new)) {
        (None, None) => FS.lock().rename(old, new),
        (Some(Mount::In(a, from)), Some(Mount::In(b, to))) if a == b && !from.is_empty() => {
            let result = crate::fat::with(a, |vol| vol.rename(&from, &to));
            notify_changed();
            result
        }
        _ => Err(FsError::CrossDisk),
    }
}

// สองที่นี้อยู่คนละดิสก์ไหม (ต้องก๊อปข้อมูลจริง)
pub fn cross_disk(a: &str, b: &str) -> bool {
    let disk = |p: &str| match mounted(p) {
        Some(Mount::In(v, _)) => Some(v),
        Some(Mount::List) => Some(usize::MAX),
        None => None,
    };
    disk(a) != disk(b)
}

// ลบทั้งโฟลเดอร์ (ของข้างในก่อน แล้วค่อยตัวโฟลเดอร์)
pub fn remove_tree_any(path: &str) -> Result<usize, FsError> {
    if mounted(path).is_none() {
        let mut fs = FS.lock();
        return if fs.is_dir(path) { fs.remove_tree(path).map(|_| 1) } else { fs.remove(path).map(|_| 1) };
    }
    let mut count = 0;
    if FS.lock().is_dir(path) {
        let entries = FS.lock().list_dir(path);
        for e in entries {
            if crate::tasks::should_stop() {
                return Err(FsError::Stopped);
            }
            count += remove_tree_any(&join(path, &e.name))?;
        }
    }
    remove_any(path)?;
    Ok(count + 1)
}

// ก๊อปไฟล์/ทั้งโฟลเดอร์ ข้าม RAM ↔ ดิสก์ FAT ได้ (เรียกจากงานเบื้องหลัง เพราะอาจนาน) คืนจำนวนไฟล์
pub fn copy_any(from: &str, to: &str) -> Result<usize, FsError> {
    if crate::tasks::should_stop() {
        return Err(FsError::Stopped);
    }
    let is_dir = FS.lock().is_dir(from);
    if !is_dir {
        let data = read_any(from)?;
        write_any(to, &data)?;
        return Ok(1);
    }
    if to == from || to.starts_with(&alloc::format!("{}/", from)) {
        return Err(FsError::InvalidName); // ก๊อปโฟลเดอร์เข้าไปในตัวเอง
    }
    if !FS.lock().is_dir(to) {
        mkdir_any(to)?;
    }
    let mut count = 0;
    let entries = FS.lock().list_dir(from);
    for e in entries {
        count += copy_any(&join(from, &e.name), &join(to, &e.name))?;
    }
    Ok(count)
}
