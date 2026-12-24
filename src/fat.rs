// fat.rs — ระบบไฟล์ FAT (FAT12/16/32) แบบที่ USB stick, การ์ด SD และพาร์ทิชัน EFI ใช้กัน
//
// แนวคิด OS:
// - FAT แบ่งพื้นที่ข้อมูลเป็น "cluster" (ก้อนละหลาย sector) ไฟล์หนึ่งใช้หลาย cluster ต่อกันเป็นโซ่
//   "ตาราง FAT" บอกว่า cluster นี้ต่อไปที่ cluster ไหน (เหมือน linked list ที่เก็บบนดิสก์)
//   ค่า 0 = ว่าง, ค่าสูงสุด (EOC) = จบไฟล์
// - โฟลเดอร์ก็เป็นไฟล์ชนิดหนึ่ง ข้างในเป็นรายการละ 32 ไบต์: ชื่อ 8.3, ชนิด, cluster แรก, ขนาด
//   ชื่อยาว (เช่น "My Photo.jpg") เก็บในรายการพิเศษ (LFN) ที่วางก่อนรายการจริง ทีละ 13 ตัวอักษร UTF-16
// - FAT12/16 โฟลเดอร์รากอยู่ในพื้นที่ตายตัวหลังตาราง FAT ส่วน FAT32 รากเป็นโซ่ cluster ธรรมดา
// - ชนิด FAT ตัดสินจาก "จำนวน cluster" (ตามสเปกของ Microsoft) ไม่ใช่จากข้อความในบูตเซกเตอร์
//
// ความปลอดภัย: ดิสก์ของคนอื่นห้ามพัง
// - ทุก volume เริ่มแบบอ่านอย่างเดียว ต้องสั่ง `mount -w ชื่อ` เองถึงเขียนได้
// - ไม่ยอมให้เขียนเลยถ้าเป็นพาร์ทิชัน EFI (มีตัวบูตของระบบ) หรืออยู่บนดิสก์ที่มี Windows (NTFS)
// - ลำดับการเขียน: จอง cluster ในตาราง → เขียนข้อมูล → เขียนรายการในโฟลเดอร์เป็นอย่างสุดท้าย
//   ไฟดับกลางคัน = เสียแค่ cluster ที่จองค้างไว้ (Windows chkdsk เก็บคืนได้) ไฟล์อื่นไม่พัง

use crate::disk::{Disk, SECTOR_SIZE};
use crate::fs::{Entry, FsError};
use crate::spin::SpinLock;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Fat12,
    Fat16,
    Fat32,
    ExFat, // ส่วนที่ต่างอยู่ใน exfat.rs
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Fat12 => "FAT12",
            Kind::Fat16 => "FAT16",
            Kind::Fat32 => "FAT32",
            Kind::ExFat => "exFAT",
        }
    }
}

const ATTR_READ_ONLY: u8 = 0x01;
const ATTR_HIDDEN: u8 = 0x02;
const ATTR_SYSTEM: u8 = 0x04;
const ATTR_LABEL: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LONG: u8 = 0x0F; // read-only + hidden + system + label พร้อมกัน = รายการชื่อยาว

#[path = "exfat.rs"]
mod exfat;

pub struct Volume {
    pub name: String,  // ชื่อใต้ /mnt
    pub label: String, // ชื่อที่ตั้งไว้ตอนฟอร์แมต
    pub place: String, // ดิสก์ไหน พาร์ทิชันไหน
    pub kind: Kind,
    pub writable: bool,           // ผู้ใช้สั่ง mount -w แล้ว
    pub no_write: Option<&'static str>, // เหตุผลที่ห้ามเขียนเด็ดขาด
    gone: bool, // ไดรฟ์ถูกถอดไปแล้ว (เก็บช่องไว้: ที่อื่นอ้างถึง volume ด้วยลำดับ ลบออกแล้วลำดับจะเลื่อนไปโดนอันอื่น)
    disk: Arc<Disk>,
    start: u32, // sector แรกของพาร์ทิชันบนดิสก์
    sectors: u32, // จำนวน sector ทั้งหมดของพาร์ทิชัน
    cluster_sectors: u32,
    fat_start: u32, // นับจากต้นพาร์ทิชัน
    fat_sectors: u32,
    fats: u32,
    root_start: u32, // FAT12/16: โฟลเดอร์รากแบบตายตัว
    root_sectors: u32,
    root_cluster: u32, // FAT32
    data_start: u32,
    pub clusters: u32,
    fsinfo: u32, // FAT32: sector ของ FSInfo (0 = ไม่มี)
    fsinfo_cleared: bool,
    next_free: u32, // เริ่มหา cluster ว่างจากตรงนี้ (ไม่ต้องไล่จากต้นทุกครั้ง)
    ex: Option<exfat::ExFat>, // เฉพาะ exFAT
    cache: Option<(u32, Vec<u8>)>, // ตาราง FAT 2 sector ล่าสุดที่อ่าน (sector แรก, ข้อมูล)
}

pub static VOLUMES: SpinLock<Vec<Volume>> = SpinLock::new(Vec::new());

fn u16_at(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn put16(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn io<T>(result: Result<T, crate::disk::DiskError>) -> Result<T, FsError> {
    result.map_err(|_| FsError::DiskIo)
}

// ---------- หา volume FAT ในดิสก์ทุกลูก ----------

// ชนิดพาร์ทิชัน GPT ที่สนใจ (ไบต์ตามที่อยู่บนดิสก์)
const GPT_ESP: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];

struct Part {
    start: u32,
    sectors: u32,
    number: u32,
    esp: bool,
}

// รายการพาร์ทิชันของดิสก์ (MBR หรือ GPT) ไม่มีตาราง = ทั้งลูกเป็นพาร์ทิชันเดียว (USB stick บางอันเป็นแบบนี้)
fn partitions(disk: &Disk) -> Vec<Part> {
    let mut out = Vec::new();
    let mut mbr = [0u8; SECTOR_SIZE];
    if disk.read_sectors(0, &mut mbr).is_err() {
        return out;
    }
    let whole = Part { start: 0, sectors: disk.sectors(), number: 0, esp: false };
    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return out;
    }
    // บูตเซกเตอร์ FAT ที่ sector 0 เลย (ไม่มีตารางพาร์ทิชัน): มีคำว่า FAT ที่ตำแหน่ง 54 หรือ 82
    if &mbr[54..57] == b"FAT" || &mbr[82..87] == b"FAT32" {
        out.push(whole);
        return out;
    }
    let mut gpt = false;
    for i in 0..4 {
        let e = &mbr[446 + i * 16..446 + (i + 1) * 16];
        match e[4] {
            0 => {}
            0xEE => gpt = true,
            0x05 | 0x0F | 0x85 => {} // extended partition: ยังไม่ไล่ (ส่วนใหญ่ไม่มีบน USB)
            t => out.push(Part { start: u32_at(e, 8), sectors: u32_at(e, 12), number: i as u32 + 1, esp: t == 0xEF }),
        }
    }
    if !gpt {
        return out;
    }
    out.clear();
    let mut header = [0u8; SECTOR_SIZE];
    if disk.read_sectors(1, &mut header).is_err() || &header[0..8] != b"EFI PART" {
        return out;
    }
    let table = u32_at(&header, 72);
    let count = u32_at(&header, 80).min(128) as usize;
    let size = u32_at(&header, 84) as usize;
    if size < 128 || size > SECTOR_SIZE || SECTOR_SIZE % size != 0 {
        return out;
    }
    let per = SECTOR_SIZE / size;
    let mut sector = [0u8; SECTOR_SIZE];
    for i in 0..count {
        if i % per == 0 && disk.read_sectors(table + (i / per) as u32, &mut sector).is_err() {
            break;
        }
        let e = &sector[(i % per) * size..(i % per + 1) * size];
        if e[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first = u32_at(e, 32);
        let last = u32_at(e, 40);
        out.push(Part { start: first, sectors: last.saturating_sub(first) + 1, number: i as u32 + 1, esp: e[0..16] == GPT_ESP });
    }
    out
}

// ไล่ทุกดิสก์ หาพาร์ทิชัน FAT ทุกอัน (เรียกตอนบูต หลังเปิดดิสก์ของเราแล้ว)
pub fn scan(disks: &[Arc<Disk>]) {
    let mut found = Vec::new();
    for disk in disks {
        let parts = partitions(disk);
        // ดิสก์นี้มี Windows ไหม: ดูว่ามีพาร์ทิชันไหนเป็น NTFS หรือ NTFS ที่เข้ารหัสด้วย BitLocker
        let mut windows = false;
        for p in &parts {
            let mut boot = [0u8; SECTOR_SIZE];
            if disk.read_sectors(p.start, &mut boot).is_ok() && [b"NTFS    ", b"-FVE-FS-"].iter().any(|n| boot[3..11] == n[..]) {
                windows = true;
            }
        }
        for p in &parts {
            if p.start as u64 + p.sectors as u64 > disk.sectors() as u64 {
                continue;
            }
            let place = if p.number == 0 { disk.name() } else { alloc::format!("{}, partition {}", disk.name(), p.number) };
            let no_write = if p.esp {
                Some("EFI system partition (holds boot loaders)")
            } else if windows {
                Some("this disk has Windows on it")
            } else {
                None
            };
            if let Some(v) = Volume::open(disk.clone(), p.start, p.sectors, place, no_write) {
                found.push(v);
            }
        }
    }
    // ตั้งชื่อใต้ /mnt จากป้ายชื่อ (ตัวเล็ก ตัด อักษรแปลก) ชื่อซ้ำเติมเลข
    let mut volumes = VOLUMES.lock();
    for mut v in found {
        let mut base: String = v.label.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').map(|c| c.to_ascii_lowercase()).collect();
        if base.is_empty() || base == "noname" {
            base = String::from(if v.no_write.is_some() && v.place.contains("partition") && v.kind != Kind::Fat32 { "efi" } else { "disk" });
        }
        base.truncate(16);
        let mut name = base.clone();
        let mut n = 2;
        while volumes.iter().any(|o| !o.gone && o.name == name) {
            name = alloc::format!("{}{}", base, n);
            n += 1;
        }
        v.name = name;
        serial_println!("fat: {} {} \"{}\" on {} -> /mnt/{}", v.kind.name(), crate::files::size_text(v.size_bytes() as usize), v.label, v.place, v.name);
        volumes.push(v);
    }
}

impl Volume {
    fn open(disk: Arc<Disk>, start: u32, sectors: u32, place: String, no_write: Option<&'static str>) -> Option<Volume> {
        let mut b = [0u8; SECTOR_SIZE];
        disk.read_sectors(start, &mut b).ok()?;
        if b[510] != 0x55 || b[511] != 0xAA || &b[3..11] == b"NTFS    " {
            return None;
        }
        if &b[3..11] == b"EXFAT   " {
            return exfat::open(disk, start, sectors, place, no_write, &b);
        }
        let bytes_per_sector = u16_at(&b, 11);
        let cluster_sectors = b[13] as u32;
        let reserved = u16_at(&b, 14);
        let fats = b[16] as u32;
        let root_entries = u16_at(&b, 17);
        let total = if u16_at(&b, 19) != 0 { u16_at(&b, 19) } else { u32_at(&b, 32) };
        let fat_sectors = if u16_at(&b, 22) != 0 { u16_at(&b, 22) } else { u32_at(&b, 36) };
        // เช็กว่าเป็นบูตเซกเตอร์ FAT จริง (ค่าต้องสมเหตุสมผล) ก่อนเชื่ออะไร
        if bytes_per_sector != 512 || !cluster_sectors.is_power_of_two() || cluster_sectors > 128 || reserved == 0 || fats == 0 || fats > 4 || fat_sectors == 0 || total == 0 {
            return None;
        }
        let total = total.min(sectors);
        let root_sectors = ((root_entries as u64).checked_mul(32)?.checked_add(511)?) / 512;
        let fat_total = (fats as u64).checked_mul(fat_sectors as u64)?;
        let root_start = (reserved as u64).checked_add(fat_total)?;
        let data_start = root_start.checked_add(root_sectors)?;
        if data_start >= total as u64 {
            return None;
        }
        let clusters = ((total as u64 - data_start) / cluster_sectors as u64) as u32;
        let kind = if clusters < 4085 {
            Kind::Fat12
        } else if clusters < 65525 {
            Kind::Fat16
        } else {
            Kind::Fat32
        };
        // ตาราง FAT ต้องใหญ่พอสำหรับทุก cluster (คำนวณด้วย u64 กันเลขล้น)
        let need = match kind {
            Kind::Fat12 => (clusters as u64 + 2) * 3 / 2,
            Kind::Fat16 => (clusters as u64 + 2) * 2,
            Kind::Fat32 | Kind::ExFat => (clusters as u64 + 2) * 4,
        };
        if (fat_sectors as u64).checked_mul(512)? < need {
            return None;
        }
        let (root_start, root_sectors, data_start) = (root_start as u32, root_sectors as u32, data_start as u32);
        let (label_at, root_cluster, fsinfo) = match kind {
            Kind::Fat32 => (71, u32_at(&b, 44), u16_at(&b, 48)),
            _ => (43, 0, 0),
        };
        let label = String::from(core::str::from_utf8(&b[label_at..label_at + 11]).unwrap_or("").trim());
        let mut v = Volume {
            name: String::new(),
            label,
            place,
            kind,
            writable: false,
            no_write,
            gone: false,
            disk,
            start,
            sectors,
            cluster_sectors,
            fat_start: reserved,
            fat_sectors,
            fats,
            root_start,
            root_sectors,
            root_cluster,
            data_start,
            clusters,
            fsinfo: if fsinfo == 0 || fsinfo == 0xFFFF { 0 } else { fsinfo },
            fsinfo_cleared: false,
            next_free: 2,
            cache: None,
            ex: None,
        };
        if kind == Kind::Fat32 && (root_cluster < 2 || root_cluster >= clusters + 2) {
            return None;
        }
        // ป้ายชื่อจริงอยู่ในโฟลเดอร์ราก (รายการชนิด label) ถ้ามี ใช้อันนั้นแทน
        if let Ok(entries) = v.read_dir_raw(&v.root()) {
            if let Some(l) = entries.iter().find(|e| e.attr & ATTR_LABEL != 0 && e.attr != ATTR_LONG) {
                v.label = String::from(core::str::from_utf8(&l.short).unwrap_or("").trim());
            }
        }
        Some(v)
    }

    pub fn size_bytes(&self) -> u64 {
        self.clusters as u64 * self.cluster_sectors as u64 * 512
    }

    fn cluster_bytes(&self) -> usize {
        self.cluster_sectors as usize * 512
    }

    fn check_range(&self, lba: u32, len: usize) -> Result<u32, FsError> {
        let count = len.div_ceil(SECTOR_SIZE) as u64;
        if (lba as u64).checked_add(count).is_none_or(|end| end > self.sectors as u64) {
            return Err(FsError::Damaged);
        }
        self.start.checked_add(lba).ok_or(FsError::Damaged)
    }

    fn read(&self, lba: u32, buffer: &mut [u8]) -> Result<(), FsError> {
        let at = self.check_range(lba, buffer.len())?;
        io(self.disk.read_sectors(at, buffer))
    }

    fn write(&self, lba: u32, buffer: &[u8]) -> Result<(), FsError> {
        if !self.writable || self.no_write.is_some() {
            return Err(FsError::ReadOnly); // กันสุดท้าย: ห้ามเขียนจริง ๆ
        }
        let at = self.check_range(lba, buffer.len())?;
        io(self.disk.write_sectors(at, buffer))
    }

    fn cluster_lba(&self, cluster: u32) -> u32 {
        self.data_start + (cluster - 2) * self.cluster_sectors
    }

    // ---------- ตาราง FAT ----------

    fn eoc(&self) -> u32 {
        match self.kind {
            Kind::Fat12 => 0xFFF,
            Kind::Fat16 => 0xFFFF,
            Kind::Fat32 => 0x0FFF_FFFF,
            Kind::ExFat => u32::MAX,
        }
    }

    fn is_end(&self, value: u32) -> bool {
        value >= self.eoc() - 7 // 0x...FF8 ขึ้นไป = จบโซ่ (0x...FF7 = cluster เสีย ก็ถือว่าจบ)
    }

    fn entry_offset(&self, cluster: u32) -> u32 {
        match self.kind {
            Kind::Fat12 => cluster + cluster / 2,
            Kind::Fat16 => cluster * 2,
            Kind::Fat32 | Kind::ExFat => cluster * 4,
        }
    }

    // อ่าน 2 sector ของตาราง (FAT12 ค่าหนึ่งอาจคร่อมสอง sector) เก็บไว้ใน cache
    fn fat_window(&mut self, sector: u32) -> Result<&mut Vec<u8>, FsError> {
        if self.cache.as_ref().map_or(true, |(s, _)| *s != sector) {
            let mut data = vec![0u8; 1024];
            let count = if sector + 1 < self.fat_sectors { 2 } else { 1 };
            self.read(self.fat_start + sector, &mut data[..count * 512])?;
            self.cache = Some((sector, data));
        }
        Ok(&mut self.cache.as_mut().unwrap().1)
    }

    fn fat_get(&mut self, cluster: u32) -> Result<u32, FsError> {
        let offset = self.entry_offset(cluster);
        let kind = self.kind;
        let w = self.fat_window(offset / 512)?;
        let at = (offset % 512) as usize;
        Ok(match kind {
            Kind::Fat12 => {
                let v = u16_at(w, at);
                if cluster & 1 == 1 { v >> 4 } else { v & 0xFFF }
            }
            Kind::Fat16 => u16_at(w, at),
            Kind::Fat32 => u32_at(w, at) & 0x0FFF_FFFF,
            Kind::ExFat => u32_at(w, at),
        })
    }

    // แก้ค่าในตาราง แล้วเขียนลงทุกสำเนา (FAT มักมี 2 ชุดเผื่อชุดแรกเสีย)
    fn fat_set(&mut self, cluster: u32, value: u32) -> Result<(), FsError> {
        let offset = self.entry_offset(cluster);
        let sector = offset / 512;
        let kind = self.kind;
        let w = self.fat_window(sector)?;
        let at = (offset % 512) as usize;
        match kind {
            Kind::Fat12 => {
                let old = u16_at(w, at);
                let new = if cluster & 1 == 1 { (old & 0x000F) | (value << 4) } else { (old & 0xF000) | (value & 0xFFF) };
                put16(w, at, new);
            }
            Kind::Fat16 => put16(w, at, value),
            Kind::ExFat => put32(w, at, value),
            Kind::Fat32 => {
                let old = u32_at(w, at);
                put32(w, at, (old & 0xF000_0000) | (value & 0x0FFF_FFFF)); // 4 บิตบนสงวนไว้ ห้ามแตะ
            }
        }
        let window = self.cache.as_ref().unwrap().1.clone();
        let count = if (at + 2 > 512 || kind == Kind::Fat12) && sector + 1 < self.fat_sectors { 2 } else { 1 };
        for copy in 0..self.fats {
            self.write(self.fat_start + copy * self.fat_sectors + sector, &window[..count * 512])?;
        }
        Ok(())
    }

    // โซ่ cluster ทั้งหมดของไฟล์ (กันวนไม่จบ: ยาวไม่เกินจำนวน cluster ทั้งหมด)
    fn chain(&mut self, first: u32) -> Result<Vec<u32>, FsError> {
        let mut out = Vec::new();
        let mut c = first;
        while c >= 2 && c < self.clusters + 2 {
            out.push(c);
            if out.len() > self.clusters as usize {
                return Err(FsError::Damaged);
            }
            c = self.fat_get(c)?;
            if self.is_end(c) {
                break;
            }
        }
        Ok(out)
    }

    // จอง cluster ว่าง count ก้อนต่อเป็นโซ่ คืนรายการ (ไม่พอ = คืนของที่จองไปแล้วแล้วบอกว่าเต็ม)
    fn allocate(&mut self, count: usize) -> Result<Vec<u32>, FsError> {
        if self.kind == Kind::ExFat {
            return self.exfat_allocate(count);
        }
        let mut got: Vec<u32> = Vec::with_capacity(count);
        let mut c = self.next_free;
        let mut checked = 0;
        while got.len() < count && checked < self.clusters {
            if c >= self.clusters + 2 {
                c = 2;
            }
            if self.fat_get(c)? == 0 {
                got.push(c);
            }
            c += 1;
            checked += 1;
        }
        if got.len() < count {
            return Err(FsError::DiskFull);
        }
        self.next_free = c;
        self.forget_free_count()?;
        // เชื่อมโซ่จากท้ายมาหน้า: ก้อนสุดท้าย = EOC
        for i in (0..got.len()).rev() {
            let next = if i + 1 < got.len() { got[i + 1] } else { self.eoc() };
            self.fat_set(got[i], next)?;
        }
        Ok(got)
    }

    fn free_chain(&mut self, first: u32) -> Result<(), FsError> {
        if first < 2 {
            return Ok(());
        }
        let chain = self.chain(first)?;
        if self.kind == Kind::ExFat {
            return self.exfat_free(&chain);
        }
        for c in chain {
            self.fat_set(c, 0)?;
        }
        Ok(())
    }

    // FAT32 เก็บ "จำนวน cluster ว่าง" ไว้ใน FSInfo เราไม่นับให้ตรง จึงตั้งเป็น "ไม่รู้" (0xFFFFFFFF) ตามสเปก
    // Windows จะนับใหม่เอง ดีกว่าปล่อยเลขผิดไว้
    fn forget_free_count(&mut self) -> Result<(), FsError> {
        if self.fsinfo == 0 || self.fsinfo_cleared {
            return Ok(());
        }
        let mut s = [0u8; SECTOR_SIZE];
        self.read(self.fsinfo, &mut s)?;
        if u32_at(&s, 0) == 0x4161_5252 && u32_at(&s, 484) == 0x6141_7272 {
            put32(&mut s, 488, 0xFFFF_FFFF);
            put32(&mut s, 492, 0xFFFF_FFFF);
            self.write(self.fsinfo, &s)?;
        }
        self.fsinfo_cleared = true;
        Ok(())
    }

    // ---------- โฟลเดอร์ ----------

    fn root(&self) -> Dir {
        if matches!(self.kind, Kind::Fat32 | Kind::ExFat) { Dir::Chain(self.root_cluster) } else { Dir::Fixed }
    }

    // cluster ทั้งหมดของไฟล์/โฟลเดอร์นี้ (exFAT: ที่ติดกันหมดไม่มีโซ่ใน FAT)
    fn clusters_of(&mut self, e: &RawEntry) -> Result<Vec<u32>, FsError> {
        if e.cluster < 2 {
            return Ok(Vec::new());
        }
        if !e.contiguous {
            return self.chain(e.cluster);
        }
        let count = e.size.div_ceil(self.cluster_bytes() as u64);
        if e.cluster as u64 - 2 + count > self.clusters as u64 {
            return Err(FsError::Damaged);
        }
        Ok((e.cluster..e.cluster + count as u32).collect())
    }

    fn free_entry(&mut self, e: &RawEntry) -> Result<(), FsError> {
        if e.contiguous {
            let list = self.clusters_of(e)?;
            return self.exfat_free(&list);
        }
        self.free_chain(e.cluster)
    }

    // โฟลเดอร์ที่รายการนี้ชี้ไป
    fn dir_of(&self, e: &RawEntry) -> Dir {
        match e.cluster {
            0 => self.root(), // ".." ของชั้นแรก = 0 = ราก
            c if e.contiguous => Dir::Run(c, e.size.div_ceil(self.cluster_bytes() as u64).min((self.clusters + 2 - c) as u64) as u32),
            c => Dir::Chain(c),
        }
    }

    // sector ทั้งหมดของโฟลเดอร์ (ตามลำดับ)
    fn dir_sectors(&mut self, dir: &Dir) -> Result<Vec<u32>, FsError> {
        Ok(match dir {
            Dir::Fixed => (0..self.root_sectors).map(|i| self.root_start + i).collect(),
            Dir::Chain(_) | Dir::Run(..) => {
                let clusters = match *dir {
                    Dir::Run(first, count) => (first..first + count).collect(),
                    Dir::Chain(first) => self.chain(first)?,
                    Dir::Fixed => Vec::new(),
                };
                let mut out = Vec::new();
                for c in clusters {
                    let lba = self.cluster_lba(c);
                    out.extend((0..self.cluster_sectors).map(|i| lba + i));
                }
                out
            }
        })
    }

    // sector ที่ติดกันรวมเป็นก้อน (≤ 32 KB) อ่านทีเดียว: USB ใช้เวลาต่อคำสั่งพอ ๆ กันไม่ว่าอ่าน 1 หรือ 64 sector
    fn runs(sectors: &[u32]) -> Vec<(u32, usize)> {
        let mut out: Vec<(u32, usize)> = Vec::new();
        for &lba in sectors {
            match out.last_mut() {
                Some((first, n)) if *first + *n as u32 == lba && *n < 64 => *n += 1,
                _ => out.push((lba, 1)),
            }
        }
        out
    }

    // อ่านทุกรายการในโฟลเดอร์ รวมรายการชื่อยาวเข้ากับรายการจริง
    fn read_dir_raw(&mut self, dir: &Dir) -> Result<Vec<RawEntry>, FsError> {
        if self.kind == Kind::ExFat {
            return self.exfat_read_dir(dir);
        }
        let sectors = self.dir_sectors(dir)?;
        let mut out = Vec::new();
        let mut long: Vec<u16> = Vec::new();
        let mut long_sum: Option<u8> = None;
        let mut slots: Vec<(u32, usize)> = Vec::new();
        let mut buffer = vec![0u8; 64 * SECTOR_SIZE];
        'outer: for (first, count) in Self::runs(&sectors) {
            self.read(first, &mut buffer[..count * SECTOR_SIZE])?;
            for n in 0..count * SECTOR_SIZE / 32 {
                let (lba, i) = (first + (n / 16) as u32, n % 16);
                let e = &buffer[n * 32..n * 32 + 32];
                if e[0] == 0 {
                    break 'outer; // 0 = ไม่มีรายการหลังจากนี้แล้ว
                }
                if e[0] == 0xE5 {
                    long.clear();
                    slots.clear();
                    continue; // ถูกลบแล้ว
                }
                if e[11] == ATTR_LONG {
                    // ชื่อยาว: ชิ้นสุดท้ายมาก่อน (บิต 0x40) ชิ้นละ 13 ตัว ต่อกันจากหลังมาหน้า
                    if e[0] & 0x40 != 0 {
                        long.clear();
                        slots.clear();
                    }
                    let mut part = Vec::with_capacity(13);
                    for &at in &[1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
                        part.push(u16::from_le_bytes([e[at], e[at + 1]]));
                    }
                    part.extend_from_slice(&long);
                    long = part;
                    long_sum = Some(e[13]);
                    slots.push((lba, i * 32));
                    continue;
                }
                let mut short = [0u8; 11];
                short.copy_from_slice(&e[0..11]);
                slots.push((lba, i * 32));
                let name = if !long.is_empty() && long_sum == Some(short_checksum(&short)) {
                    let end = long.iter().position(|&c| c == 0 || c == 0xFFFF).unwrap_or(long.len());
                    char::decode_utf16(long[..end].iter().copied()).map(|r| r.unwrap_or('?')).collect()
                } else {
                    short_to_name(&short, e[12])
                };
                let cluster = (u16_at(e, 20) << 16) | u16_at(e, 26);
                out.push(RawEntry { name, short, attr: e[11], cluster, size: u32_at(e, 28) as u64, valid: u32_at(e, 28) as u64, contiguous: false, slots: core::mem::take(&mut slots), set: Vec::new() });
                long.clear();
            }
        }
        Ok(out)
    }

    // หาโฟลเดอร์/ไฟล์ตาม path ("a/b/c.txt", "" = ราก) เทียบชื่อแบบไม่สนตัวเล็กใหญ่เหมือน Windows
    fn lookup(&mut self, path: &str) -> Result<Found, FsError> {
        let mut dir = self.root();
        let mut parent = self.root();
        let mut entry: Option<RawEntry> = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if let Some(e) = &entry {
                if e.attr & ATTR_DIR == 0 {
                    return Err(FsError::NotFound); // ทางผ่านเป็นไฟล์
                }
            }
            let entries = self.read_dir_raw(&dir)?;
            let e = entries
                .into_iter()
                .find(|e| {
                    // ชื่อไฟล์ระบบที่ list() เติมจุดนำหน้าไว้ (ซ่อน) ก็ต้องหาเจอ
                    let hidden_match = e.attr & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 && part.strip_prefix('.').map_or(false, |p| e.name.eq_ignore_ascii_case(p));
                    e.attr & ATTR_LABEL == 0
                        && (e.name.eq_ignore_ascii_case(part) || self.kind != Kind::ExFat && short_to_name(&e.short, 0).eq_ignore_ascii_case(part) || hidden_match)
                })
                .ok_or(FsError::NotFound)?;
            parent = dir;
            dir = self.dir_of(&e);
            entry = Some(e);
        }
        Ok(Found { entry, dir, parent })
    }

    pub fn list(&mut self, path: &str) -> Result<Vec<Entry>, FsError> {
        let found = self.lookup(path)?;
        if found.entry.as_ref().map_or(false, |e| e.attr & ATTR_DIR == 0) {
            return Err(FsError::NotFound);
        }
        let mut out: Vec<Entry> = self
            .read_dir_raw(&found.dir)?
            .into_iter()
            .filter(|e| e.attr & ATTR_LABEL == 0 && e.name != "." && e.name != "..")
            .map(|e| {
                // ไฟล์ระบบที่ซ่อนไว้ (เช่น System Volume Information) แสดงแบบมีจุดนำหน้า = ซ่อนตาม ls -a
                let hidden = e.attr & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 && !e.name.starts_with('.');
                let name = if hidden { alloc::format!(".{}", e.name) } else { e.name };
                Entry::on_fat(name, e.attr & ATTR_DIR != 0, e.size as usize)
            })
            .collect();
        out.sort_by(|a, b| (!a.is_dir, a.name.to_ascii_lowercase()).cmp(&(!b.is_dir, b.name.to_ascii_lowercase())));
        Ok(out)
    }

    pub fn is_dir(&mut self, path: &str) -> bool {
        match self.lookup(path) {
            Ok(f) => f.entry.map_or(true, |e| e.attr & ATTR_DIR != 0),
            Err(_) => false,
        }
    }

    // เตรียมอ่านไฟล์: คืน (ขนาด, ที่เขียนแล้วจริงถึงไหน, รายการ cluster) ตัวข้อมูลอ่านทีละช่วงด้วย read_clusters
    fn open_file(&mut self, path: &str) -> Result<(usize, usize, Vec<u32>), FsError> {
        let found = self.lookup(path)?;
        let e = found.entry.ok_or(FsError::IsFolder)?;
        if e.attr & ATTR_DIR != 0 {
            return Err(FsError::IsFolder);
        }
        let size = e.size as usize;
        let chain = self.clusters_of(&e)?;
        if chain.len() * self.cluster_bytes() < size {
            return Err(FsError::Damaged);
        }
        Ok((size, e.valid as usize, chain))
    }

    // อ่าน cluster ที่ติดกันบนดิสก์ทีเดียว (เร็วกว่าทีละก้อนมาก)
    fn read_clusters(&self, clusters: &[u32], out: &mut [u8]) -> Result<(), FsError> {
        let per = self.cluster_bytes();
        let mut i = 0;
        while i < clusters.len() {
            let mut run = 1;
            while i + run < clusters.len() && clusters[i + run] == clusters[i] + run as u32 {
                run += 1;
            }
            self.read(self.cluster_lba(clusters[i]), &mut out[i * per..(i + run) * per])?;
            i += run;
        }
        Ok(())
    }

    fn write_clusters(&self, clusters: &[u32], data: &[u8]) -> Result<(), FsError> {
        let per = self.cluster_bytes();
        let mut i = 0;
        while i < clusters.len() {
            let mut run = 1;
            while i + run < clusters.len() && clusters[i + run] == clusters[i] + run as u32 {
                run += 1;
            }
            self.write(self.cluster_lba(clusters[i]), &data[i * per..(i + run) * per])?;
            i += run;
        }
        Ok(())
    }

    fn check_writable(&self) -> Result<(), FsError> {
        if self.no_write.is_some() || !self.writable {
            return Err(FsError::ReadOnly);
        }
        Ok(())
    }

    // หาโฟลเดอร์แม่ของ path คืน (โฟลเดอร์, ชื่อท่อนสุดท้าย)
    fn parent_dir<'a>(&mut self, path: &'a str) -> Result<(Dir, &'a str), FsError> {
        let (parent, name) = match path.rfind('/') {
            Some(i) => (&path[..i], &path[i + 1..]),
            None => ("", path),
        };
        if !valid_name(name) {
            return Err(FsError::InvalidName);
        }
        let found = self.lookup(parent).map_err(|_| FsError::NoFolder)?;
        if found.entry.as_ref().map_or(false, |e| e.attr & ATTR_DIR == 0) {
            return Err(FsError::NoFolder);
        }
        Ok((found.dir, name))
    }

    // เขียนรายการในโฟลเดอร์ (ชื่อยาว + รายการจริง) ลงช่องว่างที่ติดกันพอ ไม่พอก็ต่อ cluster ให้โฟลเดอร์
    fn add_entry(&mut self, dir: &Dir, name: &str, attr: u8, cluster: u32, size: u32) -> Result<(), FsError> {
        if self.kind == Kind::ExFat {
            return self.exfat_add(dir, name, attr, cluster, size as u64, None);
        }
        let existing = self.read_dir_raw(dir)?;
        let short = make_short_name(name, &existing);
        let need_long = short_to_name(&short, 0) != name;
        let units: Vec<u16> = name.encode_utf16().collect();
        let long_count = if need_long { (units.len() + 12) / 13 } else { 0 };
        let total = long_count + 1;

        // หาช่องว่างติดกัน total ช่อง (0xE5 หรือ 0)
        let mut sectors = self.dir_sectors(dir)?;
        let mut run: Vec<(u32, usize)> = Vec::new();
        let mut buffer = [0u8; SECTOR_SIZE];
        let mut big = vec![0u8; 64 * SECTOR_SIZE];
        'search: for (start, count) in Self::runs(&sectors) {
            self.read(start, &mut big[..count * SECTOR_SIZE])?;
            for n in 0..count * SECTOR_SIZE / 32 {
                let (lba, i) = (start + (n / 16) as u32, n % 16);
                let first = big[n * 32];
                if first == 0 || first == 0xE5 {
                    run.push((lba, i * 32));
                    if run.len() == total {
                        break 'search;
                    }
                } else {
                    run.clear();
                }
            }
        }
        if run.len() < total {
            // ช่องไม่พอ: โฟลเดอร์รากแบบตายตัวขยายไม่ได้
            let Dir::Chain(first) = *dir else { return Err(FsError::DiskFull) };
            let last = *self.chain(first)?.last().ok_or(FsError::Damaged)?;
            let new = self.allocate(1)?[0];
            self.write_clusters(&[new], &vec![0u8; self.cluster_bytes()])?;
            self.fat_set(last, new)?;
            let lba = self.cluster_lba(new);
            for s in 0..self.cluster_sectors {
                for i in 0..SECTOR_SIZE / 32 {
                    if run.len() < total {
                        run.push((lba + s, i * 32));
                    }
                }
            }
            sectors.clear();
        }

        // สร้างรายการทั้งหมด: ชื่อยาวชิ้นท้ายสุดก่อน
        let sum = short_checksum(&short);
        let mut records: Vec<[u8; 32]> = Vec::with_capacity(total);
        for n in (1..=long_count).rev() {
            let mut r = [0u8; 32];
            r[0] = n as u8 | if n == long_count { 0x40 } else { 0 };
            r[11] = ATTR_LONG;
            r[13] = sum;
            for (k, &at) in [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
                let index = (n - 1) * 13 + k;
                let unit = if index < units.len() {
                    units[index]
                } else if index == units.len() {
                    0
                } else {
                    0xFFFF
                };
                r[at..at + 2].copy_from_slice(&unit.to_le_bytes());
            }
            records.push(r);
        }
        let mut r = [0u8; 32];
        r[0..11].copy_from_slice(&short);
        r[11] = attr;
        let (date, time) = fat_now();
        put16(&mut r, 14, time);
        put16(&mut r, 16, date);
        put16(&mut r, 18, date);
        put16(&mut r, 20, cluster >> 16);
        put16(&mut r, 22, time);
        put16(&mut r, 24, date);
        put16(&mut r, 26, cluster & 0xFFFF);
        put32(&mut r, 28, size);
        records.push(r);

        // เขียนทีละ sector ที่เกี่ยว
        let mut i = 0;
        while i < run.len() {
            let lba = run[i].0;
            self.read(lba, &mut buffer)?;
            while i < run.len() && run[i].0 == lba {
                buffer[run[i].1..run[i].1 + 32].copy_from_slice(&records[i]);
                i += 1;
            }
            self.write(lba, &buffer)?;
        }
        Ok(())
    }

    // ลบรายการ (ทุกช่องของมัน = 0xE5)
    fn remove_entry(&mut self, entry: &RawEntry) -> Result<(), FsError> {
        let mut buffer = [0u8; SECTOR_SIZE];
        let mut i = 0;
        while i < entry.slots.len() {
            let lba = entry.slots[i].0;
            self.read(lba, &mut buffer)?;
            while i < entry.slots.len() && entry.slots[i].0 == lba {
                let at = entry.slots[i].1;
                buffer[at] = if self.kind == Kind::ExFat { buffer[at] & 0x7F } else { 0xE5 };
                i += 1;
            }
            self.write(lba, &buffer)?;
        }
        Ok(())
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        self.check_writable()?;
        let (dir, name) = self.parent_dir(path)?;
        if self.read_dir_raw(&dir)?.iter().any(|e| e.name.eq_ignore_ascii_case(name)) {
            return Err(FsError::Exists);
        }
        let cluster = self.allocate(1)?[0];
        if self.kind == Kind::ExFat {
            // โฟลเดอร์ว่างจริง ๆ ไม่มี "." กับ ".."
            self.zero_cluster(cluster)?;
            let size = self.cluster_bytes() as u64;
            return self.exfat_add(&dir, name, ATTR_DIR, cluster, size, None);
        }
        // โฟลเดอร์ใหม่มีสองรายการ: "." (ตัวเอง) และ ".." (แม่ ราก = 0)
        let mut data = vec![0u8; self.cluster_bytes()];
        let parent_cluster = match dir {
            Dir::Chain(c) if c != self.root_cluster || self.kind != Kind::Fat32 => c,
            _ => 0,
        };
        let (date, time) = fat_now();
        for (k, (n, c)) in [(*b".          ", cluster), (*b"..         ", parent_cluster)].iter().enumerate() {
            let r = &mut data[k * 32..k * 32 + 32];
            r[0..11].copy_from_slice(n);
            r[11] = ATTR_DIR;
            put16(r, 14, time);
            put16(r, 16, date);
            put16(r, 20, c >> 16);
            put16(r, 22, time);
            put16(r, 24, date);
            put16(r, 26, c & 0xFFFF);
        }
        self.write_clusters(&[cluster], &data)?;
        self.add_entry(&dir, name, ATTR_DIR, cluster, 0)
    }

    // เปลี่ยนชื่อ/ย้ายภายในดิสก์เดียวกัน: ข้อมูลไม่ขยับ แค่ย้ายรายการไปโฟลเดอร์ใหม่
    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), FsError> {
        self.check_writable()?;
        if new == old || new.starts_with(&alloc::format!("{}/", old)) {
            return Err(FsError::InvalidName);
        }
        let found = self.lookup(old)?;
        let entry = found.entry.ok_or(FsError::InvalidName)?;
        let (dir, name) = self.parent_dir(new)?;
        let entries = self.read_dir_raw(&dir)?;
        // ชื่อเดิมต่างแค่ตัวเล็กใหญ่ (a.txt → A.txt) ไม่นับว่าชน
        if entries.iter().any(|e| e.name.eq_ignore_ascii_case(name) && e.slots != entry.slots) {
            return Err(FsError::Exists);
        }
        if self.kind == Kind::ExFat {
            // ใส่ชื่อใหม่ก่อนลบชื่อเดิม: ไฟดับตรงกลางได้ไฟล์สองชื่อ ดีกว่าไม่เหลือสักชื่อ
            self.exfat_add(&dir, name, entry.attr, entry.cluster, entry.size, Some(&entry.set))?;
            return self.remove_entry(&entry);
        }
        self.remove_entry(&entry)?;
        self.add_entry(&dir, name, entry.attr, entry.cluster, entry.size as u32)?;
        // ย้ายโฟลเดอร์ไปที่แม่ใหม่: แก้รายการ ".." ข้างในให้ชี้แม่ใหม่
        if entry.attr & ATTR_DIR != 0 && entry.cluster >= 2 {
            let parent_cluster = match dir {
                Dir::Chain(c) if !(self.kind == Kind::Fat32 && c == self.root_cluster) => c,
                _ => 0,
            };
            let lba = self.cluster_lba(entry.cluster);
            let mut s = [0u8; SECTOR_SIZE];
            self.read(lba, &mut s)?;
            if &s[32..34] == b".." {
                put16(&mut s, 32 + 20, parent_cluster >> 16);
                put16(&mut s, 32 + 26, parent_cluster & 0xFFFF);
                self.write(lba, &s)?;
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> Result<(), FsError> {
        self.check_writable()?;
        let found = self.lookup(path)?;
        let entry = found.entry.ok_or(FsError::InvalidName)?; // ห้ามลบราก
        if entry.attr & ATTR_DIR != 0 {
            let inside = self.read_dir_raw(&found.dir)?;
            if inside.iter().any(|e| e.attr & ATTR_LABEL == 0 && e.name != "." && e.name != "..") {
                return Err(FsError::NotEmpty);
            }
        }
        if entry.attr & ATTR_READ_ONLY != 0 && entry.attr & ATTR_DIR == 0 {
            return Err(FsError::ReadOnly);
        }
        self.remove_entry(&entry)?;
        self.free_entry(&entry)
    }
}

enum Dir {
    Fixed,       // โฟลเดอร์รากของ FAT12/16
    Chain(u32), // cluster แรกของโฟลเดอร์
    Run(u32, u32), // exFAT: cluster ติดกัน (แรก, จำนวน) ไม่มีโซ่ใน FAT
}

struct RawEntry {
    name: String,
    short: [u8; 11],
    attr: u8,
    cluster: u32,
    size: u64,
    valid: u64,       // exFAT: เนื้อที่เขียนแล้วจริงถึงไหน หลังจากนั้นอ่านได้ศูนย์
    contiguous: bool, // exFAT: ไม่มีโซ่ใน FAT
    set: Vec<u8>,     // exFAT: ช่องทั้งชุดตามที่อยู่บนดิสก์
    slots: Vec<(u32, usize)>, // ตำแหน่งบนดิสก์ของทุกช่อง (ชื่อยาว + รายการจริง) ไว้ลบ
}

struct Found {
    entry: Option<RawEntry>, // None = ราก
    dir: Dir,                // ถ้าเป็นโฟลเดอร์: ตัวมันเอง
    #[allow(dead_code)]
    parent: Dir,
}

// ชื่อ 8.3 → ข้อความ ("README  TXT" → "README.TXT") บิตใน byte 12 บอกให้แสดงเป็นตัวเล็ก (Windows ใช้)
fn short_to_name(short: &[u8; 11], case: u8) -> String {
    let part = |bytes: &[u8], lower: bool| -> String {
        let mut s: String = bytes.iter().map(|&b| if b == 0x05 { 0xE5 as char } else { b as char }).collect();
        s.truncate(s.trim_end().len());
        if lower { s.to_ascii_lowercase() } else { s }
    };
    let stem = part(&short[0..8], case & 0x08 != 0);
    let ext = part(&short[8..11], case & 0x10 != 0);
    if ext.is_empty() { stem } else { alloc::format!("{}.{}", stem, ext) }
}

fn short_checksum(short: &[u8; 11]) -> u8 {
    let mut sum: u8 = 0;
    for &b in short {
        sum = ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(b);
    }
    sum
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.ends_with(' ')
        && !name.ends_with('.')
        && !name.chars().any(|c| (c as u32) < 32 || "\\/:*?\"<>|".contains(c))
}

// สร้างชื่อ 8.3 ที่ไม่ซ้ำ: ชื่อเข้ากฎ 8.3 อยู่แล้ว (ตัวใหญ่) ใช้ตรง ๆ ไม่งั้นเป็น "MYPHOT~1.JPG"
fn make_short_name(name: &str, existing: &[RawEntry]) -> [u8; 11] {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "!#$%&'()-@^_`{}~".contains(c);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    };
    let mut short = [b' '; 11];
    let exact = stem.len() <= 8 && ext.len() <= 3 && stem.chars().chain(ext.chars()).all(|c| allowed(c) && !c.is_ascii_lowercase());
    if exact {
        short[..stem.len()].copy_from_slice(stem.as_bytes());
        short[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
        if !existing.iter().any(|e| e.short == short) {
            return short;
        }
    }
    let clean = |s: &str, max: usize| -> Vec<u8> { s.chars().filter(|&c| allowed(c)).map(|c| c.to_ascii_uppercase() as u8).take(max).collect() };
    let base = clean(stem, 6);
    let base = if base.is_empty() { b"FILE".to_vec() } else { base };
    let ext = clean(ext, 3);
    for n in 1..100000u32 {
        let tail = alloc::format!("~{}", n);
        let keep = base.len().min(8 - tail.len());
        let mut s = [b' '; 11];
        s[..keep].copy_from_slice(&base[..keep]);
        s[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        s[8..8 + ext.len()].copy_from_slice(&ext);
        if !existing.iter().any(|e| e.short == s) {
            return s;
        }
    }
    short
}

// วันเวลาแบบ FAT: วันที่ = (ปี-1980)<<9 | เดือน<<5 | วัน, เวลา = ชม.<<11 | นาที<<5 | วินาที/2
fn fat_now() -> (u32, u32) {
    let t = crate::rtc::now();
    let date = ((t.year.saturating_sub(1980) as u32) << 9) | ((t.month as u32) << 5) | t.day as u32;
    let time = ((t.hour as u32) << 11) | ((t.minute as u32) << 5) | (t.second as u32 / 2);
    (date, time)
}

// ---------- ทางเข้าจากที่อื่น: path ภายใน volume (ไม่มี "mnt/ชื่อ/") ----------
// งานใหญ่ (อ่าน/เขียนไฟล์) ทำทีละช่วงแล้วปล่อยกุญแจ ให้ desktop ที่ขอดูรายชื่อไฟล์ไม่ต้องรอนาน

const CHUNK: usize = 256 * 1024;

pub fn index_of(name: &str) -> Option<usize> {
    VOLUMES.lock().iter().position(|v| !v.gone && v.name == name)
}

pub fn read_file(volume: usize, path: &str) -> Result<Vec<u8>, FsError> {
    let (size, valid, chain, per) = {
        let mut volumes = VOLUMES.lock();
        let v = volumes.get_mut(volume).ok_or(FsError::NotFound)?;
        let (size, valid, chain) = v.open_file(path)?;
        (size, valid, chain, v.cluster_bytes())
    };
    if size > crate::fs::MAX_WHOLE {
        return Err(FsError::TooBig);
    }
    let needed = (size + per - 1) / per;
    let mut data = vec![0u8; needed * per];
    let step = (CHUNK / per).max(1);
    for (k, part) in chain[..needed].chunks(step).enumerate() {
        if crate::tasks::should_stop() {
            return Err(FsError::Stopped);
        }
        let volumes = VOLUMES.lock();
        let v = volumes.get(volume).ok_or(FsError::NotFound)?;
        v.read_clusters(part, &mut data[k * step * per..(k * step + part.len()) * per])?;
    }
    data.truncate(size);
    data[valid.min(size)..].fill(0);
    Ok(data)
}

pub fn write_file(volume: usize, path: &str, data: &[u8]) -> Result<(), FsError> {
    if data.len() > u32::MAX as usize {
        return Err(FsError::TooBig);
    }
    // 1) เช็ก + จองที่ (เขียนตาราง FAT) ไฟล์เดิมยังอยู่ครบระหว่างนี้
    let (clusters, per) = {
        let mut volumes = VOLUMES.lock();
        let v = volumes.get_mut(volume).ok_or(FsError::NotFound)?;
        v.check_writable()?;
        let (dir, name) = v.parent_dir(path)?;
        if let Some(old) = v.read_dir_raw(&dir)?.into_iter().find(|e| e.name.eq_ignore_ascii_case(name)) {
            if old.attr & ATTR_DIR != 0 {
                return Err(FsError::IsFolder);
            }
            if old.attr & ATTR_READ_ONLY != 0 {
                return Err(FsError::ReadOnly);
            }
        }
        let per = v.cluster_bytes();
        let count = (data.len() + per - 1) / per;
        (if count == 0 { Vec::new() } else { v.allocate(count)? }, per)
    };
    // 2) เขียนข้อมูลทีละช่วง (ช่วงสุดท้ายเติมศูนย์ให้เต็ม cluster)
    let step = (CHUNK / per).max(1);
    let mut result = Ok(());
    for (k, part) in clusters.chunks(step).enumerate() {
        let from = k * step * per;
        let to = (from + part.len() * per).min(data.len());
        let mut piece = vec![0u8; part.len() * per];
        piece[..to - from].copy_from_slice(&data[from..to]);
        let volumes = VOLUMES.lock();
        let Some(v) = volumes.get(volume) else { break };
        if let Err(e) = v.write_clusters(part, &piece) {
            result = Err(e);
            break;
        }
    }
    // 3) เปลี่ยนรายการในโฟลเดอร์: ลบอันเก่า (คืน cluster เก่า) แล้วใส่อันใหม่
    let mut volumes = VOLUMES.lock();
    let v = volumes.get_mut(volume).ok_or(FsError::NotFound)?;
    if let Err(e) = result {
        if let Some(&first) = clusters.first() {
            let _ = v.free_chain(first);
        }
        return Err(e);
    }
    let (dir, name) = v.parent_dir(path)?;
    if let Some(old) = v.read_dir_raw(&dir)?.into_iter().find(|e| e.name.eq_ignore_ascii_case(name)) {
        v.remove_entry(&old)?;
        v.free_entry(&old)?;
    }
    let first = clusters.first().copied().unwrap_or(0);
    v.add_entry(&dir, name, ATTR_ARCHIVE, first, data.len() as u32)?;
    io(v.disk.flush())
}

// ทำงานกับ volume หนึ่งภายใต้กุญแจ (สำหรับงานเล็ก: list, mkdir, remove)
pub fn with<T>(volume: usize, f: impl FnOnce(&mut Volume) -> Result<T, FsError>) -> Result<T, FsError> {
    let mut volumes = VOLUMES.lock();
    let v = volumes.get_mut(volume).ok_or(FsError::NotFound)?;
    let result = f(v);
    let _ = v.disk.flush();
    result
}

// สำหรับหน้า Settings: (ชื่อ + ขนาด, รายละเอียด)
pub fn summary() -> Vec<(String, String)> {
    VOLUMES
        .lock()
        .iter()
        .filter(|v| !v.gone)
        .map(|v| {
            let mode = if v.no_write.is_none() && v.writable { "read and write" } else { "read-only" };
            let name = alloc::format!("{}  {}  \"{}\"", v.name, crate::files::size_text(v.size_bytes() as usize), v.label);
            (name, alloc::format!("{}, {}, {}", v.kind.name(), mode, v.place))
        })
        .collect()
}

// ข้อความสำหรับคำสั่ง mount
pub fn describe() -> Vec<String> {
    VOLUMES
        .lock()
        .iter()
        .filter(|v| !v.gone)
        .map(|v| {
            let mode = match (v.no_write, v.writable) {
                (Some(why), _) => alloc::format!("read-only ({})", why),
                (None, true) => String::from("read-write"),
                (None, false) => String::from("read-only (mount -w to allow writing)"),
            };
            alloc::format!("/mnt/{:<10} {} {:>9}  \"{}\"  {}  {}", v.name, v.kind.name(), crate::files::size_text(v.size_bytes() as usize), v.label, v.place, mode)
        })
        .collect()
}

pub fn set_writable(name: &str, on: bool) -> Result<(), &'static str> {
    let mut volumes = VOLUMES.lock();
    let v = volumes.iter_mut().find(|v| !v.gone && v.name == name).ok_or("no such volume (see mount)")?;
    if on {
        if let Some(why) = v.no_write {
            return Err(why);
        }
    }
    v.writable = on;
    Ok(())
}

pub fn names() -> Vec<String> {
    VOLUMES.lock().iter().filter(|v| !v.gone).map(|v| v.name.clone()).collect()
}

// เสียบแฟลชไดรฟ์เข้ามา: หา FAT บนนั้น คืนข้อความบอกผู้ใช้
pub fn plugged(disk: Arc<Disk>) -> String {
    let before = VOLUMES.lock().len();
    scan(&[disk]);
    let names: Vec<String> = VOLUMES.lock()[before..].iter().map(|v| v.name.clone()).collect();
    crate::fs::FS.lock().touch(); // หน้าต่าง Files ที่เปิดอยู่จะเห็นเอง
    match names.first() {
        Some(name) => alloc::format!("USB drive {} is ready, open it in Files", name),
        None => String::from("USB drive found, but there is nothing on it My Rust OS can open (it needs FAT32 or exFAT)"),
    }
}

// ถอดออกไปแล้ว คืนชื่อที่หายไป
pub fn unplugged(drive: u32) -> Vec<String> {
    let mut names = Vec::new();
    for v in VOLUMES.lock().iter_mut().filter(|v| !v.gone && v.disk.is_usb(drive)) {
        v.gone = true;
        v.cache = None;
        names.push(v.name.clone());
    }
    crate::fs::FS.lock().touch();
    names
}
