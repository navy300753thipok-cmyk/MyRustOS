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

// - เจ้าของและสิทธิ์ (แบบ Unix): ทุกไฟล์/โฟลเดอร์มี Meta = uid, gid, mode
//   mode คือบิต 9 ตัว rwxrwxrwx (เจ้าของ / กลุ่ม / คนอื่น) เขียนเป็นเลขฐานแปดเช่น 644 = rw-r--r--
//   ทุกฟังก์ชันสาธารณะของ RamFs ตรวจสิทธิ์จาก Cred ของงานที่เรียก (tasks::cred) ผู้เรียกไม่ต้องตรวจเอง
//   สร้าง/ลบ/เปลี่ยนชื่อ = แก้ "โฟลเดอร์แม่" จึงต้องเขียนโฟลเดอร์แม่ได้ ไม่เกี่ยวกับสิทธิ์ของตัวไฟล์เอง
// - บนดิสก์ สิทธิ์เก็บเป็นไฟล์ซ่อนเพิ่มหนึ่งไฟล์ (PERMS_ENTRY) ในรูปแบบเดิม: OS รุ่นเก่ายังอ่านดิสก์นี้ได้

use crate::spin::SpinLock;
use crate::users::Cred;
// alloc = ส่วนของไลบรารี Rust ที่ต้องใช้ heap (ไม่อยู่ใน core) ใช้ได้เพราะเรามี #[global_allocator] แล้ว
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

pub const MAX_NAME: usize = 100; // ชื่อแต่ละท่อน (ไฟล์หรือโฟลเดอร์)
pub const MAX_PATH: usize = 240; // path เต็ม (บนดิสก์เก็บความยาวชื่อใน 1 ไบต์ ต้องไม่เกิน 255)

struct File {
    name: String,  // ข้อความที่ยาวได้ไม่จำกัด (เก็บบน heap)
    data: Arc<Vec<u8>>, // Arc = หลายที่ถือข้อมูลก้อนเดียวกันได้โดยไม่ก๊อป (ตอนบันทึกลงดิสก์) แก้เมื่อไรค่อยแยกสำเนา
    meta: Meta,
}

struct Dir {
    path: String,
    meta: Meta,
}

// เจ้าของและสิทธิ์
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    pub uid: u32,
    pub gid: u32,
    pub mode: u16, // 0o1000 = sticky (ใช้กับ /tmp: ทุกคนสร้างได้ แต่ลบของคนอื่นไม่ได้)
}

pub const R: u16 = 4; // อ่าน (โฟลเดอร์ = ดูรายชื่อ)
pub const W: u16 = 2; // เขียน (โฟลเดอร์ = เพิ่ม/ลบ/เปลี่ยนชื่อของข้างใน)
pub const X: u16 = 1; // รัน (โฟลเดอร์ = เดินผ่านเข้าไปข้างใน)

impl Meta {
    const DIR: Meta = Meta { uid: 0, gid: 0, mode: 0o755 };
    const FILE: Meta = Meta { uid: 0, gid: 0, mode: 0o644 };

    // ของใหม่: เจ้าของ = คนสร้าง
    fn new(cred: &Cred, mode: u16) -> Meta {
        Meta { uid: cred.uid, gid: cred.gid, mode }
    }

    // คนนี้ทำสิ่งที่ขอ (R/W/X รวมกันได้) ได้ไหม ดูแค่ชุดแรกที่ตรง: เจ้าของ → กลุ่ม → คนอื่น (กติกาของ Unix)
    fn allows(&self, cred: &Cred, want: u16) -> bool {
        if cred.uid == 0 {
            // root ผ่านทุกอย่าง ยกเว้นรันไฟล์ที่ไม่มีใครรันได้เลย
            return want & X == 0 || self.mode & 0o111 != 0;
        }
        let shift = if self.uid == cred.uid { 6 } else if cred.in_group(self.gid) { 3 } else { 0 };
        (self.mode >> shift) & want == want
    }

    // "rwxr-xr-x" (ตัวสุดท้ายเป็น t ถ้ามี sticky)
    pub fn text(&self) -> String {
        let mut out: String = (0..9).map(|i| if self.mode & (0o400 >> i) != 0 { b"rwx"[i % 3] as char } else { '-' }).collect();
        if self.mode & 0o1000 != 0 {
            out.pop();
            out.push(if self.mode & 1 != 0 { 't' } else { 'T' });
        }
        out
    }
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
    Denied,    // ไม่มีสิทธิ์
    CrossDisk, // ย้ายข้ามดิสก์ด้วยการเปลี่ยนชื่อไม่ได้
}

// Display = วิธีแสดงผลด้วย {} ใน format เช่น writeln!(t, "error: {}", e)
impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let text = match self {
            FsError::NotFound => "No such file",
            FsError::InvalidName => "Invalid name (1-100 bytes, no / or >)",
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
            FsError::Denied => "Permission denied",
            FsError::CrossDisk => "Can't rename across disks (copy it instead)",
        };
        f.write_str(text)
    }
}

pub type Part = Arc<Vec<u8>>;

pub struct RamFs {
    files: Vec<File>,
    dirs: Vec<Dir>, // ทุกโฟลเดอร์ด้วย path เต็ม (ไม่รวมราก)
    root: Meta,     // ราก: เป็นของ root คนอื่นเพิ่มของที่นี่ไม่ได้
    dirty: bool, // มีการเปลี่ยนแปลงที่ยังไม่ได้บันทึกลงดิสก์
    // เลขรุ่น: เพิ่มทุกครั้งที่ไฟล์เปลี่ยน (desktop ดูเลขนี้ว่าต้องวาดไอคอนใหม่ไหม ไม่ต้องเทียบรายชื่อทุกรอบ)
    version: u64,
}

// Vec::new() ไม่ได้ขอหน่วยความจำทันที (ขอตอนใส่ของชิ้นแรก) จึงใช้สร้าง static ได้ก่อนเปิด heap
pub static FS: SpinLock<RamFs> = SpinLock::new(RamFs { files: Vec::new(), dirs: Vec::new(), root: Meta::DIR, dirty: false, version: 0 });

// บันทึกลงดิสก์ถ้ามีอะไรเปลี่ยน (main loop เรียกทุกรอบ ถ้าไม่มีอะไรเปลี่ยนก็จบทันที)
// ทำทีละคน: ใครเรียกระหว่างที่อีกงานกำลังบันทึก จะได้กลับมาเมื่อของทั้งหมดลงดิสก์แล้วจริง ๆ (power.rs อาศัยข้อนี้)
static SAVING: SpinLock<()> = SpinLock::new(());

pub fn sync() {
    let _saving = SAVING.lock();
    let data = {
        let mut fs = FS.lock();
        if !fs.dirty {
            return;
        }
        fs.dirty = false;
        fs.to_parts()
    }; // ปลดล็อก FS ก่อนเขียนดิสก์ (เขียนดิสก์ช้า ไม่ควรถือล็อกนาน)
    let bytes: usize = data.iter().map(|p| p.len()).sum();
    let start = crate::pic::ticks();
    match crate::storage::save(&data) {
        Ok(()) => serial_println!("disk: saved {} bytes in {} ms", bytes, (crate::pic::ticks() - start) * 1000 / crate::pic::TIMER_HZ),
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

// ถังขยะ: โฟลเดอร์ซ่อน ".trash" ในบ้านของแต่ละคน ของที่ลบถูกย้ายมาไว้ที่นี่ (กู้คืนได้)
// ที่มาเดิมจดไว้ในไฟล์ ".trash/.origins" บรรทัดละ "ชื่อในถัง<Tab>path เดิม" (users::trash_dir บอก path เต็ม)
pub const TRASH: &str = ".trash";
const ORIGINS: &str = ".origins";
const RESERVE: usize = 16 * 1024 * 1024; // RAM ที่กันไว้ให้เคอร์เนล
const PERMS_ENTRY: &str = ".perms"; // มีเฉพาะบนดิสก์ บรรทัดละ "mode uid gid path" ไม่เคยโผล่เป็นไฟล์

pub fn in_trash(path: &str) -> bool {
    path.split('/').any(|part| part == TRASH)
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
    pub meta: Meta,
}

impl Entry {
    // ของบนดิสก์ FAT: ระบบไฟล์นี้ไม่มีที่เก็บเจ้าของ แสดงเป็นของ root ที่ทุกคนอ่านได้
    pub fn on_fat(name: String, is_dir: bool, size: usize) -> Entry {
        Entry { name, is_dir, size, meta: if is_dir { Meta::DIR } else { Meta::FILE } }
    }
}

fn cred() -> Cred {
    crate::tasks::cred()
}

impl RamFs {
    // แปลงไฟล์ทั้งหมดเป็นไบต์ก้อนเดียว: [จำนวนไฟล์ 4 ไบต์] แล้วต่อด้วยแต่ละไฟล์
    // [ความยาวชื่อ 1 ไบต์][ชื่อ][ความยาวข้อมูล 4 ไบต์][ข้อมูล]
    // ได้เป็นท่อน ๆ ต่อกัน: ข้อมูลไฟล์เป็นแค่ตัวชี้ (Arc) จึงเร็วและแทบไม่ใช้ RAM เพิ่ม ไม่ว่าไฟล์รวมกันจะใหญ่แค่ไหน
    pub fn to_parts(&self) -> Vec<Part> {
        let mut parts = Vec::with_capacity(self.files.len() * 2 + 2);
        let mut out = Vec::new();
        out.extend_from_slice(&((self.files.len() + self.dirs.len() + 1) as u32).to_le_bytes());
        // โฟลเดอร์ก่อน (ชื่อลงท้าย / ไม่มีข้อมูล) ตอนอ่านกลับจะได้สร้างโฟลเดอร์แม่ก่อนไฟล์ข้างใน
        for d in &self.dirs {
            out.push(d.path.len() as u8 + 1);
            out.extend_from_slice(d.path.as_bytes());
            out.push(b'/');
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        for f in &self.files {
            out.push(f.name.len() as u8);
            out.extend_from_slice(f.name.as_bytes());
            out.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
            parts.push(Arc::new(core::mem::take(&mut out)));
            parts.push(f.data.clone());
        }
        // สิทธิ์ของทุกอย่าง เป็นข้อความหนึ่งไฟล์ (ราก = ".")
        let mut perms = String::new();
        let all = self.dirs.iter().map(|d| (d.path.as_str(), d.meta)).chain(self.files.iter().map(|f| (f.name.as_str(), f.meta)));
        for (path, m) in core::iter::once((".", self.root)).chain(all) {
            perms.push_str(&alloc::format!("{:o} {} {} {}\n", m.mode, m.uid, m.gid, path));
        }
        out.push(PERMS_ENTRY.len() as u8);
        out.extend_from_slice(PERMS_ENTRY.as_bytes());
        out.extend_from_slice(&(perms.len() as u32).to_le_bytes());
        out.extend_from_slice(perms.as_bytes());
        parts.push(Arc::new(out));
        parts
    }

    // อ่านไบต์ก้อนนั้นกลับเป็นไฟล์ คืน false ถ้ารูปแบบไม่ถูกต้อง (ไม่แตะไฟล์เดิม)
    // take(n) = ขอ n ไบต์ถัดไปจากดิสก์ ข้อมูลไม่พอได้ None
    pub fn load(&mut self, mut take: impl FnMut(usize) -> Option<Vec<u8>>) -> bool {
        let mut files: Vec<File> = Vec::new();
        let mut dirs: Vec<Dir> = Vec::new();
        let mut perms = Vec::new();
        // บล็อกที่คืน Option: ใช้ ? ข้างในได้ (ถ้าข้อมูลขาดตรงไหน ทั้งบล็อกได้ None)
        let parsed = (|| -> Option<()> {
            let count = u32::from_le_bytes(take(4)?.try_into().ok()?);
            for _ in 0..count {
                let name_len = take(1)?[0] as usize;
                let name = String::from_utf8(take(name_len)?).ok()?;
                let size = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
                let data = take(size)?;
                // strip_suffix = ตัดท้ายถ้าลงท้ายด้วยสิ่งนี้ ได้ Some(ส่วนที่เหลือ) ไม่งั้น None
                match name.strip_suffix('/') {
                    Some(dir) => dirs.push(Dir { path: String::from(dir), meta: Meta::DIR }),
                    None if name == PERMS_ENTRY => perms = data,
                    None => files.push(File { name, data: Arc::new(data), meta: Meta::FILE }),
                }
            }
            Some(())
        })();
        if parsed.is_none() {
            return false;
        }
        // ใส่สิทธิ์ตามที่จดไว้ ของที่ไม่มีในรายการ (ดิสก์รุ่นเก่า) เป็นของ root แบบทุกคนอ่านได้
        let text = String::from_utf8_lossy(&perms);
        let mut saved: BTreeMap<&str, Meta> = BTreeMap::new();
        for line in text.lines() {
            let mut f = line.splitn(4, ' ');
            if let (Some(mode), Some(uid), Some(gid), Some(path)) = (f.next(), f.next(), f.next(), f.next()) {
                if let (Ok(mode), Ok(uid), Ok(gid)) = (u16::from_str_radix(mode, 8), uid.parse(), gid.parse()) {
                    saved.insert(path, Meta { uid, gid, mode: mode & 0o1777 });
                }
            }
        }
        for d in dirs.iter_mut() {
            d.meta = saved.get(d.path.as_str()).copied().unwrap_or(d.meta);
        }
        for f in files.iter_mut() {
            f.meta = saved.get(f.name.as_str()).copied().unwrap_or(f.meta);
        }
        self.root = saved.get(".").copied().unwrap_or(Meta::DIR);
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

    // ชื่อที่ใช้ได้: 1-100 ไบต์ ห้ามมี / หรือ > ช่องว่างมีได้แค่กลางชื่อ (แพ็กเกจของ Python บางตัวมี)
    fn check_name(name: &str) -> Result<(), FsError> {
        let bad = name.is_empty()
            || name == "."
            || name == ".."
            || name.len() > MAX_NAME
            || name.chars().any(|c| c == '/' || c == '>' || c.is_whitespace() && c != ' ' || c.is_control())
            || name.starts_with(' ')
            || name.ends_with(' ');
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
        if !self.has_dir(parent(path)) {
            return Err(FsError::NoFolder);
        }
        Ok(())
    }

    // ---------- สิทธิ์ ----------

    // มีโฟลเดอร์นี้ไหม โดยไม่ดูสิทธิ์ (ใช้ภายในเท่านั้น)
    fn has_dir(&self, path: &str) -> bool {
        path.is_empty() || self.dirs.iter().any(|d| d.path == path)
    }

    fn meta(&self, path: &str) -> Option<Meta> {
        if path.is_empty() {
            return Some(self.root);
        }
        self.dirs.iter().find(|d| d.path == path).map(|d| d.meta).or_else(|| self.find(path).map(|i| self.files[i].meta))
    }

    // เดินไปถึงของชิ้นนี้ได้ไหม: ทุกโฟลเดอร์ระหว่างทางต้องให้เดินผ่าน (X)
    // เช่นบ้านคนอื่นเป็น 700 → ของทุกอย่างข้างในเหมือนไม่มีอยู่ แม้ไฟล์ข้างในจะเป็น 644
    fn reachable(&self, path: &str, cred: &Cred) -> bool {
        let mut dir = parent(path);
        loop {
            if !self.meta(dir).map_or(true, |m| m.allows(cred, X)) {
                return false;
            }
            if dir.is_empty() {
                return true;
            }
            dir = parent(dir);
        }
    }

    // งานที่เรียกอยู่ทำสิ่งนี้กับ path ได้ไหม (path บนดิสก์ FAT: อ่านได้ทุกคน เขียนดูที่ mount -w)
    pub fn check(&self, path: &str, want: u16) -> Result<(), FsError> {
        if mounted(path).is_some() {
            return Ok(());
        }
        let cred = cred();
        if !self.reachable(path, &cred) {
            return Err(FsError::Denied);
        }
        let meta = self.meta(path).ok_or(FsError::NotFound)?;
        if meta.allows(&cred, want) { Ok(()) } else { Err(FsError::Denied) }
    }

    // ใส่ของใหม่ในโฟลเดอร์แม่ของ path ได้ไหม
    fn check_parent(&self, path: &str) -> Result<(), FsError> {
        self.check(parent(path), W | X)
    }

    // เอา path ออกจากโฟลเดอร์แม่ (ลบ/ย้าย) ได้ไหม โฟลเดอร์แม่ที่เป็น sticky ให้เฉพาะเจ้าของของชิ้นนั้น
    fn check_unlink(&self, path: &str) -> Result<(), FsError> {
        self.check_parent(path)?;
        let (cred, dir) = (cred(), self.meta(parent(path)).unwrap_or(Meta::DIR));
        let owner = self.meta(path).ok_or(FsError::NotFound)?.uid;
        if dir.mode & 0o1000 != 0 && cred.uid != 0 && cred.uid != owner && cred.uid != dir.uid {
            return Err(FsError::Denied);
        }
        Ok(())
    }

    // ข้อมูลของของชิ้นนี้ (stat ของ Unix)
    pub fn stat(&self, path: &str) -> Result<Entry, FsError> {
        if mounted(path).is_some() {
            let name = base_name(path);
            if parent(path).is_empty() {
                return Ok(Entry::on_fat(String::from(name), true, 0));
            }
            return self.list_dir(parent(path)).into_iter().find(|e| e.name == name).ok_or(FsError::NotFound);
        }
        if !self.reachable(path, &cred()) {
            return Err(FsError::Denied);
        }
        let meta = self.meta(path).ok_or(FsError::NotFound)?;
        let (is_dir, size) = match self.find(path) {
            Some(i) => (false, self.files[i].data.len()),
            None => (true, 0),
        };
        Ok(Entry { name: String::from(base_name(path)), is_dir, size, meta })
    }

    fn meta_mut(&mut self, path: &str) -> Option<&mut Meta> {
        if path.is_empty() {
            return Some(&mut self.root);
        }
        if let Some(i) = self.find(path) {
            return Some(&mut self.files[i].meta);
        }
        self.dirs.iter_mut().find(|d| d.path == path).map(|d| &mut d.meta)
    }

    // เปลี่ยนสิทธิ์: เจ้าของหรือ root เท่านั้น
    pub fn chmod(&mut self, path: &str, mode: u16) -> Result<(), FsError> {
        let old = self.owned(path)?;
        if old.mode != mode & 0o1777 {
            if let Some(m) = self.meta_mut(path) {
                m.mode = mode & 0o1777;
            }
            self.changed();
        }
        Ok(())
    }

    // เปลี่ยนเจ้าของ: root เท่านั้น (ยกให้คนอื่นเองได้ = หลบโควตา/ใส่ร้ายได้) เจ้าของเปลี่ยนได้แค่กลุ่ม เป็นกลุ่มที่ตัวเองอยู่
    pub fn chown(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        let old = self.owned(path)?;
        let cred = cred();
        if cred.uid != 0 && (uid != old.uid || !(gid == old.gid || cred.in_group(gid))) {
            return Err(FsError::Denied);
        }
        if (old.uid, old.gid) != (uid, gid) {
            if let Some(m) = self.meta_mut(path) {
                m.uid = uid;
                m.gid = gid;
            }
            self.changed();
        }
        Ok(())
    }

    fn owned(&self, path: &str) -> Result<Meta, FsError> {
        if mounted(path).is_some() {
            return Err(FsError::ReadOnly); // FAT ไม่มีที่เก็บสิทธิ์
        }
        let cred = cred();
        if !self.reachable(path, &cred) {
            return Err(FsError::Denied);
        }
        let meta = self.meta(path).ok_or(FsError::NotFound)?;
        if cred.uid == 0 || cred.uid == meta.uid { Ok(meta) } else { Err(FsError::Denied) }
    }

    // path นี้ และทุกอย่างข้างใน (ใช้กับ chmod -R / chown -R)
    pub fn tree(&self, path: &str) -> Vec<String> {
        let prefix = alloc::format!("{}/", path);
        let inside = self.dirs.iter().map(|d| &d.path).chain(self.files.iter().map(|f| &f.name));
        let mut out = alloc::vec![String::from(path)];
        out.extend(inside.filter(|p| path.is_empty() || p.starts_with(prefix.as_str())).cloned());
        out
    }

    // ดิสก์จากรุ่นที่ยังไม่มีผู้ใช้: ไฟล์ทุกอย่างอยู่ที่ราก ย้ายเข้าบ้านของบัญชีแรกและให้เป็นเจ้าของ
    // (เรียกโดย root) คืนจำนวนของที่ย้ายไม่ได้
    pub fn adopt(&mut self, home: &str, uid: u32, gid: u32) -> usize {
        const SYSTEM: [&str; 6] = ["etc", "home", "root", "tmp", MOUNT_DIR, "network.cfg"];
        let old: Vec<String> = self.list_names("").filter(|n| !SYSTEM.contains(n)).map(String::from).collect();
        let mut kept = 0;
        for name in old {
            let new = join(home, &name);
            if self.rename(&name, &new).is_err() {
                kept += 1;
                continue;
            }
            for path in self.tree(&new) {
                let program = self.find(&path).map_or(false, |i| self.files[i].data.starts_with(b"\x7fELF"));
                let _ = self.chown(&path, uid, gid);
                if program {
                    let _ = self.chmod(&path, 0o755); // รุ่นเก่ารันไฟล์ไหนก็ได้ ให้ยังรันได้เหมือนเดิม
                }
            }
        }
        // ถังขยะจำที่มาเดิมเป็น path เก่า: เติมบ้านนำหน้า ให้กู้คืนได้ถูกที่
        let origins = join(&join(home, TRASH), ORIGINS);
        if let Some(i) = self.find(&origins) {
            let text = String::from_utf8_lossy(&self.files[i].data).into_owned();
            let fixed: String = text.lines().filter_map(|l| l.split_once('\t')).map(|(n, o)| alloc::format!("{}\t{}\n", n, join(home, o))).collect();
            self.files[i].data = Arc::new(fixed.into_bytes());
        }
        self.changed();
        kept
    }

    pub fn is_dir(&self, path: &str) -> bool {
        match mounted(path) {
            Some(Mount::List) => return true,
            Some(Mount::In(v, inner)) => return crate::fat::with(v, |vol| Ok(vol.is_dir(&inner))).unwrap_or(false),
            None => {}
        }
        self.has_dir(path) && self.reachable(path, &cred())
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
        if !self.reachable(name, &cred()) {
            return Err(FsError::Denied);
        }
        if let Some(i) = self.find(name) {
            return Ok(i);
        }
        if self.has_dir(name) {
            return Err(FsError::IsFolder);
        }
        self.check_path(name)?; // ? = ถ้าเป็น Err ให้คืน Err นั้นออกจากฟังก์ชันทันที
        // String::from = ก๊อปข้อความ &str (ที่ยืมมา) ไปเป็น String ของเราเองบน heap
        self.check_parent(name)?;
        self.files.push(File { name: String::from(name), data: Arc::new(Vec::new()), meta: Meta::new(&cred(), 0o644) });
        self.changed();
        Ok(self.files.len() - 1)
    }

    // เขียนข้อมูลลงไฟล์ (สร้างให้ถ้ายังไม่มี) append = true ต่อท้าย, false เขียนทับ
    // ไฟล์ทั้งหมดกินที่บนดิสก์เท่าไร (ประมาณเผื่อ: ข้อมูล + ชื่อ + บรรทัดสิทธิ์)
    fn used(&self) -> usize {
        self.files.iter().map(|f| f.data.len() + 2 * f.name.len() + 40).sum::<usize>() + self.dirs.iter().map(|d| 2 * d.path.len() + 40).sum::<usize>() + 8192
    }

    // เขียนเพิ่มอีก extra ไบต์ได้ไหม: ไฟล์อยู่ใน RAM ก็จริง แต่ถ้าเกินดิสก์จะบันทึกไม่ได้ทั้งหมด ปิดเครื่องแล้วหาย
    pub fn has_room(&self, extra: usize) -> bool {
        // RAM ก็ต้องพอ: ระหว่างเขียนมีสำเนาชั่วคราวได้ถึงสองชุด และต้องเหลือให้เคอร์เนลทำงาน (RAM หมด = ทั้งเครื่องล่ม)
        crate::heap::free_bytes() > 2 * extra + RESERVE && crate::storage::limit().is_none_or(|limit| self.used() + extra <= limit)
    }

    pub fn write(&mut self, name: &str, data: &[u8], append: bool) -> Result<(), FsError> {
        let old = if append { 0 } else { self.find(name).map_or(0, |i| self.files[i].data.len()) };
        if data.len() > old && !self.has_room(data.len() - old) {
            return Err(FsError::DiskFull);
        }
        let i = self.create(name)?;
        if !self.files[i].meta.allows(&cred(), W) {
            return Err(FsError::Denied);
        }
        let file = &mut self.files[i];
        if append {
            // make_mut = ขอแก้ของใน Arc: ถ้าการบันทึกลงดิสก์ถืออยู่ ได้สำเนาใหม่มาแก้แทน
            Arc::make_mut(&mut file.data).extend_from_slice(data);
        } else {
            file.data = Arc::new(data.to_vec());
        }
        self.changed();
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<&[u8], FsError> {
        self.check(name, R)?;
        let i = self.find(name).ok_or(FsError::IsFolder)?; // มีอยู่แต่ไม่ใช่ไฟล์
        Ok(&self.files[i].data)
    }

    pub fn remove(&mut self, name: &str) -> Result<(), FsError> {
        if self.is_dir(name) {
            return Err(FsError::IsFolder);
        }
        let i = self.find(name).ok_or(FsError::NotFound)?;
        self.check_unlink(name)?;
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
        // ต้องแก้ได้ทุกโฟลเดอร์ข้างใน (ไม่งั้นลบไปครึ่งหนึ่งแล้วติด): ตรวจให้ครบก่อนเริ่มลบ
        self.check_unlink(path)?;
        for d in self.dirs.iter().filter(|d| d.path == path || d.path.starts_with(prefix.as_str())) {
            if !d.meta.allows(&cred(), R | W | X) && self.count_in(&d.path) > 0 {
                return Err(FsError::Denied);
            }
        }
        // retain = เก็บเฉพาะตัวที่ไม่ได้อยู่ใต้โฟลเดอร์นี้
        self.files.retain(|f| !f.name.starts_with(prefix.as_str()));
        self.dirs.retain(|d| d.path != path && !d.path.starts_with(prefix.as_str()));
        self.changed();
        Ok(())
    }

    // คัดลอก (ไฟล์ หรือโฟลเดอร์ทั้งก้อน) ไปเป็นชื่อใหม่ ปลายทางต้องยังไม่มี
    pub fn copy(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        if self.exists(to) {
            return Err(FsError::Exists);
        }
        if let Some(i) = self.find(from) {
            self.check(from, R)?;
            self.check_path(to)?;
            self.check_parent(to)?;
            let data = self.files[i].data.clone(); // clone ของ Arc: ใช้ข้อมูลก้อนเดียวกันจนกว่าจะมีใครแก้
            if !self.has_room(data.len()) {
                return Err(FsError::DiskFull);
            }
            // สำเนาเป็นของคนก๊อป สิทธิ์ตามต้นฉบับ (แต่ไม่ให้คนอื่นเขียน)
            let meta = Meta::new(&cred(), self.files[i].meta.mode & 0o755);
            self.files.push(File { name: String::from(to), data, meta });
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
        // อ่านได้ครบทุกอย่างข้างในไหม
        for path in self.tree(from) {
            self.check(&path, if self.has_dir(&path) { R | X } else { R })?;
        }
        self.mkdir(to)?;
        // โฟลเดอร์ย่อย: เรียงตามความยาว แม่ (สั้นกว่า) ถูกสร้างก่อนลูกเสมอ
        let mut dirs: Vec<String> = self.dirs.iter().map(|d| &d.path).filter(|d| d.starts_with(prefix.as_str())).cloned().collect();
        dirs.sort_by_key(|d| d.len());
        for d in dirs {
            let new = alloc::format!("{}/{}", to, &d[prefix.len()..]);
            self.mkdir(&new)?;
        }
        let me = cred();
        let files: Vec<(String, Arc<Vec<u8>>, u16)> = self
            .files
            .iter()
            .filter(|f| f.name.starts_with(prefix.as_str()))
            .map(|f| (alloc::format!("{}/{}", to, &f.name[prefix.len()..]), f.data.clone(), f.meta.mode & 0o755))
            .collect();
        if !self.has_room(files.iter().map(|(n, d, _)| d.len() + 2 * n.len() + 40).sum()) {
            return Err(FsError::DiskFull);
        }
        for (name, data, mode) in files {
            if name.len() > MAX_PATH {
                return Err(FsError::InvalidName);
            }
            self.files.push(File { name, data, meta: Meta::new(&me, mode) });
        }
        self.changed();
        Ok(())
    }

    // ย้ายไปถังขยะ (bin = users::trash_dir ของคนที่ลบ) คืนชื่อในถัง
    pub fn trash(&mut self, path: &str, bin: &str) -> Result<String, FsError> {
        if path.is_empty() || in_trash(path) || bin.starts_with(&alloc::format!("{}/", path)) {
            return Err(FsError::InvalidName);
        }
        if !self.exists(path) {
            return Err(FsError::NotFound);
        }
        if !self.has_dir(bin) {
            self.mkdir(bin)?;
            self.chmod(bin, 0o700)?;
        }
        let dest = self.free_name(bin, base_name(path));
        self.rename(path, &dest)?;
        let line = alloc::format!("{}\t{}\n", base_name(&dest), path);
        self.write(&join(bin, ORIGINS), line.as_bytes(), true)?;
        Ok(String::from(base_name(&dest)))
    }

    // ที่มาเดิมของของในถัง (ไม่รู้ = None)
    fn origin_of(&self, name: &str, bin: &str) -> Option<String> {
        let data = self.read(&join(bin, ORIGINS)).ok()?;
        let text = core::str::from_utf8(data).ok()?;
        // rev() = ไล่จากท้าย เอาบันทึกล่าสุดของชื่อนี้
        text.lines().rev().filter_map(|l| l.split_once('\t')).find(|(n, _)| *n == name).map(|(_, o)| String::from(o))
    }

    // กู้คืนจากถัง: กลับที่เดิม (ถ้าโฟลเดอร์เดิมหายไปหรือเขียนไม่ได้แล้ว กลับไปที่บ้าน) ชื่อชนกันได้ชื่อ -2 คืน path ใหม่
    pub fn restore(&mut self, name: &str, bin: &str) -> Result<String, FsError> {
        let from = join(bin, name);
        if !self.exists(&from) {
            return Err(FsError::NotFound);
        }
        let origin = self.origin_of(name, bin).unwrap_or_else(|| String::from(name));
        let usable = self.is_dir(parent(&origin)) && !in_trash(&origin) && self.check_parent(&origin).is_ok();
        let dir = if usable { parent(&origin) } else { parent(bin) };
        let dest = self.free_name(dir, base_name(&origin));
        self.rename(&from, &dest)?;
        // เอาบรรทัดของชื่อนี้ออกจากบันทึก
        let origins = join(bin, ORIGINS);
        if let Ok(data) = self.read(&origins) {
            let text = String::from_utf8_lossy(data).into_owned();
            let kept: String = text
                .lines()
                .filter(|l| l.split_once('\t').map_or(true, |(n, _)| n != name))
                .map(|l| alloc::format!("{}\n", l))
                .collect();
            let _ = self.write(&origins, kept.as_bytes(), false);
        }
        Ok(dest)
    }

    pub fn empty_trash(&mut self, bin: &str) {
        let _ = self.remove_tree(bin);
    }

    // สร้างโฟลเดอร์ (แม่ต้องมีอยู่แล้ว แบบ mkdir ของ Unix)
    pub fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        if !self.reachable(path, &cred()) {
            return Err(FsError::Denied);
        }
        if self.exists(path) {
            return Err(FsError::Exists);
        }
        self.check_path(path)?;
        self.check_parent(path)?;
        self.dirs.push(Dir { path: String::from(path), meta: Meta::new(&cred(), 0o755) });
        self.changed();
        Ok(())
    }

    // ลบโฟลเดอร์ว่าง (มีของข้างในลบไม่ได้ กันลบทีเดียวหายหมด)
    pub fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        let i = self.dirs.iter().position(|d| d.path == path).ok_or(FsError::NotFound)?;
        self.check_unlink(path)?;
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
        self.check_unlink(old)?; // ออกจากที่เดิม
        self.check_parent(new)?; // เข้าที่ใหม่
        if let Some(i) = self.find(old) {
            self.files[i].name = String::from(new);
        } else {
            let prefix = alloc::format!("{}/", old);
            if new.starts_with(prefix.as_str()) {
                return Err(FsError::InvalidName); // ย้ายโฟลเดอร์เข้าไปในตัวเองไม่ได้
            }
            if parent(old) != parent(new) {
                self.check(old, W)?; // ย้ายโฟลเดอร์ไปอยู่ที่อื่น = แก้ตัวโฟลเดอร์ด้วย (กติกาของ Unix)
            }
            // ของข้างในทุกชิ้นต้องไม่ยาวเกินหลังย้าย (บนดิสก์เก็บความยาว path ใน 1 ไบต์)
            if self.tree(old).iter().any(|p| p.len() - old.len() + new.len() > MAX_PATH) {
                return Err(FsError::InvalidName);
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
                moved(&mut d.path);
            }
            for f in self.files.iter_mut() {
                moved(&mut f.name);
            }
        }
        self.changed();
        Ok(())
    }

    // ของในโฟลเดอร์นี้ (ชั้นเดียว) โฟลเดอร์ก่อน แล้วเรียงตามชื่อ
    // ไฟล์/โฟลเดอร์ใต้ dir ที่ชื่อมีคำนี้ (ไม่สนตัวใหญ่เล็ก ไม่เอาของที่ซ่อน) คืน (path, เป็นโฟลเดอร์ไหม) ไม่เกิน most
    pub fn search(&self, dir: &str, word: &str, most: usize) -> Vec<(String, bool)> {
        let word = word.to_lowercase();
        let start = if dir.is_empty() { String::new() } else { alloc::format!("{}/", dir) };
        let dirs = self.dirs.iter().map(|d| (d.path.as_str(), true));
        let files = self.files.iter().map(|f| (f.name.as_str(), false));
        dirs.chain(files)
            .filter(|(path, _)| {
                let Some(rest) = path.strip_prefix(start.as_str()) else { return false };
                base_name(path).to_lowercase().contains(&word) && !rest.split('/').any(is_hidden) && self.check(parent(path), R | X).is_ok()
            })
            .take(most)
            .map(|(path, is_dir)| (String::from(path), is_dir))
            .collect()
    }

    pub fn list_dir(&self, dir: &str) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        match mounted(dir) {
            Some(Mount::List) => {
                return crate::fat::names().into_iter().map(|name| Entry::on_fat(name, true, 0)).collect();
            }
            Some(Mount::In(v, inner)) => return crate::fat::with(v, |vol| vol.list(&inner)).unwrap_or_default(),
            None => {}
        }
        if self.check(dir, R | X).is_err() {
            return out; // ดูไม่ได้ (อยากรู้ว่าว่างจริงหรือถูกห้าม ถาม check ก่อน)
        }
        // ดิสก์ FAT ที่เจอ (USB stick ฯลฯ) อยู่ในโฟลเดอร์ mnt ที่รากเสมอ
        if dir.is_empty() && !crate::fat::names().is_empty() && !self.has_dir(MOUNT_DIR) {
            out.push(Entry::on_fat(String::from(MOUNT_DIR), true, crate::fat::names().len()));
        }
        let me = cred();
        for d in self.dirs.iter().filter(|d| parent(&d.path) == dir) {
            // ขนาดของโฟลเดอร์ = จำนวนของข้างในที่มองเห็น (ไม่นับไฟล์ซ่อน) โฟลเดอร์ที่เราดูไม่ได้ = 0
            let shown = if d.meta.allows(&me, R) { self.list_names(&d.path).filter(|n| !is_hidden(n)).count() } else { 0 };
            out.push(Entry { name: String::from(base_name(&d.path)), is_dir: true, size: shown, meta: d.meta });
        }
        for f in self.files.iter().filter(|f| parent(&f.name) == dir) {
            out.push(Entry { name: String::from(base_name(&f.name)), is_dir: false, size: f.data.len(), meta: f.meta });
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
            .map(|d| d.path.as_str())
            .chain(self.files.iter().map(|f| f.name.as_str()))
            .filter(move |p| parent(p) == dir)
            .map(base_name)
    }

    pub fn count_in(&self, dir: &str) -> usize {
        self.dirs.iter().filter(|d| parent(&d.path) == dir).count() + self.files.iter().filter(|f| parent(&f.name) == dir).count()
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
        (self.find(name).is_some() || (!name.is_empty() && self.has_dir(name))) && self.reachable(name, &cred())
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
        None => {
            let fs = FS.lock();
            let data = fs.read(path)?;
            // ก๊อปไฟล์ใหญ่ตอน RAM ใกล้หมด = ทั้งเครื่องล่ม ให้คนขอได้ error แทน
            if data.len() > RESERVE / 16 && crate::heap::free_bytes() < data.len() + RESERVE {
                return Err(FsError::TooBig);
            }
            Ok(Vec::from(data))
        }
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
