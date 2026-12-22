// storage.rs — ที่เก็บไฟล์บนดิสก์: หาว่าใช้ดิสก์ไหน เปิด/สร้าง ext4 บนนั้น และเขียนสิ่งที่เปลี่ยนลงไป
//
// แนวคิด:
// - ไฟล์นี้อยู่ระหว่าง fs.rs (ต้นไม้ของไฟล์ใน RAM) กับ ext4.rs (รูปแบบบนดิสก์)
//   ถึงเวลาบันทึก fs.rs ส่งรายการสิ่งที่เปลี่ยนมา (Changes) ที่นี่เขียนลงดิสก์แล้ว commit ทีเดียว
//   ไฟดับกลางทาง = ได้สภาพก่อนหน้าทั้งชุด ไม่มีครึ่ง ๆ (journal ของ ext4)
// - "ที่เก็บ" เป็นได้สองแบบ:
//     ดิสก์ทั้งลูกที่ว่างเปล่า หรือที่ OS เรา format ไว้เอง (ใช้ใน QEMU กับ disk.img)
//     พาร์ทิชันของเราบนดิสก์ที่มีตารางพาร์ทิชัน: MBR ประเภท 0x7F หรือ GPT ชนิด PART_GUID ด้านล่าง
//     (แผ่น USB ที่สร้างจาก build.ps1 มีพาร์ทิชันนี้ ส่วนพาร์ทิชันอื่นบนดิสก์นั้น เช่น Windows ไม่ถูกแตะ)
//   ext4 ของ Linux เครื่องอื่นเราก็ไม่แตะ (ดูชื่อดิสก์ใน superblock ต้องเป็น "MyRustOS")
// - ดิสก์แบบเดิมของรุ่นก่อน ("MYRUSTFS": ทั้งระบบไฟล์เป็นก้อนเดียว เก็บสองชุดคนละครึ่งดิสก์) เปลี่ยนเป็น ext4 ให้เอง
//   โดยเหลือชุดล่าสุดไว้ในครึ่งหลัง สร้าง ext4 ในครึ่งแรก ตรวจว่าไฟล์ตรงกันทุกไบต์แล้วค่อยเลิกใช้ของเดิม

use crate::disk::{self, Disk, DiskError, SECTOR_SIZE};
use crate::ext4::{self, Attr, Device, Error, Extent, Volume};
use crate::fs::{Changes, Work, SMALL};
use crate::spin::SpinLock;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const CHUNK: usize = 1024 * 1024; // อ่าน/เขียนดิสก์ครั้งละไม่เกิน 1 MB: ระหว่างก้อนงานอื่นแทรกอ่านดิสก์ได้
const STEP: usize = 64 * 1024; // ไฟล์ใหญ่: หาส่วนที่เปลี่ยนทีละเท่านี้

// ช่วงของดิสก์ที่เป็นของเรา sector นับจากต้นช่วง ล้นออกไปพาร์ทิชันอื่นไม่ได้
#[derive(Clone)]
pub struct Part {
    disk: Arc<Disk>,
    start: u64,
    sectors: u64,
    keep: u64, // ระหว่างแปลงดิสก์แบบเดิม: ตั้งแต่ sector นี้ไปคือไฟล์ชุดเดิม ห้ามเขียนเด็ดขาด (0 = ไม่มี)
}

impl Part {
    fn place(&self, sector: u64, bytes: usize) -> Result<u32, Error> {
        if sector + (bytes / SECTOR_SIZE) as u64 > self.sectors {
            return Err(Error::Io);
        }
        u32::try_from(self.start + sector).map_err(|_| Error::Io)
    }
}

fn failed(e: DiskError) -> Error {
    serial_println!("disk: {}", e.message());
    Error::Io
}

impl Device for Part {
    fn read(&self, sector: u64, data: &mut [u8]) -> Result<(), Error> {
        let at = self.place(sector, data.len())?;
        for (i, part) in data.chunks_mut(CHUNK).enumerate() {
            self.disk.read_sectors(at + (i * CHUNK / SECTOR_SIZE) as u32, part).map_err(failed)?;
        }
        Ok(())
    }

    fn write(&self, sector: u64, data: &[u8]) -> Result<(), Error> {
        let at = self.place(sector, data.len())?;
        // ด่านสุดท้าย ไม่ว่าโค้ดข้างบนจะมีบั๊กอะไร: ของเดิมและหัวของมันต้องรอดจนกว่าจะตรวจของใหม่เสร็จ
        if self.keep != 0 && (sector + (data.len() / SECTOR_SIZE) as u64 > self.keep || sector == 0 && !data.starts_with(OLD_MAGIC)) {
            serial_println!("disk: stopped a write into the old files (sector {})", sector);
            return Err(Error::Io);
        }
        for (i, part) in data.chunks(CHUNK).enumerate() {
            self.disk.write_sectors(at + (i * CHUNK / SECTOR_SIZE) as u32, part).map_err(failed)?;
        }
        Ok(())
    }

    fn flush(&self) -> Result<(), Error> {
        self.disk.flush().map_err(failed)
    }
}

// ข้อมูลสรุปสำหรับคำสั่ง df
#[derive(Clone)]
pub struct Info {
    pub disk_bytes: u64,
    pub place: String,
    pub capacity: usize,
    pub used: usize,
    pub generation: u64, // บันทึกไปแล้วกี่ครั้งตั้งแต่เปิดเครื่อง
}

static VOLUME: SpinLock<Option<Volume<Part>>> = SpinLock::new(None); // ถือตลอดที่กำลังเขียน
// ทางอ่านเนื้อไฟล์: แยกจาก VOLUME อ่านได้แม้กำลังบันทึกอยู่ (ดิสก์, ขนาด block)
static READER: SpinLock<Option<(Part, usize)>> = SpinLock::new(None);
// สำเนาของข้อมูลสรุป: desktop (df, Files, Settings) ถามได้ทันทีแม้กำลังเขียนดิสก์อยู่ ไม่งั้นจอค้างจนเขียนเสร็จ
static INFO: SpinLock<Option<Info>> = SpinLock::new(None);
static FREE: AtomicU64 = AtomicU64::new(u64::MAX); // ไบต์ว่าง (MAX = ไม่มีดิสก์)
static READY: AtomicBool = AtomicBool::new(false); // บันทึกลงดิสก์ได้
static CLOSED: AtomicBool = AtomicBool::new(true); // บนดิสก์จดว่าปิดเรียบร้อยแล้ว
static PROBLEM: SpinLock<Option<&'static str>> = SpinLock::new(None);

pub fn ready() -> bool {
    READY.load(Ordering::Relaxed)
}

pub fn free() -> Option<u64> {
    Some(FREE.load(Ordering::Relaxed)).filter(|&n| n != u64::MAX)
}

pub fn info() -> Option<Info> {
    INFO.lock().clone()
}

// มีดิสก์แต่ใช้ไม่ได้ เพราะอะไร (ให้คำสั่ง df และ Settings บอกผู้ใช้)
pub fn problem() -> Option<&'static str> {
    *PROBLEM.lock()
}

// เลิกใช้ดิสก์นี้: ไฟล์อยู่ใน RAM อย่างเดียว ไม่เขียนอะไรลงดิสก์อีก
pub fn give_up(why: &'static str) {
    READY.store(false, Ordering::Relaxed);
    FREE.store(u64::MAX, Ordering::Relaxed);
    *INFO.lock() = None;
    *VOLUME.lock() = None;
    *PROBLEM.lock() = Some(why);
}

pub fn with_volume<R>(work: impl FnOnce(&mut Volume<Part>) -> R) -> Option<R> {
    VOLUME.lock().as_mut().map(work)
}

// เปิดดิสก์เดิมใหม่จากศูนย์ (ไม่ใช้อะไรที่จำไว้) เพื่ออ่านกลับมาตรวจ
pub fn with_volume_again<R>(work: impl FnOnce(&mut Volume<Part>) -> R) -> Option<R> {
    let part = READER.lock().as_ref()?.0.clone();
    let sectors = part.sectors;
    Volume::mount(part, sectors).ok().as_mut().map(work)
}

// อ่านเนื้อไฟล์ตามที่อยู่บนดิสก์
pub fn read(extents: &[Extent], from: u64, out: &mut [u8]) -> Result<(), Error> {
    if extents.is_empty() {
        out.fill(0);
        return Ok(());
    }
    let (part, bs) = READER.lock().clone().ok_or(Error::Io)?;
    Volume::read_extents(&part, bs, extents, from, out)
}

fn publish(v: &Volume<Part>) {
    // กันไว้ให้โครงสร้าง (โฟลเดอร์ ต้นไม้ของ extent) ไม่ให้ไฟล์กินจนหยดสุดท้าย
    let spare = (v.total_bytes() / 100).clamp(256 << 10, 16 << 20);
    let free = if v.free_inodes() < 64 { 0 } else { v.free_bytes().saturating_sub(spare) };
    FREE.store(free, Ordering::Relaxed);
    if let Some(info) = INFO.lock().as_mut() {
        info.capacity = v.total_bytes() as usize;
        info.used = (v.total_bytes() - v.free_bytes()) as usize;
        info.generation = v.commits;
    }
}

fn now() -> u32 {
    crate::tls::unix_now() as u32
}

// ---------- บันทึก ----------

// เขียนสิ่งที่เปลี่ยนทั้งชุด คืน (ไบต์ของเนื้อไฟล์ที่เขียนจริง, ที่อยู่ใหม่ของไฟล์แต่ละตัวใน changes.nodes)
// ผิดพลาด = ทิ้งที่ทำค้างไว้ กลับไปสภาพล่าสุดบนดิสก์ คนเรียกส่งชุดเดิมมาใหม่ได้
#[allow(clippy::type_complexity)]
pub fn save(changes: &mut Changes) -> Result<(u64, Vec<Option<Vec<Extent>>>), Error> {
    let mut guard = VOLUME.lock();
    let v = guard.as_mut().ok_or(Error::Io)?;
    let result = (|| {
        if CLOSED.load(Ordering::Relaxed) {
            v.set_in_use(true, now())?;
            CLOSED.store(false, Ordering::Relaxed);
        }
        apply(v, changes)
    })();
    match result {
        Ok(done) => {
            publish(v);
            Ok(done)
        }
        Err(e) => {
            changes.nodes.iter_mut().for_each(|c| if !changes.inos.contains_key(&c.id) { c.ino = 0 });
            let part = v.dev.clone();
            let sectors = part.sectors;
            if let Ok(again) = Volume::mount(part, sectors) {
                *v = again;
            }
            Err(e)
        }
    }
}

#[allow(clippy::type_complexity)]
fn apply(v: &mut Volume<Part>, changes: &mut Changes) -> Result<(u64, Vec<Option<Vec<Extent>>>), Error> {
    let (bs, now) = (v.block_size(), now());
    let mut inos = changes.inos.clone();
    let parents: BTreeMap<u64, u64> = changes.names.iter().filter_map(|n| n.child.map(|(id, _)| (id, n.dir))).collect();
    let above = |inos: &BTreeMap<u64, u32>, id: u64| parents.get(&id).and_then(|dir| inos.get(dir)).copied().unwrap_or(ext4::ROOT);
    // 1) ของใหม่ทุกชิ้นได้เลข inode (แม่ถูกสร้างก่อนลูก เลขใน RAM จึงเรียงถูกอยู่แล้ว)
    let mut fresh = BTreeSet::new();
    for c in changes.nodes.iter_mut().filter(|c| c.ino == 0) {
        c.ino = v.new_inode(above(&inos, c.id), &c.attr)?;
        inos.insert(c.id, c.ino);
        fresh.insert(c.id);
    }
    // 2) เนื้อหา: ไฟล์ลง block ว่างก่อนเสมอ ของเดิมบนดิสก์ยังครบจนกว่าจะ commit
    let mut written = 0;
    let mut places = Vec::with_capacity(changes.nodes.len());
    let mut batch = Batch { start: 0, data: Vec::new() };
    for c in &changes.nodes {
        let mut place = None;
        match &c.work {
            Work::File { data, base, extents } => {
                let blocks = data.len().div_ceil(bs) as u32;
                // แตกเป็นหลายท่อนเกินไป: เขียนใหม่ทั้งไฟล์ให้ติดกัน จะได้อ่านเร็ว
                let scattered = extents.len() as u32 > 8 + blocks / 512;
                let changed = match base {
                    Some(base) if !scattered && data.len() > SMALL => different(base, data, bs),
                    _ if blocks == 0 => Vec::new(),
                    _ => alloc::vec![0..blocks],
                };
                let (new, writes) = v.replace(extents, &changed, blocks)?;
                for (logical, start, len) in writes {
                    batch.put(&v.dev, bs, data, logical, start, len)?;
                    written += len as u64 * bs as u64;
                }
                v.set_extents(c.ino, &c.attr, &new)?;
                place = Some(new);
            }
            Work::Link(target) => v.write_link(c.ino, &c.attr, target)?,
            Work::Dir if fresh.contains(&c.id) => v.init_dir(c.ino, above(&inos, c.id), &c.attr)?,
            _ => {}
        }
        places.push(place);
        if v.is_large() {
            batch.flush(&v.dev, bs)?; // เนื้อต้องลงดิสก์ก่อน commit ที่ชี้มาหามันเสมอ
            v.commit(now)?;
        }
    }
    batch.flush(&v.dev, bs)?;
    // 3) ชื่อ: ใส่ก่อนลบ ถ้าต้องแบ่งเป็นหลาย commit จะไม่มีจังหวะที่ไฟล์ไม่มีชื่อเลย
    let ino_of = |id: u64| inos.get(&id).copied().ok_or(Error::Damaged("a file without a number"));
    for n in &changes.names {
        let Some((child, kind)) = n.child else { continue };
        let (dir, ino) = (ino_of(n.dir)?, ino_of(child)?);
        if !fresh.contains(&n.dir) {
            match v.lookup(dir, &n.name)? {
                Some(there) if there == ino => continue,
                Some(_) => v.remove_entry(dir, &n.name)?,
                None => {}
            }
        }
        v.add_entry(dir, &n.name, ino, kind)?;
        if kind == ext4::DIR && !fresh.contains(&child) {
            v.set_parent(ino, dir)?;
        }
        step(v, now)?;
    }
    for n in changes.names.iter().filter(|n| n.child.is_none() && !fresh.contains(&n.dir)) {
        let dir = ino_of(n.dir)?;
        if v.lookup(dir, &n.name)?.is_some() {
            v.remove_entry(dir, &n.name)?;
        }
        step(v, now)?;
    }
    // 4) ของที่ลบ คืนที่ให้ดิสก์
    for &ino in &changes.dead {
        if v.attr(ino)?.mode != 0 {
            v.free_inode(ino, now)?;
        }
        step(v, now)?;
    }
    // 5) เจ้าของ สิทธิ์ เวลา จำนวนชื่อ
    for c in &changes.nodes {
        match c.work {
            Work::Dir => {
                let size = v.attr(c.ino)?.size; // โฟลเดอร์: ขนาดคือจำนวน block ของรายชื่อ ซึ่งขั้น 3 เพิ่งแก้
                v.set_attr(c.ino, &Attr { size, ..c.attr })?;
            }
            Work::Attr => v.set_attr(c.ino, &c.attr)?,
            _ => {}
        }
    }
    v.commit(now)?;
    Ok((written, places))
}

// รวมไฟล์เล็กที่ได้ block ต่อกันเป็นการเขียนครั้งเดียว (ดิสก์ช้าที่จำนวนครั้ง ไม่ใช่จำนวนไบต์)
struct Batch {
    start: u64, // block แรกบนดิสก์
    data: Vec<u8>,
}

impl Batch {
    fn put(&mut self, dev: &Part, bs: usize, file: &[u8], logical: u32, start: u64, len: u32) -> Result<(), Error> {
        let bytes = len as usize * bs;
        if bytes > CHUNK / 2 {
            return Volume::write_run(dev, bs, file, logical, start, len); // ใหญ่อยู่แล้ว: เขียนตรง ไม่ต้องก๊อป
        }
        if start != self.start + (self.data.len() / bs) as u64 || self.data.len() + bytes > CHUNK {
            self.flush(dev, bs)?;
        }
        if self.data.is_empty() {
            self.start = start;
        }
        let from = logical as usize * bs;
        let end = self.data.len() + bytes;
        self.data.extend_from_slice(&file[from..(from + bytes).min(file.len())]);
        self.data.resize(end, 0); // ท้ายไฟล์เติมศูนย์ให้เต็ม block
        Ok(())
    }

    fn flush(&mut self, dev: &Part, bs: usize) -> Result<(), Error> {
        if !self.data.is_empty() {
            if self.start == 0 {
                return Err(Error::Damaged("a file in block 0")); // block 0 เป็นของโครงสร้างเสมอ
            }
            dev.write(self.start * (bs / SECTOR_SIZE) as u64, &self.data)?;
            self.data.clear();
        }
        Ok(())
    }
}

// ชุดใหญ่มาก (เช่นลงแอปหลายหมื่นไฟล์): commit เป็นช่วง ๆ ก่อนล้น journal
fn step(v: &mut Volume<Part>, now: u32) -> Result<(), Error> {
    if v.is_large() { v.commit(now) } else { Ok(()) }
}

// ช่วง block ที่เนื้อต่างจากบนดิสก์ (เทียบใน RAM: เร็วระดับหลาย GB ต่อวินาที)
fn different(old: &[u8], new: &[u8], bs: usize) -> Vec<Range<u32>> {
    let mut out: Vec<Range<u32>> = Vec::new();
    for from in (0..new.len()).step_by(STEP) {
        let to = (from + STEP).min(new.len());
        // ท้ายไฟล์เก่าในก้อนนี้: หลังมันบนดิสก์เป็นศูนย์แค่ถึงสุด block จึงถือว่าเปลี่ยนไว้ก่อน
        if old.get(from..to) == Some(&new[from..to]) && (to < new.len() || old.len() == new.len()) {
            continue;
        }
        let (a, b) = ((from / bs) as u32, to.div_ceil(bs) as u32);
        match out.last_mut() {
            Some(last) if last.end == a => last.end = b,
            _ => out.push(a..b),
        }
    }
    out
}

// ก่อนปิดเครื่อง: จดบนดิสก์ว่าปิดเรียบร้อย (Linux เปิดต่อได้เลยไม่ต้องกู้)
pub fn close() -> bool {
    match VOLUME.lock().as_mut() {
        Some(v) if READY.load(Ordering::Relaxed) && !CLOSED.load(Ordering::Relaxed) => {
            let good = v.set_in_use(false, now()).is_ok();
            CLOSED.store(good, Ordering::Relaxed);
            good
        }
        _ => true,
    }
}

// ---------- เปิดดิสก์ตอนบูต ----------

pub enum Mounted {
    Fresh,                    // ดิสก์ใหม่ เพิ่ง format: ต้องสร้างไฟล์ตัวอย่าง
    Loaded,                   // ext4 ของเรา (with_volume อ่านต่อได้)
    Old(Reader, Conversion),  // แบบเดิมของรุ่นก่อน: อ่านไฟล์แล้วแปลง
    Unusable(&'static str),   // ใช้ดิสก์ไม่ได้ (ไม่มี หรือเป็นของระบบอื่น) ไฟล์อยู่ใน RAM
}

// อ่านตัวเลข 4 ไบต์แบบ little endian จาก slice
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

// MBR ประเภท 0x7F = "Alternative OS Development" (สงวนไว้ให้ OS ทดลองแบบเรา)
const MBR_TYPE: u8 = 0x7F;
// GPT ชนิดพาร์ทิชันของเรา (GUID สุ่มขึ้นมาเอง เขียนแบบไบต์ตามที่อยู่บนดิสก์)
// = 5259534D-4F59-5253-8000-4D59525553544F ("MYRUSTOS" ปน)
pub const PART_GUID: [u8; 16] = [0x4D, 0x53, 0x59, 0x52, 0x59, 0x4F, 0x53, 0x52, 0x80, 0x00, 0x4D, 0x59, 0x52, 0x55, 0x53, 0x54];

// หาที่เก็บบนดิสก์ลูกหนึ่ง: คืน (sector เริ่ม, ขนาด, ชื่อพาร์ทิชัน) None = ทั้งลูก
fn find_partition(disk: &Disk) -> Option<(u32, u32, u32)> {
    let mut mbr = [0u8; SECTOR_SIZE];
    disk.read_sectors(0, &mut mbr).ok()?;
    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return None;
    }
    // ตาราง MBR: 4 รายการ x 16 ไบต์ ที่ไบต์ 446 (ไบต์ 4 = ประเภท, 8 = sector เริ่ม, 12 = จำนวน)
    let mut gpt = false;
    for i in 0..4 {
        let e = &mbr[446 + i * 16..446 + (i + 1) * 16];
        if e[4] == 0xEE {
            gpt = true; // MBR ป้องกันของ GPT: ตารางจริงอยู่ที่ sector 1
        }
        if e[4] == MBR_TYPE {
            return Some((u32_at(e, 8), u32_at(e, 12), i as u32 + 1));
        }
    }
    if !gpt {
        return None;
    }
    // หัว GPT (sector 1): "EFI PART", ไบต์ 72 = sector เริ่มของตาราง, 80 = จำนวนรายการ, 84 = ขนาดแต่ละรายการ
    let mut header = [0u8; SECTOR_SIZE];
    disk.read_sectors(1, &mut header).ok()?;
    if &header[0..8] != b"EFI PART" {
        return None;
    }
    let table = u32_at(&header, 72);
    let count = u32_at(&header, 80).min(128) as usize;
    let size = u32_at(&header, 84) as usize;
    if size < 128 || size > SECTOR_SIZE || SECTOR_SIZE % size != 0 {
        return None;
    }
    let per_sector = SECTOR_SIZE / size;
    let mut sector = [0u8; SECTOR_SIZE];
    for i in 0..count {
        if i % per_sector == 0 {
            disk.read_sectors(table + (i / per_sector) as u32, &mut sector).ok()?;
        }
        let e = &sector[(i % per_sector) * size..(i % per_sector + 1) * size];
        if e[0..16] == PART_GUID {
            // ไบต์ 32 = sector แรก, 40 = sector สุดท้าย (64 บิต เราใช้แค่ 32 บิตล่าง)
            let first = u32_at(e, 32);
            let last = u32_at(e, 40);
            return Some((first, last.saturating_sub(first) + 1, i as u32 + 1));
        }
    }
    None
}

// ไล่ดิสก์ทุกลูก ใช้ลูกแรกที่เป็นของเรา (ext4 ของเรา, แบบเดิม, ว่างเปล่า หรือมีพาร์ทิชันของเรา)
pub fn mount() -> Mounted {
    let disks = disk::detect_all();
    if disks.is_empty() {
        return Mounted::Unusable("no disk found");
    }
    for disk in disks {
        let name = disk.name();
        let (start, sectors, place, own) = match find_partition(&disk) {
            Some((start, sectors, n)) => (start, sectors, alloc::format!("{}, partition {}", name, n), true),
            None => (0, disk.sectors(), name, false),
        };
        if start as u64 + sectors as u64 > disk.sectors() as u64 {
            continue; // ตารางพาร์ทิชันเพี้ยน
        }
        let part = Part { disk, start: start as u64, sectors: sectors as u64, keep: 0 };
        if let Some(result) = open_part(part, own, &place) {
            if !matches!(result, Mounted::Unusable(_)) {
                serial_println!("disk: using {}", place);
            }
            return result;
        }
    }
    let why = "the disk belongs to another system (e.g. Windows), so it is left untouched"; // ไม่มีลูกไหนเป็นของเรา
    *PROBLEM.lock() = Some(why);
    Mounted::Unusable(why)
}

// ใช้ที่เก็บนี้ได้ไหม (None = ของระบบอื่น) own = เป็นพาร์ทิชันชนิดของเรา
fn open_part(part: Part, own: bool, place: &str) -> Option<Mounted> {
    let mut first = [0u8; 34 * SECTOR_SIZE];
    part.read(0, &mut first).ok()?; // อ่านไม่ได้ = ไม่แน่ใจ = ไม่แตะ
    let bad = |why: &'static str| {
        *PROBLEM.lock() = Some(why);
        Some(Mounted::Unusable(why))
    };
    // 1) แบบเดิม
    if first.starts_with(OLD_MAGIC) {
        let Some((reader, conversion)) = Conversion::find(&part, &first, place) else { return bad("all saved data on the disk is damaged") };
        if reader.left + 64 * CHUNK > crate::heap::free_bytes() {
            return bad("the files on the disk do not fit in the memory of this computer");
        }
        return Some(Mounted::Old(reader, conversion));
    }
    // 2) ext4: ดูชื่อดิสก์ก่อนเปิด เพราะการเปิด (เล่น journal ซ้ำ) เขียนลงดิสก์ได้
    let head = &first[1024..2048];
    if head[0x38..0x3A] == [0x53, 0xEF] && (own || &head[0x78..0x81] == b"MyRustOS\0") {
        let sectors = part.sectors;
        return match Volume::mount(part, sectors) {
            Ok(v) if v.is_read_only() => bad("this ext4 disk uses features we can't write"),
            Ok(v) => {
                start_using(v, place);
                Some(Mounted::Loaded)
            }
            Err(e) => {
                serial_println!("disk: {:?}", e);
                bad("the disk is damaged, run e2fsck on it in Linux")
            }
        };
    }
    // 3) ว่างเปล่าจริง: 34 sector แรกเป็นศูนย์ทั้งหมด (MBR, ตาราง GPT, boot sector ของระบบไฟล์ทุกแบบอยู่ในช่วงนี้)
    // บนเครื่องจริงดิสก์อาจเป็นของ Windows/Linux ถ้าเขียนทับ = ข้อมูลหายทั้งลูก
    if first.iter().any(|&b| b != 0) {
        return None;
    }
    let sectors = part.sectors;
    match Volume::format(part, sectors, now(), new_uuid(), None) {
        Ok(v) => {
            start_using(v, place);
            Some(Mounted::Fresh)
        }
        Err(e) => {
            serial_println!("disk: {:?}", e);
            bad("could not make a file system on the disk")
        }
    }
}

fn new_uuid() -> [u8; 16] {
    let mut id = [0u8; 16];
    crate::random::fill(&mut id);
    id[6] = id[6] & 0x0F | 0x40; // UUID รุ่น 4 = สุ่ม
    id[8] = id[8] & 0x3F | 0x80;
    id
}

fn start_using(v: Volume<Part>, place: &str) {
    *READER.lock() = Some((v.dev.clone(), v.block_size()));
    *INFO.lock() = Some(Info { disk_bytes: v.dev.sectors * SECTOR_SIZE as u64, place: String::from(place), capacity: 0, used: 0, generation: 0 });
    publish(&v);
    *VOLUME.lock() = Some(v);
    CLOSED.store(true, Ordering::Relaxed); // บันทึกครั้งแรกจะจดเองว่ากำลังใช้
    READY.store(true, Ordering::Relaxed);
}

// ---------- ดิสก์แบบเดิม ----------
// sector 0 = "MYRUSTFS", รุ่น, ครึ่งที่ใช้อยู่, นับครั้ง, แล้ว (ความยาว, checksum) ของครึ่ง A และ B
// sector 1 = ครึ่ง A, sector 1 + ครึ่งหนึ่ง = ครึ่ง B

const OLD_MAGIC: &[u8; 8] = b"MYRUSTFS";

// FNV-1a: สูตร checksum แบบง่าย ไล่ทุกไบต์ XOR แล้วคูณด้วยเลขเฉพาะ
fn checksum(mut hash: u32, data: &[u8]) -> u32 {
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193); // wrapping_mul = คูณแล้วล้นได้ (ไม่ panic)
    }
    hash
}

pub struct Conversion {
    part: Part,
    place: String,
    half: u64,   // จำนวน sector ของแต่ละครึ่ง
    active: u64, // ชุดล่าสุดที่อ่านได้อยู่ครึ่งไหน
    length: usize,
    head: [u8; SECTOR_SIZE],
}

impl Conversion {
    fn find(part: &Part, first: &[u8], place: &str) -> Option<(Reader, Conversion)> {
        if u32_at(first, 8) != 2 {
            return None;
        }
        let half = part.sectors.saturating_sub(1) / 2;
        let newest = u32_at(first, 12).min(1) as usize;
        for side in [newest, 1 - newest] {
            let (length, sum) = (u32_at(first, 20 + side * 8) as usize, u32_at(first, 24 + side * 8));
            if length == 0 || length as u64 > half * SECTOR_SIZE as u64 {
                continue;
            }
            // รอบแรกอ่านผ่าน ๆ เพื่อตรวจ รอบสอง (คนเรียก) ค่อยอ่านเอาไฟล์จริง
            let reader = || Reader { part: part.clone(), next: 1 + side as u64 * half, left: length, buffer: Vec::new(), at: 0 };
            let mut check = reader();
            let mut hash = 0x811C_9DC5;
            while check.left > 0 && check.fill().is_some() {
                hash = checksum(hash, &check.buffer);
            }
            if check.left == 0 && hash == sum {
                if side != newest {
                    serial_println!("disk: latest save was damaged, using the save before it");
                }
                let head = first[..SECTOR_SIZE].try_into().ok()?;
                return Some((reader(), Conversion { part: part.clone(), place: String::from(place), half, active: side as u64, length, head }));
            }
        }
        None
    }

    // สร้าง ext4 ในครึ่งแรก (ไฟล์ทั้งหมดต้องใช้ need ไบต์) ชุดล่าสุดต้องอยู่ครึ่งหลังก่อน
    pub fn begin(&self, need: u64) -> Result<(), &'static str> {
        let io = |_| "the disk could not be written";
        let edge = 1 + self.half;
        // ประมาณโครงสร้างของ ext4: ตาราง inode + journal ราว 1 ใน 8 ของดิสก์เล็ก ดิสก์ใหญ่น้อยกว่านั้น
        let total = self.part.sectors * SECTOR_SIZE as u64;
        let overhead = (total / 64).clamp(1 << 20, 64 << 20) + total / 16 + (2 << 20);
        if need + overhead > self.half * SECTOR_SIZE as u64 {
            return Err("the disk is too full to change it to ext4, make it bigger with grow-disk.ps1");
        }
        if self.active == 0 {
            let mut copy = Reader { part: self.part.clone(), next: 1, left: self.length, buffer: Vec::new(), at: 0 };
            let mut to = edge;
            while copy.left > 0 {
                copy.fill().ok_or("the disk could not be read")?;
                copy.buffer.resize(copy.buffer.len().next_multiple_of(SECTOR_SIZE), 0);
                self.part.write(to, &copy.buffer).map_err(io)?;
                to += (copy.buffer.len() / SECTOR_SIZE) as u64;
            }
            self.part.flush().map_err(io)?;
            let mut head = self.head;
            head[12..16].copy_from_slice(&1u32.to_le_bytes());
            head.copy_within(20..28, 28); // (ความยาว, checksum) ของ A → B
            self.part.write(0, &head).map_err(io)?;
            self.part.flush().map_err(io)?;
        }
        let v = Volume::format(Part { keep: edge, ..self.part.clone() }, self.part.sectors, now(), new_uuid(), Some(edge)).map_err(|e| {
            serial_println!("disk: {:?}", e);
            "could not make ext4 on the disk"
        })?;
        start_using(v, &self.place);
        Ok(())
    }

    // ตรวจแล้วว่าไฟล์ครบ: ลบหัวแบบเดิม (จากวินาทีนี้ดิสก์เป็น ext4) แล้วเปิดให้ใช้ทั้งดิสก์
    pub fn finish(&self) -> bool {
        let done = self.part.write(0, &[0u8; SECTOR_SIZE]).and_then(|_| self.part.flush());
        let good = done.is_ok() && with_volume(|v| { v.dev.keep = 0; let good = v.open_up(now()).is_ok(); publish(v); good }).unwrap_or(false);
        // บันทึกหนึ่งครั้งแล้วดูว่าหัวเก่าไม่กลับมา (superblock อยู่ block เดียวกับมัน)
        let clean = with_volume(|v| v.set_in_use(true, now()).is_ok()).unwrap_or(false);
        let mut first = [0u8; SECTOR_SIZE];
        good && clean && self.part.read(0, &mut first).is_ok() && first == [0u8; SECTOR_SIZE]
    }
}

// อ่านข้อมูลแบบเดิมทีละท่อน ไม่ต้องมีทั้งก้อนใน RAM
pub struct Reader {
    part: Part,
    next: u64,   // sector ถัดไปบนดิสก์
    left: usize, // ไบต์ที่ยังไม่ได้อ่านจากดิสก์
    buffer: Vec<u8>,
    at: usize, // ใช้ใน buffer ไปถึงไหนแล้ว
}

impl Reader {
    fn fill(&mut self) -> Option<()> {
        let n = self.left.min(CHUNK);
        self.buffer.resize(n.div_ceil(SECTOR_SIZE) * SECTOR_SIZE, 0);
        self.part.read(self.next, &mut self.buffer).ok()?;
        self.next += (self.buffer.len() / SECTOR_SIZE) as u64;
        self.buffer.truncate(n);
        self.left -= n;
        self.at = 0;
        Some(())
    }

    pub fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        if n > self.left + self.buffer.len() - self.at {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            if self.at == self.buffer.len() {
                self.fill()?;
            }
            let part = (n - out.len()).min(self.buffer.len() - self.at);
            out.extend_from_slice(&self.buffer[self.at..self.at + part]);
            self.at += part;
        }
        Some(out)
    }
}
