// ext4.rs — ระบบไฟล์ ext4 ของ Linux: อ่าน เขียน สร้างดิสก์ใหม่ และ journal
//
// แนวคิด OS:
// - ดิสก์แบ่งเป็น "block" ละ 4 KiB แล้วรวม block เป็นกลุ่มละ 128 MiB (block group) แต่ละกลุ่มมี
//     bitmap ของ block   บิตละ block: ใช้อยู่ = 1
//     bitmap ของ inode   บิตละ inode
//     ตาราง inode        inode = บัตรประจำตัวของไฟล์: ขนาด เจ้าของ สิทธิ์ เวลา และข้อมูลอยู่ที่ block ไหน
// - ชื่อไฟล์ไม่ได้อยู่ใน inode แต่อยู่ในโฟลเดอร์ ซึ่งก็คือไฟล์ที่ข้างในเป็นรายการ (ชื่อ → เลข inode)
//   สองชื่อชี้ inode เดียวกันได้ = hard link
// - "extent" = ช่วงของ block ที่ติดกัน (เริ่มที่ไหน ยาวเท่าไร) ไฟล์ใหญ่ที่วางติดกันใช้ extent เดียวก็พอ
//   อ่านทีเดียวยาว ๆ ได้ เร็วกว่าจดทีละ block แบบ ext2
// - journal = สมุดจดก่อนทำ: การแก้หนึ่งชุดแตะหลาย block (bitmap, inode, โฟลเดอร์) ไฟดับกลางคัน = ขัดกันเอง
//   จึงเขียนสำเนาของทุก block ที่จะแก้ลงสมุดก่อน ปิดท้ายด้วย "commit" แล้วค่อยเขียนลงที่จริง
//   เปิดเครื่องมาเจอ commit ครบ = เขียนลงที่จริงซ้ำให้ครบ ไม่ครบ = ทิ้งทั้งชุด ได้สภาพก่อนหน้าหรือหลังเต็ม ๆ เสมอ
// - ข้อมูลไฟล์ไม่ผ่าน journal แต่เขียนลง block ว่างก่อน แล้วค่อยให้ inode ชี้มา (copy-on-write)
//   ไฟดับระหว่างเซฟจึงได้ไฟล์เก่าครบหรือไฟล์ใหม่ครบ ไม่มีครึ่ง ๆ
//
// ไฟล์นี้ไม่รู้จักเคอร์เนลเลย (คุยกับดิสก์ผ่าน trait Device) จึงคอมไพล์ทดสอบบน Windows ได้: tools/ext4test
// รูปแบบบนดิสก์: https://docs.kernel.org/filesystems/ext4/ ตรวจด้วย e2fsck ของ Linux

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

pub const SECTOR: usize = 512;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    Io,
    NotExt4,
    Damaged(&'static str),
    Unsupported(&'static str),
    Full,
    Name,
}

type Result<T> = core::result::Result<T, Error>;

pub trait Device {
    fn read(&self, sector: u64, data: &mut [u8]) -> Result<()>;
    fn write(&self, sector: u64, data: &[u8]) -> Result<()>;
    fn flush(&self) -> Result<()>; // กลับมาเมื่อทุกอย่างที่เขียนไปแล้วลงจานจริง
}

// ---------- ตัวเลขบนดิสก์ (ext4 = little endian, journal = big endian) ----------

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put32be(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn get_bit(map: &[u8], i: u32) -> bool {
    map[i as usize / 8] & 1 << (i % 8) != 0
}
fn set_bit(map: &mut [u8], i: u32, on: bool) {
    let mask = 1 << (i % 8);
    if on { map[i as usize / 8] |= mask } else { map[i as usize / 8] &= !mask }
}

// ---------- ค่าคงที่ของ ext4 ----------

const MAGIC: u16 = 0xEF53;
pub const ROOT: u32 = 2;
const JOURNAL: u32 = 8;
const FIRST_FREE: u32 = 11; // inode 1-10 สงวนไว้

const COMPAT_JOURNAL: u32 = 0x4;
const INCOMPAT_FILETYPE: u32 = 0x2;
const INCOMPAT_RECOVER: u32 = 0x4; // journal อาจมีงานค้าง
const INCOMPAT_META_BG: u32 = 0x10; // ตารางกลุ่มส่วนหลังไม่ได้อยู่ต้นดิสก์ แต่กระจายอยู่กับกลุ่มของมันเอง (ดิสก์ที่ถูกขยาย)
const INCOMPAT_EXTENTS: u32 = 0x40;
const INCOMPAT_64BIT: u32 = 0x80;
const INCOMPAT_FLEX: u32 = 0x200; // bitmap กับตาราง inode ของกลุ่มวางนอกกลุ่มได้
const RO_SPARSE: u32 = 0x1; // สำเนา superblock มีแค่บางกลุ่ม
const RO_LARGE: u32 = 0x2;
const RO_HUGE: u32 = 0x8;
const RO_DIR_NLINK: u32 = 0x20;
const RO_EXTRA: u32 = 0x40;
// ความสามารถที่เราเขียนให้ถูกต้องได้ ดิสก์ที่มีมากกว่านี้ (เช่น metadata_csum) เปิดอ่านอย่างเดียว
const WRITE_INCOMPAT: u32 = INCOMPAT_FILETYPE | INCOMPAT_RECOVER | INCOMPAT_META_BG | INCOMPAT_EXTENTS | INCOMPAT_FLEX;
const WRITE_RO: u32 = RO_SPARSE | RO_LARGE | RO_HUGE | RO_DIR_NLINK | RO_EXTRA;
const READ_INCOMPAT: u32 = WRITE_INCOMPAT | INCOMPAT_64BIT | 0x2000 | 0x4000; // + csum seed, large dir

const FLAG_EXTENTS: u32 = 0x8_0000;
const FLAG_INDEX: u32 = 0x1000;
const FLAG_HUGE: u32 = 0x4_0000;
const FLAG_INLINE: u32 = 0x1000_0000;

pub const KIND: u16 = 0xF000;
pub const FILE: u16 = 0x8000;
pub const DIR: u16 = 0x4000;
pub const LINK: u16 = 0xA000;

const EXTENT_MAGIC: u16 = 0xF30A;
const MAX_EXTENT: u32 = 32768;

const JOURNAL_MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const REVOKE: u32 = 5;

const CACHE: usize = 4096; // block ของโครงสร้างที่จำไว้ได้ (16 MiB)

// ช่วงของไฟล์ (นับเป็น block) อยู่ที่ช่วงไหนของดิสก์ ช่วงที่ไม่มีใน list = รู (อ่านได้ศูนย์)
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Extent {
    pub logical: u32,
    pub len: u32,
    pub start: u64,
    pub blank: bool, // จองไว้แต่ยังไม่เคยเขียน (uninitialized): อ่านได้ศูนย์
}

// ข้อมูลใน inode ส่วนที่คนข้างนอกสนใจ
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Attr {
    pub mode: u16, // ชนิด + สิทธิ์ เช่น 0o100644
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub links: u16,
    pub atime: u32,
    pub mtime: u32,
    pub ctime: u32,
}

// เนื้อของ inode เท่าที่รู้จากตัว inode เอง (each_inode)
pub enum Body {
    Link(String),
    Extents(Vec<Extent>),
    Elsewhere, // ต้องถาม extents / read_file
}

struct Group {
    block_map: u64,
    inode_map: u64,
    inode_table: u64,
    free_blocks: u32,
    free_inodes: u32,
    dirs: u32,
    flags: u16,
    changed: bool,
}

struct Journal {
    blocks: Vec<u64>, // block ที่ n ของ journal อยู่ที่ไหนบนดิสก์
    first: u32,
    sequence: u32,
    at: u32,          // ชุดถัดไปเขียนตรงไหน (วนเป็นวง)
    last: u32,        // ชุดล่าสุดยาวกี่ block: ห้ามทับจนกว่า "สมุดว่างแล้ว" จะลงจานจริง
    head: Vec<u8>, // superblock ของ journal
}

pub struct Volume<D: Device> {
    pub dev: D,
    head: Vec<u8>, // superblock (1024 ไบต์)
    bs: usize,
    first_block: u64, // กลุ่มแรกเริ่มที่ block ไหน (1 เมื่อ block ละ 1 KiB)
    blocks: u64,
    per_group: u32,
    inodes_per_group: u32,
    inode_size: usize,
    desc_size: usize,
    groups: Vec<Group>,
    journal: Option<Journal>,
    read_only: bool,
    cache: BTreeMap<u64, Vec<u8>>,
    dirty: BTreeSet<u64>,    // block ใน cache ที่แก้แล้วรอ commit
    freed: Vec<(u64, u32)>,  // คืนแล้วแต่ห้ามใช้ซ้ำจนกว่า commit: ถ้าไฟดับก่อน ของเก่ายังต้องอยู่ครบ
    hint: u64,               // หาที่ว่างต่อจากตรงนี้ ไฟล์ที่เขียนไล่กันจะอยู่ใกล้กัน
    first_meta: u64,         // block ของตารางกลุ่มตั้งแต่ลำดับนี้ไปอยู่แบบ META_BG
    limit: u64,              // ห้ามจองตั้งแต่ block นี้ไป (ระหว่างแปลงดิสก์แบบเดิม)
    pub commits: u64,
}

impl<D: Device> Volume<D> {
    // ---------- เปิดดิสก์ ----------

    pub fn mount(dev: D, sectors: u64) -> Result<Volume<D>> {
        let mut head = vec![0u8; 1024];
        if sectors < 8 {
            return Err(Error::NotExt4);
        }
        dev.read(2, &mut head)?;
        if le16(&head, 0x38) != MAGIC {
            return Err(Error::NotExt4);
        }
        let mut v = Volume {
            dev,
            head,
            bs: 0,
            first_block: 0,
            blocks: 0,
            per_group: 0,
            inodes_per_group: 0,
            inode_size: 0,
            desc_size: 32,
            groups: Vec::new(),
            journal: None,
            read_only: false,
            cache: BTreeMap::new(),
            dirty: BTreeSet::new(),
            freed: Vec::new(),
            hint: 0,
            first_meta: u64::MAX,
            limit: u64::MAX,
            commits: 0,
        };
        v.load(sectors)?;
        if v.open_journal()? {
            // เขียนงานที่ค้างใน journal ลงที่จริงไปแล้ว: ทุกอย่างที่อ่านไว้อาจเก่า อ่านใหม่หมด
            v.cache.clear();
            let mut head = vec![0u8; 1024];
            v.dev.read(2, &mut head)?;
            v.head = head;
            v.load(sectors)?;
        }
        Ok(v)
    }

    fn load(&mut self, sectors: u64) -> Result<()> {
        let h = &self.head;
        let log = le32(h, 0x18);
        if log > 6 {
            return Err(Error::Damaged("block size"));
        }
        self.bs = 1024 << log;
        self.first_block = le32(h, 0x14) as u64;
        self.per_group = le32(h, 0x20);
        self.inodes_per_group = le32(h, 0x28);
        let (incompat, ro) = (le32(h, 0x60), le32(h, 0x64));
        if incompat & !READ_INCOMPAT != 0 {
            return Err(Error::Unsupported("this disk uses features of ext4 we can't read"));
        }
        self.read_only = incompat & !WRITE_INCOMPAT != 0 || ro & !WRITE_RO != 0 || le32(h, 0x5C) & COMPAT_JOURNAL == 0;
        self.inode_size = if le32(h, 0x4C) == 0 { 128 } else { le16(h, 0x58) as usize };
        self.desc_size = if incompat & INCOMPAT_64BIT != 0 { (le16(h, 0xFE) as usize).max(32) } else { 32 };
        self.blocks = le32(h, 0x04) as u64 | if incompat & INCOMPAT_64BIT != 0 { (le32(h, 0x150) as u64) << 32 } else { 0 };
        let full = 8 * self.bs as u32;
        if self.per_group == 0 || self.per_group > full || self.inodes_per_group == 0 || self.inodes_per_group > full {
            return Err(Error::Damaged("group size"));
        }
        if self.inode_size < 128 || self.inode_size > self.bs || !self.inode_size.is_power_of_two() || self.desc_size > self.bs {
            return Err(Error::Damaged("inode size"));
        }
        if self.blocks <= self.first_block || self.blocks.saturating_mul(self.bs as u64 / SECTOR as u64) > sectors {
            return Err(Error::Damaged("the disk is smaller than its file system"));
        }
        self.first_meta = if incompat & INCOMPAT_META_BG != 0 { le32(h, 0x104) as u64 } else { u64::MAX };
        let count = (self.blocks - self.first_block).div_ceil(self.per_group as u64);
        self.groups.clear();
        for g in 0..count {
            let (block, at) = self.descriptor(g as usize);
            let wide = self.desc_size >= 64;
            let last = self.blocks;
            let d = &self.get(block)?[at..];
            let place = |low: usize, high: usize| le32(d, low) as u64 | if wide { (le32(d, high) as u64) << 32 } else { 0 };
            let group = Group {
                block_map: place(0, 0x20),
                inode_map: place(4, 0x24),
                inode_table: place(8, 0x28),
                free_blocks: le16(d, 12) as u32 | if wide { (le16(d, 0x2C) as u32) << 16 } else { 0 },
                free_inodes: le16(d, 14) as u32 | if wide { (le16(d, 0x2E) as u32) << 16 } else { 0 },
                dirs: le16(d, 16) as u32 | if wide { (le16(d, 0x30) as u32) << 16 } else { 0 },
                flags: le16(d, 18),
                changed: false,
            };
            if group.block_map == 0 || group.block_map >= last || group.inode_map == 0 || group.inode_map >= last || group.inode_table == 0 || group.inode_table >= last {
                return Err(Error::Damaged("group table"));
            }
            self.groups.push(group);
        }
        self.hint = self.first_block;
        Ok(())
    }

    // ใบบอกข้อมูลของกลุ่ม g อยู่ที่ block ไหน ไบต์ที่เท่าไร
    fn descriptor(&self, g: usize) -> (u64, usize) {
        let per_block = self.bs / self.desc_size;
        let (table, at) = ((g / per_block) as u64, g % per_block * self.desc_size);
        if table < self.first_meta {
            return (self.first_block + 1 + table, at);
        }
        (self.own_table(g / per_block * per_block), at)
    }

    // META_BG: ตารางของชุดกลุ่มนี้อยู่ต้นกลุ่ม g (ถัดจากสำเนา superblock ถ้ามี)
    fn own_table(&self, g: usize) -> u64 {
        self.group_start(g) + Self::has_copy(g) as u64
    }

    // กลุ่มนี้มีสำเนา superblock ไหม: 0, 1 และเลขยกกำลังของ 3 5 7 (sparse_super)
    fn has_copy(g: usize) -> bool {
        g <= 1 || [3usize, 5, 7].iter().any(|&p| { let mut n = p; while n < g { n *= p } n == g })
    }

    // block ต้นกลุ่ม g ที่เป็นของสำเนา superblock และตารางกลุ่ม
    fn head_blocks(&self, g: usize) -> u64 {
        let per_block = self.bs / self.desc_size;
        let copy = Self::has_copy(g) as u64;
        if (g / per_block) as u64 >= self.first_meta {
            // ตารางแบบ META_BG มีสามชุด: กลุ่มแรก กลุ่มที่สอง และกลุ่มสุดท้ายของชุด
            return copy + (g % per_block <= 1 || g % per_block == per_block - 1) as u64;
        }
        copy * (1 + self.old_tables())
    }

    fn old_tables(&self) -> u64 {
        ((self.groups.len() * self.desc_size).div_ceil(self.bs) as u64).min(self.first_meta)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn block_size(&self) -> usize {
        self.bs
    }

    pub fn total_bytes(&self) -> u64 {
        self.blocks * self.bs as u64
    }

    pub fn free_bytes(&self) -> u64 {
        self.groups.iter().map(|g| g.free_blocks as u64).sum::<u64>() * self.bs as u64
    }

    pub fn free_inodes(&self) -> u32 {
        self.groups.iter().map(|g| g.free_inodes).sum()
    }

    // ---------- อ่าน/เขียน block ----------

    fn sector(&self, block: u64) -> u64 {
        block * (self.bs / SECTOR) as u64
    }

    fn read_block(&self, block: u64) -> Result<Vec<u8>> {
        if block >= self.blocks {
            return Err(Error::Damaged("block number"));
        }
        let mut data = vec![0u8; self.bs];
        self.dev.read(self.sector(block), &mut data)?;
        Ok(data)
    }

    // block ของโครงสร้าง (ผ่าน cache)
    fn get(&mut self, block: u64) -> Result<&Vec<u8>> {
        if !self.cache.contains_key(&block) {
            let data = self.read_block(block)?;
            self.shrink_cache();
            self.cache.insert(block, data);
        }
        Ok(&self.cache[&block])
    }

    fn shrink_cache(&mut self) {
        if self.cache.len() >= CACHE + self.dirty.len() {
            let dirty = &self.dirty;
            self.cache.retain(|b, _| dirty.contains(b));
        }
    }

    // เหมือน get แต่จะแก้: เข้า journal ตอน commit
    fn edit(&mut self, block: u64) -> Result<&mut Vec<u8>> {
        self.get(block)?;
        self.dirty.insert(block);
        Ok(self.cache.get_mut(&block).unwrap())
    }

    // block ใหม่ที่เพิ่งจอง: เริ่มจากศูนย์ ไม่ต้องอ่านของเก่า
    fn fresh(&mut self, block: u64) -> &mut Vec<u8> {
        self.shrink_cache();
        self.cache.insert(block, vec![0u8; self.bs]);
        self.dirty.insert(block);
        self.cache.get_mut(&block).unwrap()
    }

    // ---------- จอง/คืน block ----------

    fn group_start(&self, g: usize) -> u64 {
        self.first_block + g as u64 * self.per_group as u64
    }

    fn group_len(&self, g: usize) -> u32 {
        (self.blocks - self.group_start(g)).min(self.per_group as u64) as u32
    }

    // จองช่วงว่างติดกันให้ยาวที่สุดเท่าที่หาได้ ไม่เกิน want
    fn take_run(&mut self, want: u32) -> Result<(u64, u32)> {
        let want = want.min(MAX_EXTENT).min(self.per_group);
        let first = ((self.hint.max(self.first_block) - self.first_block) / self.per_group as u64) as usize % self.groups.len();
        let from = ((self.hint.max(self.first_block) - self.first_block) % self.per_group as u64) as u32;
        let mut best = (0usize, 0u32, 0u32); // (กลุ่ม, เริ่ม, ยาว)
        // กลุ่มแรกหาสองรอบ: ตั้งแต่ hint ก่อน ครบทุกกลุ่มแล้วค่อยกลับมาหาส่วนก่อน hint
        for step in 0..=self.groups.len() {
            let g = (first + step) % self.groups.len();
            if self.groups[g].free_blocks == 0 {
                continue;
            }
            let len = self.group_len(g).min(self.limit.saturating_sub(self.group_start(g)).min(u32::MAX as u64) as u32);
            let start = if step == 0 { from } else { 0 };
            let map = self.get(self.groups[g].block_map)?;
            let (mut i, mut run) = (start, 0u32);
            while i < len {
                // 8 บิตเต็มหมด = ข้ามทีเดียว
                if i % 8 == 0 && map[i as usize / 8] == 0xFF {
                    run = 0;
                    i += 8;
                    continue;
                }
                if get_bit(map, i) {
                    run = 0;
                } else {
                    run += 1;
                    if run > best.2 {
                        best = (g, i + 1 - run, run);
                        if run == want {
                            break;
                        }
                    }
                }
                i += 1;
            }
            if best.2 == want {
                break;
            }
        }
        let (g, start, len) = best;
        if len == 0 {
            return Err(Error::Full);
        }
        let map = self.edit(self.groups[g].block_map)?;
        (start..start + len).for_each(|i| set_bit(map, i, true));
        self.groups[g].free_blocks = self.groups[g].free_blocks.saturating_sub(len);
        self.groups[g].changed = true;
        let block = self.group_start(g) + start as u64;
        self.hint = block + len as u64;
        Ok((block, len))
    }

    fn take_block(&mut self) -> Result<u64> {
        Ok(self.take_run(1)?.0)
    }

    pub fn give_back(&mut self, start: u64, len: u32) {
        if len > 0 {
            self.freed.push((start, len));
        }
    }

    // จอง count block คืนเป็นช่วง ๆ (ได้ไม่ครบ = คืนหมดแล้วบอกว่าเต็ม)
    pub fn allocate(&mut self, count: u32) -> Result<Vec<(u64, u32)>> {
        let mut out: Vec<(u64, u32)> = Vec::new();
        let mut left = count;
        while left > 0 {
            match self.take_run(left) {
                Ok((start, len)) => {
                    match out.last_mut() {
                        Some(last) if last.0 + last.1 as u64 == start => last.1 += len,
                        _ => out.push((start, len)),
                    }
                    left -= len;
                }
                Err(e) => {
                    out.into_iter().for_each(|(s, l)| self.give_back(s, l));
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    // ---------- inode ----------

    fn inode_place(&self, ino: u32) -> Result<(u64, usize)> {
        if ino == 0 || (ino - 1) / self.inodes_per_group >= self.groups.len() as u32 {
            return Err(Error::Damaged("inode number"));
        }
        let (g, i) = ((ino - 1) / self.inodes_per_group, (ino - 1) % self.inodes_per_group);
        let at = i as usize * self.inode_size;
        Ok((self.groups[g as usize].inode_table + (at / self.bs) as u64, at % self.bs))
    }

    fn inode(&mut self, ino: u32) -> Result<Vec<u8>> {
        let (block, at) = self.inode_place(ino)?;
        let size = self.inode_size;
        Ok(self.get(block)?[at..at + size].to_vec())
    }

    fn put_inode(&mut self, ino: u32, raw: &[u8]) -> Result<()> {
        let (block, at) = self.inode_place(ino)?;
        if self.get(block)?[at..at + raw.len()] != *raw {
            self.edit(block)?[at..at + raw.len()].copy_from_slice(raw);
        }
        Ok(())
    }

    fn attr_of(raw: &[u8]) -> Attr {
        let mode = le16(raw, 0);
        Attr {
            mode,
            uid: le16(raw, 2) as u32 | (le16(raw, 0x78) as u32) << 16,
            gid: le16(raw, 0x18) as u32 | (le16(raw, 0x7A) as u32) << 16,
            size: le32(raw, 4) as u64 | (le32(raw, 0x6C) as u64) << 32,
            links: le16(raw, 0x1A),
            atime: le32(raw, 8),
            ctime: le32(raw, 12),
            mtime: le32(raw, 16),
        }
    }

    pub fn attr(&mut self, ino: u32) -> Result<Attr> {
        Ok(Self::attr_of(&self.inode(ino)?))
    }

    // แก้ข้อมูลใน inode (ไม่แตะที่อยู่ของข้อมูล)
    pub fn set_attr(&mut self, ino: u32, a: &Attr) -> Result<()> {
        let mut raw = self.inode(ino)?;
        Self::fill_attr(&mut raw, a);
        self.put_inode(ino, &raw)
    }

    fn fill_attr(raw: &mut [u8], a: &Attr) {
        put16(raw, 0, a.mode);
        put16(raw, 2, a.uid as u16);
        put16(raw, 0x78, (a.uid >> 16) as u16);
        put16(raw, 0x18, a.gid as u16);
        put16(raw, 0x7A, (a.gid >> 16) as u16);
        put32(raw, 4, a.size as u32);
        put32(raw, 0x6C, (a.size >> 32) as u32);
        put16(raw, 0x1A, a.links);
        put32(raw, 8, a.atime);
        put32(raw, 12, a.ctime);
        put32(raw, 16, a.mtime);
    }

    // จอง inode ใหม่ ใกล้โฟลเดอร์แม่
    pub fn new_inode(&mut self, parent: u32, a: &Attr) -> Result<u32> {
        let home = ((parent.max(1) - 1) / self.inodes_per_group) as usize;
        let is_dir = a.mode & KIND == DIR;
        for step in 0..self.groups.len() {
            let g = (home + step) % self.groups.len();
            if self.groups[g].free_inodes == 0 {
                continue;
            }
            let count = self.inodes_per_group;
            let skip = if g == 0 { FIRST_FREE - 1 } else { 0 };
            let map = self.get(self.groups[g].inode_map)?;
            let mut i = skip;
            while i < count && get_bit(map, i) {
                i += if i % 8 == 0 && map[i as usize / 8] == 0xFF { 8 } else { 1 };
            }
            if i >= count {
                continue;
            }
            set_bit(self.edit(self.groups[g].inode_map)?, i, true);
            self.groups[g].free_inodes -= 1;
            self.groups[g].dirs += is_dir as u32;
            self.groups[g].changed = true;
            let ino = g as u32 * self.inodes_per_group + i + 1;
            let mut raw = vec![0u8; self.inode_size];
            Self::fill_attr(&mut raw, a);
            put32(&mut raw, 0x64, a.ctime ^ ino.wrapping_mul(0x9E37_79B1)); // generation
            if self.inode_size > 128 {
                put16(&mut raw, 0x80, 32); // extra_isize
                put32(&mut raw, 0x90, a.ctime); // เวลาเกิด
            }
            if matches!(a.mode & KIND, FILE | DIR | LINK) {
                put32(&mut raw, 0x20, FLAG_EXTENTS);
                Self::empty_tree(&mut raw[0x28..0x64]);
            }
            self.put_inode(ino, &raw)?;
            return Ok(ino);
        }
        Err(Error::Full)
    }

    // ลบ inode และคืนทุก block ของมัน
    pub fn free_inode(&mut self, ino: u32, now: u32) -> Result<()> {
        let mut raw = self.inode(ino)?;
        let is_dir = le16(&raw, 0) & KIND == DIR;
        if !Self::has_no_blocks(&raw) {
            let (extents, tree) = self.tree(&raw)?;
            extents.iter().for_each(|e| self.give_back(e.start, e.len));
            tree.into_iter().for_each(|b| self.drop_meta(b));
        }
        raw[..].fill(0);
        put32(&mut raw, 0x14, now.max(1)); // เวลาลบ
        self.put_inode(ino, &raw)?;
        let (g, i) = (((ino - 1) / self.inodes_per_group) as usize, (ino - 1) % self.inodes_per_group);
        set_bit(self.edit(self.groups[g].inode_map)?, i, false);
        self.groups[g].free_inodes += 1;
        self.groups[g].dirs = self.groups[g].dirs.saturating_sub(is_dir as u32);
        self.groups[g].changed = true;
        Ok(())
    }

    // block ของโครงสร้างที่เลิกใช้: ไม่ต้องเขียนอีกแล้ว
    fn drop_meta(&mut self, block: u64) {
        self.cache.remove(&block);
        self.dirty.remove(&block);
        self.give_back(block, 1);
    }

    // เลข inode ที่ใช้อยู่ทั้งหมด พร้อมข้อมูล (ตอนเปิดเครื่อง: อ่านตารางเรียงกันรวดเดียว)
    pub fn each_inode(&mut self, mut visit: impl FnMut(u32, Attr, Body)) -> Result<()> {
        for g in 0..self.groups.len() {
            if self.groups[g].flags & 1 != 0 {
                continue; // INODE_UNINIT: ยังไม่เคยใช้กลุ่มนี้
            }
            let count = self.inodes_per_group;
            let map = self.get(self.groups[g].inode_map)?.clone();
            let Some(last) = (0..count).rev().find(|&i| get_bit(&map, i)) else { continue };
            let per_block = (self.bs / self.inode_size) as u32;
            let table = self.groups[g].inode_table;
            let blocks = last / per_block + 1;
            // ทีละ 1 MiB: เร็วกว่าทีละ block มาก
            let batch = ((1 << 20) / self.bs) as u32;
            for from in (0..blocks).step_by(batch as usize) {
                let n = batch.min(blocks - from);
                let mut data = vec![0u8; n as usize * self.bs];
                self.dev.read(self.sector(table + from as u64), &mut data)?;
                for b in 0..n {
                    // block ที่แก้ค้างไว้ใหม่กว่าบนดิสก์
                    if let Some(newer) = self.cache.get(&(table + (from + b) as u64)) {
                        data[b as usize * self.bs..][..self.bs].copy_from_slice(newer);
                    }
                }
                for i in from * per_block..((from + n) * per_block).min(count) {
                    if get_bit(&map, i) {
                        let raw = &data[(i - from * per_block) as usize * self.inode_size..][..self.inode_size];
                        let ino = g as u32 * count + i + 1;
                        let body = match Self::body_of(raw) {
                            Body::Extents(list) if list.iter().any(|e| e.len == 0 || e.start == 0 || e.start + e.len as u64 > self.blocks) => Body::Elsewhere,
                            body => body,
                        };
                        visit(ino, Self::attr_of(raw), body);
                    }
                }
            }
        }
        Ok(())
    }

    // สิ่งที่รู้จาก inode อย่างเดียวโดยไม่ต้องอ่านดิสก์เพิ่ม: ปลายทางของลิงก์สั้น หรือที่อยู่ข้อมูลถ้าต้นไม้มีชั้นเดียว
    fn body_of(raw: &[u8]) -> Body {
        if le16(raw, 0) & KIND != LINK && Self::has_no_blocks(raw) {
            return Body::Elsewhere;
        }
        if Self::has_no_blocks(raw) {
            return Body::Link(String::from_utf8_lossy(&raw[0x28..0x28 + le32(raw, 4) as usize]).into_owned());
        }
        let node = &raw[0x28..0x64];
        let count = le16(node, 2) as usize;
        if le32(raw, 0x20) & (FLAG_EXTENTS | FLAG_INLINE) != FLAG_EXTENTS || le16(node, 0) != EXTENT_MAGIC || le16(node, 6) != 0 || count > 4 {
            return Body::Elsewhere;
        }
        let mut out: Vec<Extent> = (0..count).map(|i| Self::extent_of(&node[12 + i * 12..][..12])).collect();
        out.sort_by_key(|e| e.logical);
        Body::Extents(out)
    }

    fn extent_of(e: &[u8]) -> Extent {
        let len = le16(e, 4) as u32;
        let blank = len > MAX_EXTENT;
        Extent { logical: le32(e, 0), len: if blank { len - MAX_EXTENT } else { len }, start: le32(e, 8) as u64 | (le16(e, 6) as u64) << 32, blank }
    }

    // ---------- ข้อมูลของไฟล์อยู่ที่ไหน (extent tree) ----------

    fn empty_tree(area: &mut [u8]) {
        area.fill(0);
        put16(area, 0, EXTENT_MAGIC);
        put16(area, 4, 4); // ใส่ได้ 4 รายการใน inode
    }

    // inode ที่ช่อง "ข้อมูลอยู่ไหน" ไม่ใช่ที่อยู่ของ block: symlink สั้น (< 60 ไบต์) เก็บปลายทางไว้ตรงนั้นเลย
    // ไฟล์อุปกรณ์เก็บหมายเลขอุปกรณ์ ท่อมีชื่อกับ socket ว่าง
    fn has_no_blocks(raw: &[u8]) -> bool {
        match le16(raw, 0) & KIND {
            LINK => le32(raw, 0x20) & FLAG_EXTENTS == 0 && le32(raw, 4) < 60,
            FILE | DIR => false,
            _ => true,
        }
    }

    // คืน (extent เรียงตามตำแหน่งในไฟล์, block ที่ใช้เก็บต้นไม้)
    fn tree(&mut self, raw: &[u8]) -> Result<(Vec<Extent>, Vec<u64>)> {
        let (mut out, mut used) = (Vec::new(), Vec::new());
        let flags = le32(raw, 0x20);
        if flags & FLAG_INLINE != 0 {
            return Err(Error::Unsupported("inline data"));
        }
        if flags & FLAG_EXTENTS != 0 {
            self.walk_tree(&raw[0x28..0x64], None, &mut out, &mut used)?;
            out.sort_by_key(|e| e.logical);
        } else {
            self.old_map(raw, &mut out, &mut used)?;
        }
        Ok((out, used))
    }

    fn walk_tree(&mut self, node: &[u8], expect: Option<u16>, out: &mut Vec<Extent>, used: &mut Vec<u64>) -> Result<()> {
        let (count, depth) = (le16(node, 2) as usize, le16(node, 6));
        if le16(node, 0) != EXTENT_MAGIC || 12 + count * 12 > node.len() || depth > 5 || expect.is_some_and(|d| d != depth) {
            return Err(Error::Damaged("extent tree"));
        }
        for i in 0..count {
            let e = &node[12 + i * 12..][..12];
            if depth == 0 {
                let e = Self::extent_of(e);
                if e.len == 0 || e.start == 0 || e.start + e.len as u64 > self.blocks {
                    return Err(Error::Damaged("extent"));
                }
                out.push(e);
            } else {
                let child = le32(e, 4) as u64 | (le16(e, 8) as u64) << 32;
                let data = self.get(child)?.clone();
                used.push(child);
                self.walk_tree(&data, Some(depth - 1), out, used)?;
            }
        }
        Ok(())
    }

    // แบบ ext2/ext3: จดทีละ block (12 ช่องตรง + ช่องที่ชี้ไปตาราง 1, 2, 3 ชั้น) เราอ่านได้ แต่ไม่เขียนแบบนี้
    fn old_map(&mut self, raw: &[u8], out: &mut Vec<Extent>, used: &mut Vec<u64>) -> Result<()> {
        let add = |out: &mut Vec<Extent>, logical: u32, block: u32| match out.last_mut() {
            Some(e) if e.logical + e.len == logical && e.start + e.len as u64 == block as u64 => e.len += 1,
            _ => out.push(Extent { logical, len: 1, start: block as u64, blank: false }),
        };
        let blocks = Self::attr_of(raw).size.div_ceil(self.bs as u64);
        for i in 0..12u32 {
            let b = le32(raw, 0x28 + i as usize * 4);
            if b != 0 && (i as u64) < blocks {
                add(out, i, b);
            }
        }
        let per = self.bs as u64 / 4;
        let mut base = 12u64;
        for level in 1..=3u32 {
            let top = le32(raw, 0x28 + 44 + level as usize * 4);
            if top != 0 {
                let mut stack = vec![(top, level, base)];
                while let Some((block, level, at)) = stack.pop() {
                    let table = self.get(block as u64)?.clone();
                    used.push(block as u64);
                    let span = per.pow(level - 1);
                    for i in (0..per).rev() {
                        let child = le32(&table, i as usize * 4);
                        if child != 0 && level > 1 {
                            stack.push((child, level - 1, at + i * span));
                        }
                    }
                    if level == 1 {
                        for i in 0..per {
                            let child = le32(&table, i as usize * 4);
                            if child != 0 && at + i < blocks {
                                add(out, (at + i) as u32, child);
                            }
                        }
                    }
                }
            }
            base += per.pow(level);
        }
        Ok(())
    }

    pub fn extents(&mut self, ino: u32) -> Result<Vec<Extent>> {
        let raw = self.inode(ino)?;
        if Self::has_no_blocks(&raw) {
            return Ok(Vec::new());
        }
        Ok(self.tree(&raw)?.0)
    }

    // บันทึกที่อยู่ข้อมูลชุดใหม่ลง inode พร้อม attr (block ข้อมูลเก่าที่เลิกใช้ คนเรียกคืนเอง)
    pub fn set_extents(&mut self, ino: u32, a: &Attr, extents: &[Extent]) -> Result<()> {
        let mut raw = self.inode(ino)?;
        let mut old = if Self::has_no_blocks(&raw) { Vec::new() } else { self.tree(&raw)?.1 };
        let mut merged: Vec<Extent> = Vec::with_capacity(extents.len());
        for e in extents {
            // extent หนึ่งยาวได้ไม่เกิน 32768 block (แบบ blank 32767)
            let most = if e.blank { MAX_EXTENT - 1 } else { MAX_EXTENT };
            let mut e = *e;
            if let Some(last) = merged.last_mut() {
                if last.blank == e.blank && last.logical + last.len == e.logical && last.start + last.len as u64 == e.start {
                    let n = (most - last.len).min(e.len);
                    last.len += n;
                    e = Extent { logical: e.logical + n, start: e.start + n as u64, len: e.len - n, ..e };
                }
            }
            while e.len > 0 {
                let n = e.len.min(most);
                merged.push(Extent { len: n, ..e });
                e = Extent { logical: e.logical + n, start: e.start + n as u64, len: e.len - n, ..e };
            }
        }
        // ชั้นล่างสุด: รายการ extent, ชั้นบน: (logical แรก, block ลูก)
        let mut entries: Vec<[u8; 12]> = merged
            .iter()
            .map(|e| {
                let mut b = [0u8; 12];
                put32(&mut b, 0, e.logical);
                put16(&mut b, 4, (e.len + if e.blank { MAX_EXTENT } else { 0 }) as u16);
                put16(&mut b, 6, (e.start >> 32) as u16);
                put32(&mut b, 8, e.start as u32);
                b
            })
            .collect();
        let per_block = (self.bs - 12) / 12;
        let mut depth = 0u16;
        let mut tree_blocks = 0u64;
        while entries.len() > 4 {
            let mut above = Vec::new();
            for part in entries.chunks(per_block) {
                // ใช้ block เดิมของต้นไม้ซ้ำได้: ผ่าน journal อยู่แล้ว
                let block = match old.pop() {
                    Some(b) => b,
                    None => self.take_block()?,
                };
                let node = self.fresh(block);
                put16(node, 0, EXTENT_MAGIC);
                put16(node, 2, part.len() as u16);
                put16(node, 4, per_block as u16);
                put16(node, 6, depth);
                part.iter().enumerate().for_each(|(i, e)| node[12 + i * 12..][..12].copy_from_slice(e));
                let mut up = [0u8; 12];
                up[0..4].copy_from_slice(&part[0][0..4]);
                put32(&mut up, 4, block as u32);
                put16(&mut up, 8, (block >> 32) as u16);
                above.push(up);
                tree_blocks += 1;
            }
            entries = above;
            depth += 1;
        }
        old.into_iter().for_each(|b| self.drop_meta(b));
        Self::fill_attr(&mut raw, a);
        let flags = le32(&raw, 0x20) & !(FLAG_INDEX | FLAG_HUGE) | FLAG_EXTENTS;
        put32(&mut raw, 0x20, flags);
        let area = &mut raw[0x28..0x64];
        Self::empty_tree(area);
        put16(area, 2, entries.len() as u16);
        put16(area, 6, depth);
        entries.iter().enumerate().for_each(|(i, e)| area[12 + i * 12..][..12].copy_from_slice(e));
        let blocks = merged.iter().map(|e| e.len as u64).sum::<u64>() + tree_blocks;
        let sectors = blocks * (self.bs / SECTOR) as u64;
        put32(&mut raw, 0x1C, sectors as u32);
        put16(&mut raw, 0x74, (sectors >> 32) as u16);
        self.put_inode(ino, &raw)
    }

    // อ่านช่วงของไฟล์ตาม extent (from = ไบต์ในไฟล์) ไม่ผ่าน cache และไม่ต้องมี &mut
    pub fn read_extents(dev: &D, bs: usize, extents: &[Extent], from: u64, out: &mut [u8]) -> Result<()> {
        out.fill(0);
        let end = from + out.len() as u64;
        let first = extents.partition_point(|e| (e.logical as u64 + e.len as u64) * bs as u64 <= from);
        for e in &extents[first..] {
            let (a, b) = (e.logical as u64 * bs as u64, (e.logical as u64 + e.len as u64) * bs as u64);
            if a >= end {
                break;
            }
            if e.blank {
                continue;
            }
            let (a2, b2) = (a.max(from), b.min(end));
            let disk = e.start * bs as u64 + (a2 - a);
            let target = &mut out[(a2 - from) as usize..(b2 - from) as usize];
            let sector = disk / SECTOR as u64;
            let head = (disk % SECTOR as u64) as usize;
            if head == 0 && target.len() % SECTOR == 0 {
                dev.read(sector, target)?;
            } else {
                // ปลายไม่ตรง sector: ส่วนใหญ่อ่านตรงลงที่จริง เศษท้ายผ่านที่พัก
                let whole = if head == 0 { target.len() / SECTOR * SECTOR } else { 0 };
                if whole > 0 {
                    dev.read(sector, &mut target[..whole])?;
                }
                let rest = &mut target[whole..];
                let mut buffer = vec![0u8; (head + rest.len()).div_ceil(SECTOR) * SECTOR];
                dev.read(sector + (whole / SECTOR) as u64, &mut buffer)?;
                rest.copy_from_slice(&buffer[head..head + rest.len()]);
            }
        }
        Ok(())
    }

    pub fn read_file_limited(&mut self, ino: u32, limit: usize) -> Result<Vec<u8>> {
        let raw = self.inode(ino)?;
        let size = usize::try_from(Self::attr_of(&raw).size).map_err(|_| Error::Unsupported("file too big"))?;
        if size > limit {
            return Err(Error::Unsupported("file too big"));
        }
        if Self::has_no_blocks(&raw) {
            let size = if le16(&raw, 0) & KIND == LINK { size.min(60) } else { 0 };
            return Ok(raw[0x28..0x28 + size].to_vec());
        }
        let extents = self.tree(&raw)?.0;
        let mut out = vec![0u8; size];
        Self::read_extents(&self.dev, self.bs, &extents, 0, &mut out)?;
        Ok(out)
    }

    #[allow(dead_code)]
    pub fn read_file(&mut self, ino: u32) -> Result<Vec<u8>> {
        self.read_file_limited(ino, usize::MAX)
    }

    // เตรียมเขียนข้อมูลใหม่แบบ copy-on-write
    //   old = extent เดิม, changed = ช่วง block ของไฟล์ที่เนื้อหาเปลี่ยน (เรียงแล้ว ไม่ซ้อน), blocks = ความยาวใหม่
    // คืน (extent ชุดใหม่, (block ในไฟล์, block บนดิสก์, จำนวน) ที่คนเรียกต้องเขียนข้อมูลลงไปก่อน commit)
    // ช่วงเดิมที่เลิกใช้ถูกคืนให้แล้ว (มีผลหลัง commit)
    pub fn replace(&mut self, old: &[Extent], changed: &[Range<u32>], blocks: u32) -> Result<(Vec<Extent>, Vec<(u32, u64, u32)>)> {
        let need: u32 = changed.iter().map(|r| r.end - r.start).sum();
        let mut runs = self.allocate(need)?.into_iter();
        let mut run = (0u64, 0u32);
        let (mut fresh, mut writes) = (Vec::new(), Vec::new());
        for r in changed {
            let mut at = r.start;
            while at < r.end {
                if run.1 == 0 {
                    run = runs.next().ok_or(Error::Full)?;
                }
                let n = run.1.min(r.end - at);
                fresh.push(Extent { logical: at, len: n, start: run.0, blank: false });
                writes.push((at, run.0, n));
                run = (run.0 + n as u64, run.1 - n);
                at += n;
            }
        }
        // เก็บส่วนของเดิมที่ไม่เปลี่ยน คืนส่วนที่ถูกแทนหรือถูกตัดท้าย
        let mut kept = Vec::new();
        for e in old {
            let (mut a, end) = (e.logical, e.logical + e.len);
            let mut cuts: Vec<Range<u32>> = changed.iter().filter(|r| r.start < end && r.end > a).cloned().collect();
            cuts.push(blocks..u32::MAX);
            for c in cuts {
                let (from, to) = (c.start.clamp(a, end), c.end.clamp(a, end));
                if from > a {
                    kept.push(Extent { logical: a, len: from - a, start: e.start + (a - e.logical) as u64, blank: e.blank });
                }
                if to > from {
                    self.give_back(e.start + (from - e.logical) as u64, to - from);
                }
                a = a.max(to);
            }
            if a < end {
                kept.push(Extent { logical: a, len: end - a, start: e.start + (a - e.logical) as u64, blank: e.blank });
            }
        }
        fresh.extend(kept);
        fresh.sort_by_key(|e| e.logical);
        // ช่วงที่ต่อกันพอดีรวมเป็นช่วงเดียว
        let mut merged: Vec<Extent> = Vec::with_capacity(fresh.len());
        for e in fresh {
            match merged.last_mut() {
                Some(l) if l.blank == e.blank && l.logical + l.len == e.logical && l.start + l.len as u64 == e.start => l.len += e.len,
                _ => merged.push(e),
            }
        }
        Ok((merged, writes))
    }

    // เขียนทั้งไฟล์ในคำสั่งเดียว (โฟลเดอร์ตัวอย่าง, ทดสอบ, แปลงดิสก์)
    pub fn write_file(&mut self, ino: u32, a: &Attr, data: &[u8]) -> Result<()> {
        let old = self.extents(ino)?;
        let blocks = data.len().div_ceil(self.bs) as u32;
        let (extents, writes) = self.replace(&old, core::slice::from_ref(&(0..blocks)), blocks)?;
        for (logical, start, len) in writes {
            Self::write_run(&self.dev, self.bs, data, logical, start, len)?;
        }
        self.set_extents(ino, &Attr { size: data.len() as u64, ..*a }, &extents)
    }

    // เขียนข้อมูลส่วน block logical..logical+len ของไฟล์ลงดิสก์ที่ start (ท้ายไฟล์เติมศูนย์ให้เต็ม block)
    pub fn write_run(dev: &D, bs: usize, data: &[u8], logical: u32, start: u64, len: u32) -> Result<()> {
        let from = logical as usize * bs;
        let to = (from + len as usize * bs).min(data.len());
        let sector = start * (bs / SECTOR) as u64;
        let whole = (to - from) / bs * bs;
        if whole > 0 {
            dev.write(sector, &data[from..from + whole])?;
        }
        if from + whole < to {
            let mut last = vec![0u8; bs];
            last[..to - from - whole].copy_from_slice(&data[from + whole..to]);
            dev.write(sector + (whole / SECTOR) as u64, &last)?;
        }
        Ok(())
    }

    pub fn write_link(&mut self, ino: u32, a: &Attr, target: &str) -> Result<()> {
        let a = Attr { size: target.len() as u64, ..*a };
        if target.len() >= 60 {
            return self.write_file(ino, &a, target.as_bytes());
        }
        let mut raw = self.inode(ino)?;
        Self::fill_attr(&mut raw, &a);
        let flags = le32(&raw, 0x20) & !FLAG_EXTENTS;
        put32(&mut raw, 0x20, flags);
        put32(&mut raw, 0x1C, 0);
        raw[0x28..0x64].fill(0);
        raw[0x28..0x28 + target.len()].copy_from_slice(target.as_bytes());
        self.put_inode(ino, &raw)
    }

    // ---------- โฟลเดอร์ ----------

    fn entry_size(name: usize) -> usize {
        (8 + name + 3) & !3
    }

    fn type_code(mode: u16) -> u8 {
        match mode & KIND {
            FILE => 1,
            DIR => 2,
            0x2000 => 3,
            0x6000 => 4,
            0x1000 => 5,
            0xC000 => 6,
            LINK => 7,
            _ => 0,
        }
    }

    fn dir_blocks(&mut self, ino: u32) -> Result<Vec<u64>> {
        Ok(self.extents(ino)?.iter().flat_map(|e| (0..e.len as u64).map(move |i| e.start + i)).collect())
    }

    // ทุกชื่อในโฟลเดอร์ (ไม่รวม . และ ..)
    pub fn list(&mut self, ino: u32) -> Result<Vec<(String, u32)>> {
        let mut out = Vec::new();
        for block in self.dir_blocks(ino)? {
            let data = self.get(block)?;
            let mut at = 0;
            while at + 8 <= data.len() {
                let (child, size, name) = (le32(data, at), le16(data, at + 4) as usize, data[at + 6] as usize);
                if size < 8 || size % 4 != 0 || at + size > data.len() || 8 + name > size {
                    return Err(Error::Damaged("folder"));
                }
                let text = &data[at + 8..at + 8 + name];
                if child != 0 && text != b"." && text != b".." {
                    out.push((String::from_utf8_lossy(text).into_owned(), child));
                }
                at += size;
            }
        }
        Ok(out)
    }

    // ชื่อนี้ในโฟลเดอร์ชี้ไป inode ไหน
    pub fn lookup(&mut self, dir: u32, name: &str) -> Result<Option<u32>> {
        for block in self.dir_blocks(dir)? {
            let data = self.get(block)?;
            let mut at = 0;
            while at + 8 <= data.len() {
                let (child, size, len) = (le32(data, at), le16(data, at + 4) as usize, data[at + 6] as usize);
                if size < 8 || at + size > data.len() || 8 + len > size {
                    return Err(Error::Damaged("folder"));
                }
                if child != 0 && &data[at + 8..at + 8 + len] == name.as_bytes() {
                    return Ok(Some(child));
                }
                at += size;
            }
        }
        Ok(None)
    }

    fn put_entry(data: &mut [u8], at: usize, size: usize, child: u32, name: &[u8], kind: u8) {
        put32(data, at, child);
        put16(data, at + 4, size as u16);
        data[at + 6] = name.len() as u8;
        data[at + 7] = kind;
        data[at + 8..at + 8 + name.len()].copy_from_slice(name);
    }

    // เนื้อแรกของโฟลเดอร์ใหม่: . กับ ..
    pub fn init_dir(&mut self, ino: u32, parent: u32, a: &Attr) -> Result<()> {
        let block = self.take_block()?;
        let bs = self.bs;
        let data = self.fresh(block);
        Self::put_entry(data, 0, 12, ino, b".", 2);
        Self::put_entry(data, 12, bs - 12, parent, b"..", 2);
        self.set_extents(ino, &Attr { size: bs as u64, ..*a }, &[Extent { logical: 0, len: 1, start: block, blank: false }])
    }

    pub fn set_parent(&mut self, ino: u32, parent: u32) -> Result<()> {
        let first = *self.dir_blocks(ino)?.first().ok_or(Error::Damaged("folder"))?;
        let data = self.edit(first)?;
        if &data[20..22] != b".." {
            return Err(Error::Damaged("folder"));
        }
        put32(data, 12, parent);
        Ok(())
    }

    pub fn add_entry(&mut self, dir: u32, name: &str, child: u32, mode: u16) -> Result<()> {
        if name.is_empty() || name.len() > 255 {
            return Err(Error::Name);
        }
        let need = Self::entry_size(name.len());
        let blocks = self.dir_blocks(dir)?;
        self.no_index(dir)?;
        // จาก block ท้ายก่อน: ที่ว่างมักอยู่ท้าย
        for &block in blocks.iter().rev() {
            let data = self.get(block)?;
            let mut at = 0;
            let mut found = None;
            while at + 8 <= data.len() {
                let (used, size) = (le32(data, at) != 0, le16(data, at + 4) as usize);
                if size < 8 || at + size > data.len() {
                    return Err(Error::Damaged("folder"));
                }
                let own = if used { Self::entry_size(data[at + 6] as usize) } else { 0 };
                if size >= own + need {
                    found = Some((at, own, size));
                    break;
                }
                at += size;
            }
            if let Some((at, own, size)) = found {
                let data = self.edit(block)?;
                if own > 0 {
                    put16(data, at + 4, own as u16);
                }
                Self::put_entry(data, at + own, size - own, child, name.as_bytes(), Self::type_code(mode));
                return Ok(());
            }
        }
        // เต็มทุก block: ต่อท้ายอีกหนึ่ง
        let mut extents = self.extents(dir)?;
        let block = self.take_block()?;
        let bs = self.bs;
        Self::put_entry(self.fresh(block), 0, bs, child, name.as_bytes(), Self::type_code(mode));
        extents.push(Extent { logical: blocks.len() as u32, len: 1, start: block, blank: false });
        let mut a = self.attr(dir)?;
        a.size = (blocks.len() as u64 + 1) * bs as u64;
        self.set_extents(dir, &a, &extents)
    }

    // โฟลเดอร์ที่ Linux ทำดัชนีไว้ (htree): เราไม่ดูแลดัชนี จึงปลดธงออก เนื้อในอ่านแบบเรียงได้เหมือนเดิม
    fn no_index(&mut self, dir: u32) -> Result<()> {
        let mut raw = self.inode(dir)?;
        let flags = le32(&raw, 0x20);
        if flags & FLAG_INDEX != 0 {
            put32(&mut raw, 0x20, flags & !FLAG_INDEX);
            self.put_inode(dir, &raw)?;
        }
        Ok(())
    }

    pub fn remove_entry(&mut self, dir: u32, name: &str) -> Result<()> {
        self.no_index(dir)?;
        for block in self.dir_blocks(dir)? {
            let data = self.get(block)?;
            let (mut at, mut before) = (0usize, None);
            while at + 8 <= data.len() {
                let size = le16(data, at + 4) as usize;
                if size < 8 || at + size > data.len() {
                    return Err(Error::Damaged("folder"));
                }
                if le32(data, at) != 0 && &data[at + 8..at + 8 + data[at + 6] as usize] == name.as_bytes() {
                    let data = self.edit(block)?;
                    match before {
                        // รวมที่ว่างเข้ากับรายการก่อนหน้า
                        Some(p) => {
                            let joined = le16(data, p + 4) + size as u16;
                            put16(data, p + 4, joined);
                            data[at..at + size].fill(0);
                        }
                        None => put32(data, at, 0),
                    }
                    return Ok(());
                }
                before = Some(at);
                at += size;
            }
        }
        Err(Error::Damaged("name is not in its folder"))
    }

    // ---------- journal ----------

    // เปิด journal และทำงานที่ค้างให้เสร็จ คืน true = มีการเขียนทับของบนดิสก์
    fn open_journal(&mut self) -> Result<bool> {
        if le32(&self.head, 0x5C) & COMPAT_JOURNAL == 0 {
            return Ok(false);
        }
        let ino = le32(&self.head, 0xE0);
        if ino == 0 {
            self.read_only = true; // journal อยู่ดิสก์อื่น
            return Ok(false);
        }
        let blocks = self.dir_blocks(ino)?;
        let head = self.read_block(*blocks.first().ok_or(Error::Damaged("journal"))?)?;
        let (kind, incompat) = (be32(&head, 4), be32(&head, 0x28));
        if be32(&head, 0) != JOURNAL_MAGIC || !(3..=4).contains(&kind) || be32(&head, 0xC) as usize != self.bs {
            return Err(Error::Damaged("journal"));
        }
        let length = be32(&head, 0x10).min(blocks.len() as u32);
        let first = be32(&head, 0x14);
        let start = be32(&head, 0x1C);
        if first == 0 || first >= length || (start != 0 && (start < first || start >= length)) {
            return Err(Error::Damaged("journal"));
        }
        let blocks = blocks[..length as usize].to_vec();
        let mut journal = Journal { blocks, first, sequence: be32(&head, 0x18), at: first, last: 0, head };
        // 1 = revoke, 2 = 64 บิต, 0x10 = checksum v3: อ่านได้แค่แบบที่เราเขียน (และ revoke)
        if kind != 4 || incompat & !1 != 0 {
            self.read_only = true;
            if start != 0 {
                return Err(Error::Unsupported("the journal of this disk has unfinished work: open it once in Linux"));
            }
            return Ok(false);
        }
        let mut replayed = false;
        if start != 0 {
            let done = self.replay(&mut journal, start)?;
            journal.sequence = journal.sequence.wrapping_add(done.max(1));
            put32be(&mut journal.head, 0x18, journal.sequence);
            put32be(&mut journal.head, 0x1C, 0);
            self.dev.flush()?;
            self.dev.write(self.sector(journal.blocks[0]), &journal.head)?;
            self.dev.flush()?;
            replayed = true;
        }
        self.journal = Some(journal);
        Ok(replayed)
    }

    // ทำซ้ำทุกชุดที่มี commit ครบ คืนจำนวนชุด
    fn replay(&mut self, j: &mut Journal, start: u32) -> Result<u32> {
        let len = j.blocks.len() as u32;
        if j.first == 0 || j.first >= len || start < j.first || start >= len {
            return Err(Error::Damaged("journal"));
        }
        let ring = len - j.first;
        let next = |at: u32, n: u32| j.first + ((at - j.first).wrapping_add(n) % ring);
        let mut sets: Vec<Vec<(u64, u32, bool)>> = Vec::new(); // แต่ละชุด: (block ปลายทาง, อยู่ช่องไหนของ journal, ต้องคืนเลขนำ)
        let mut revoked: BTreeMap<u64, u32> = BTreeMap::new(); // block นี้ห้ามทำซ้ำจากชุดที่เท่านี้ลงไป
        let mut at = start;
        let mut current = Vec::new();
        let mut holds: Vec<u64> = Vec::new();
        let mut walked = 0;
        while walked < len {
            let &blk = j.blocks.get(at as usize).ok_or(Error::Damaged("journal"))?;
            let block = self.read_block(blk)?;
            let sequence = j.sequence.wrapping_add(sets.len() as u32);
            if be32(&block, 0) != JOURNAL_MAGIC || be32(&block, 8) != sequence {
                break;
            }
            match be32(&block, 4) {
                DESCRIPTOR => {
                    let mut tag = 12;
                    while tag + 8 <= block.len() {
                        let (target, flags) = (be32(&block, tag), be32(&block, tag + 4) & 0xFFFF);
                        at = next(at, 1);
                        walked += 1;
                        if target as u64 >= self.blocks {
                            return Err(Error::Damaged("journal"));
                        }
                        current.push((target as u64, at, flags & 1 != 0));
                        tag += if flags & 2 != 0 { 8 } else { 24 };
                        if flags & 8 != 0 {
                            break;
                        }
                    }
                }
                REVOKE => {
                    let used = (be32(&block, 12) as usize).min(block.len());
                    holds.extend((16..used.max(16)).step_by(4).filter(|i| i + 4 <= used).map(|i| be32(&block, i) as u64));
                }
                COMMIT => {
                    holds.drain(..).for_each(|b| { revoked.insert(b, sets.len() as u32); });
                    sets.push(core::mem::take(&mut current));
                }
                _ => break,
            }
            at = next(at, 1);
            walked += 1;
        }
        for (n, set) in sets.iter().enumerate() {
            for &(target, place, escaped) in set {
                if revoked.get(&target).is_some_and(|&r| n as u32 <= r) {
                    continue;
                }
                let &pblk = j.blocks.get(place as usize).ok_or(Error::Damaged("journal"))?;
                let mut data = self.read_block(pblk)?;
                if escaped {
                    put32be(&mut data, 0, JOURNAL_MAGIC);
                }
                self.dev.write(self.sector(target), &data)?;
            }
        }
        Ok(sets.len() as u32)
    }

    // ชุดที่แก้ค้างอยู่ใหญ่แค่ไหนเทียบกับ journal: คนเรียกควร commit ก่อนจะเกินครึ่ง
    pub fn is_large(&self) -> bool {
        self.journal.as_ref().is_some_and(|j| self.dirty.len() * 2 > j.blocks.len())
    }

    // ทำให้ทุกอย่างที่แก้ตั้งแต่ครั้งก่อนมีผลพร้อมกันทั้งชุด
    pub fn commit(&mut self, now: u32) -> Result<()> {
        if self.read_only {
            return Err(Error::Unsupported("read-only"));
        }
        for (start, len) in core::mem::take(&mut self.freed) {
            let mut at = start;
            while at < start + len as u64 {
                let g = ((at - self.first_block) / self.per_group as u64) as usize;
                let base = self.group_start(g);
                let n = (start + len as u64 - at).min(base + self.group_len(g) as u64 - at) as u32;
                let from = (at - base) as u32;
                let map = self.edit(self.groups[g].block_map)?;
                if (from..from + n).any(|i| !get_bit(map, i)) {
                    return Err(Error::Damaged("a block was given back twice"));
                }
                (from..from + n).for_each(|i| set_bit(map, i, false));
                self.groups[g].free_blocks += n;
                self.groups[g].changed = true;
                at += n as u64;
            }
        }
        for g in 0..self.groups.len() {
            if self.groups[g].changed {
                self.groups[g].changed = false;
                let (block, at) = self.descriptor(g);
                let (blocks, inodes, dirs) = (self.groups[g].free_blocks, self.groups[g].free_inodes, self.groups[g].dirs);
                let d = &mut self.edit(block)?[at..];
                put16(d, 12, blocks as u16);
                put16(d, 14, inodes as u16);
                put16(d, 16, dirs as u16);
            }
        }
        if self.dirty.is_empty() {
            return Ok(());
        }
        let (free_blocks, free_inodes) = (self.groups.iter().map(|g| g.free_blocks).sum(), self.free_inodes());
        put32(&mut self.head, 0x0C, free_blocks);
        put32(&mut self.head, 0x10, free_inodes);
        put32(&mut self.head, 0x30, now); // เขียนครั้งล่าสุด
        self.keep_head()?;

        let bs = self.bs;
        let j = self.journal.as_mut().ok_or(Error::Unsupported("no journal"))?;
        let list: Vec<u64> = self.dirty.iter().copied().collect();
        let per_block = (bs - 12 - 16) / 8;
        let total = list.len() + list.len().div_ceil(per_block);
        let room = j.blocks.len() - j.first as usize;
        if total + 1 > room {
            return Err(Error::Full);
        }
        // เขียนต่อจากชุดก่อนไปเรื่อย ๆ เป็นวง: หัวสมุดบนจานอาจยังชี้ชุดก่อนอยู่ (ยังไม่ได้ flush)
        // ถ้าเขียนทับชุดนั้นแล้วไฟดับ จะได้ชุดเก่าปนชุดใหม่ จะทับกันเมื่อไรจึงต้องรอให้หัวสมุดลงจานก่อน
        if j.last as usize + total + 1 > room {
            self.dev.flush()?;
        }
        let places: Vec<u64> = (0..=total).map(|i| j.blocks[j.first as usize + (j.at as usize - j.first as usize + i) % room]).collect();
        // เนื้อของชุดนี้ต่อกันเป็นก้อนเดียว: ใบรายการ, สำเนา block..., ใบรายการ, ...
        let mut log = Vec::with_capacity(total * bs);
        for part in list.chunks(per_block) {
            let mut table = vec![0u8; bs];
            put32be(&mut table, 0, JOURNAL_MAGIC);
            put32be(&mut table, 4, DESCRIPTOR);
            put32be(&mut table, 8, j.sequence);
            let mut at = 12;
            for (i, &block) in part.iter().enumerate() {
                // เนื้อที่บังเอิญขึ้นต้นด้วยเลขของ journal: เขียนศูนย์แทนแล้วจดธงไว้
                let escape = be32(&self.cache[&block], 0) == JOURNAL_MAGIC;
                put32be(&mut table, at, block as u32);
                put32be(&mut table, at + 4, escape as u32 | if i > 0 { 2 } else { 0 } | if i + 1 == part.len() { 8 } else { 0 });
                at += if i > 0 { 8 } else { 24 };
            }
            log.extend_from_slice(&table);
            for &block in part {
                let from = log.len();
                log.extend_from_slice(&self.cache[&block]);
                if be32(&log, from) == JOURNAL_MAGIC {
                    put32be(&mut log, from, 0);
                }
            }
        }
        let mut done = vec![0u8; bs];
        put32be(&mut done, 0, JOURNAL_MAGIC);
        put32be(&mut done, 4, COMMIT);
        put32be(&mut done, 8, j.sequence);
        put32be(&mut done, 0x34, now);
        put32be(&mut j.head, 0x18, j.sequence);
        put32be(&mut j.head, 0x1C, j.at);

        let per = (bs / SECTOR) as u64;
        // 1) ข้อมูลไฟล์ (เขียนไปก่อนแล้ว) + สมุด ลงจานจริงก่อน
        Self::write_scattered(&self.dev, bs, &places[..total], &log)?;
        self.dev.write(j.blocks[0] * per, &j.head)?;
        self.dev.flush()?;
        // 2) commit: จุดตัดสิน ก่อนหน้านี้ไฟดับ = ชุดนี้ไม่เคยเกิด หลังจากนี้ = เกิดแล้วครบ
        self.dev.write(places[total] * per, &done)?;
        self.dev.flush()?;
        // 3) เขียนลงที่จริง block ที่เลขติดกันเขียนรวดเดียว
        let mut i = 0;
        while i < list.len() {
            let mut n = 1;
            while i + n < list.len() && list[i + n] == list[i] + n as u64 && n * bs < 1 << 20 {
                n += 1;
            }
            let data: Vec<u8> = list[i..i + n].iter().flat_map(|b| self.cache[b].iter().copied()).collect();
            self.dev.write(list[i] * per, &data)?;
            i += n;
        }
        self.dev.flush()?;
        // 4) สมุดว่างแล้ว (ยังไม่ต้องรอลงจาน: ถ้าไฟดับ ครั้งหน้าแค่ทำซ้ำของเดิม)
        j.at = j.first + ((j.at - j.first) + total as u32 + 1) % room as u32;
        j.last = total as u32 + 1;
        j.sequence = j.sequence.wrapping_add(1);
        put32be(&mut j.head, 0x18, j.sequence);
        put32be(&mut j.head, 0x1C, 0);
        self.dev.write(j.blocks[0] * per, &j.head)?;
        self.dirty.clear();
        self.commits += 1;
        Ok(())
    }

    fn write_scattered(dev: &D, bs: usize, blocks: &[u64], data: &[u8]) -> Result<()> {
        let mut i = 0;
        while i < blocks.len() {
            let mut n = 1;
            while i + n < blocks.len() && blocks[i + n] == blocks[i] + n as u64 {
                n += 1;
            }
            dev.write(blocks[i] * (bs / SECTOR) as u64, &data[i * bs..(i + n) * bs])?;
            i += n;
        }
        Ok(())
    }

    // superblock อยู่ที่ไบต์ 1024 เสมอ: block 1 เมื่อ block ละ 1 KiB ไม่งั้นอยู่กลาง block 0
    fn keep_head(&mut self) -> Result<()> {
        let (block, at) = if self.bs == 1024 { (1, 0) } else { (0, 1024) };
        let head = self.head.clone();
        self.edit(block)?[at..at + 1024].copy_from_slice(&head);
        Ok(())
    }

    // บอกในดิสก์ว่ากำลังใช้อยู่ (Linux จะดู journal ก่อนเสมอ) หรือปิดเรียบร้อยแล้ว
    pub fn set_in_use(&mut self, on: bool, now: u32) -> Result<()> {
        let old = le32(&self.head, 0x60);
        let new = if on { old | INCOMPAT_RECOVER } else { old & !INCOMPAT_RECOVER };
        if on {
            let count = le16(&self.head, 0x34);
            put32(&mut self.head, 0x2C, now); // เปิดครั้งล่าสุด
            put16(&mut self.head, 0x34, count.saturating_add(1));
        } else {
            self.commit(now)?;
            self.dev.flush()?; // journal ว่างต้องลงจานก่อนธงหาย
        }
        put32(&mut self.head, 0x60, new);
        // เขียนตรง: ตัวธงบอกว่าต้องดู journal ไหม จะอยู่ใน journal เองไม่ได้
        self.dev.write(2, &self.head)?;
        self.dev.flush()?;
        let (block, at) = if self.bs == 1024 { (1, 0) } else { (0, 1024) };
        let head = self.head.clone();
        if let Some(b) = self.cache.get_mut(&block) {
            b[at..at + 1024].copy_from_slice(&head);
        }
        Ok(())
    }

    // ---------- สร้างดิสก์ใหม่ ----------

    // reserve = ห้ามแตะตั้งแต่ block นี้ไป (ยังมีไฟล์แบบเดิมอยู่) เสร็จแล้วเรียก open_up
    pub fn format(dev: D, sectors: u64, now: u32, uuid: [u8; 16], reserve_sector: Option<u64>) -> Result<Volume<D>> {
        let bytes = sectors * SECTOR as u64;
        let bs: usize = if bytes >= 64 << 20 { 4096 } else { 1024 };
        let first_block = (bs == 1024) as u64;
        let per_group = 8 * bs as u32;
        let mut blocks = (bytes / bs as u64).min(u32::MAX as u64);
        // กลุ่มท้ายที่สั้นเกินจะใส่อะไรได้: ตัดทิ้ง
        if (blocks - first_block) % (per_group as u64) < 64 && blocks > per_group as u64 {
            blocks -= (blocks - first_block) % per_group as u64;
        }
        if blocks < 2048 {
            return Err(Error::Unsupported("the disk is too small"));
        }
        let count = (blocks - first_block).div_ceil(per_group as u64) as usize;
        let inode_size = 256usize;
        let per_block = (bs / inode_size) as u32;
        // หนึ่ง inode ต่อ 16 KiB (ค่าปกติของ Linux) อย่างน้อยพอใช้ และไม่เกินราวหนึ่งล้าน
        let ratio = if bytes < 512 << 20 { 4096 } else { 16384 };
        let wanted = (bytes / ratio).clamp(256, 1 << 20) as u32;
        let step = per_block.max(8);
        let inodes_per_group = wanted.div_ceil(count as u32).div_ceil(step).max(2) * step;
        let inodes_per_group = inodes_per_group.min(8 * bs as u32);
        let table_blocks = (inodes_per_group / per_block) as u64;
        let journal_blocks = (blocks / 64).clamp(1024, 16384);
        let gdt_blocks = (count * 32).div_ceil(bs) as u64;
        let limit = reserve_sector.map_or(u64::MAX, |s| s / (bs / SECTOR) as u64);

        let mut head = vec![0u8; 1024];
        put32(&mut head, 0x00, inodes_per_group * count as u32);
        put32(&mut head, 0x04, blocks as u32);
        put32(&mut head, 0x14, first_block as u32);
        put32(&mut head, 0x18, (bs / 1024).trailing_zeros());
        put32(&mut head, 0x1C, (bs / 1024).trailing_zeros());
        put32(&mut head, 0x20, per_group);
        put32(&mut head, 0x24, per_group);
        put32(&mut head, 0x28, inodes_per_group);
        put32(&mut head, 0x30, now);
        put16(&mut head, 0x36, 0xFFFF); // ไม่บังคับตรวจตามจำนวนครั้งที่เปิด
        put16(&mut head, 0x38, MAGIC);
        put16(&mut head, 0x3A, 1); // ปิดเรียบร้อย
        put16(&mut head, 0x3C, 1); // เจอผิด = ทำต่อ
        put32(&mut head, 0x40, now);
        put32(&mut head, 0x4C, 1); // revision 1
        put32(&mut head, 0x54, FIRST_FREE);
        put16(&mut head, 0x58, inode_size as u16);
        put32(&mut head, 0x5C, COMPAT_JOURNAL);
        put32(&mut head, 0x60, INCOMPAT_FILETYPE | INCOMPAT_EXTENTS | INCOMPAT_FLEX);
        put32(&mut head, 0x64, RO_SPARSE | RO_LARGE | RO_HUGE | RO_EXTRA);
        head[0x68..0x78].copy_from_slice(&uuid);
        head[0x78..0x78 + 8].copy_from_slice(b"MyRustOS");
        put32(&mut head, 0xE0, JOURNAL);
        put32(&mut head, 0x108, now); // วันที่สร้าง
        put16(&mut head, 0x15C, 32);
        put16(&mut head, 0x15E, 32);
        head[0x174] = 31; // flex group ใหญ่พอให้โครงสร้างทั้งหมดอยู่ต้นดิสก์
        head[0x174] = (count.next_power_of_two().trailing_zeros() as u8).clamp(1, 30);

        let mut v = Volume {
            dev,
            head,
            bs,
            first_block,
            blocks,
            per_group,
            inodes_per_group,
            inode_size,
            desc_size: 32,
            groups: Vec::new(),
            journal: None,
            read_only: false,
            cache: BTreeMap::new(),
            dirty: BTreeSet::new(),
            freed: Vec::new(),
            hint: first_block,
            first_meta: u64::MAX,
            limit,
            commits: 0,
        };
        // โครงสร้างของทุกกลุ่มเรียงต่อกันที่ต้นดิสก์ (flex_bg): เปิดเครื่องอ่านรวดเดียว และที่เหลือว่างติดกันยาว ๆ
        let copies = |g: usize| g <= 1 || [3usize, 5, 7].iter().any(|&p| { let mut n = p; while n < g { n *= p } n == g });
        let start = first_block + 1 + gdt_blocks;
        let maps = start..start + 2 * count as u64;
        let tables = maps.end..maps.end + table_blocks * count as u64;
        let mut used: Vec<Range<u64>> = vec![first_block..tables.end];
        for g in (1..count).filter(|&g| copies(g)) {
            let s = v.first_block + g as u64 * per_group as u64;
            used.push(s..(s + 1 + gdt_blocks).min(blocks));
        }
        // โครงสร้างต้องไม่ทับสำเนา superblock ของกลุ่มถัด ๆ ไป และต้องอยู่ก่อนเขตห้าม
        if used[1..].iter().any(|r| r.start < tables.end) || tables.end + journal_blocks + 64 > limit.min(blocks) {
            return Err(Error::Unsupported("no room for the tables of the file system"));
        }
        for g in 0..count {
            let (from, len) = (v.first_block + g as u64 * per_group as u64, 0);
            let _ = len;
            let end = (from + per_group as u64).min(blocks);
            let taken: u64 = used.iter().map(|r| r.end.min(end).saturating_sub(r.start.max(from))).sum();
            v.groups.push(Group {
                block_map: maps.start + g as u64,
                inode_map: maps.start + (count + g) as u64,
                inode_table: tables.start + g as u64 * table_blocks,
                free_blocks: (end - from - taken) as u32,
                free_inodes: inodes_per_group,
                dirs: 0,
                flags: 0,
                changed: true,
            });
            let map = v.fresh(maps.start + g as u64);
            for r in &used {
                (r.start.max(from)..r.end.min(end)).for_each(|b| set_bit(map, (b - from) as u32, true));
            }
            // บิตที่เลยท้ายดิสก์และท้ายจำนวน inode ต้องเป็น 1
            ((end - from) as u32..per_group).for_each(|i| set_bit(map, i, true));
            let map = v.fresh(maps.start + (count + g) as u64);
            (inodes_per_group..8 * bs as u32).for_each(|i| set_bit(map, i, true));
        }
        // ตาราง inode ว่างทั้งหมด
        let zero = vec![0u8; 1 << 20];
        let mut at = tables.start;
        while at < tables.end {
            let n = ((1usize << 20) / bs).min((tables.end - at) as usize);
            v.dev.write(at * (bs / SECTOR) as u64, &zero[..n * bs])?;
            at += n as u64;
        }
        (0..gdt_blocks).for_each(|i| { v.fresh(first_block + 1 + i); });
        for g in 0..count {
            let (block, at) = v.descriptor(g);
            let (a, b, c) = (v.groups[g].block_map, v.groups[g].inode_map, v.groups[g].inode_table);
            let d = &mut v.edit(block)?[at..];
            put32(d, 0, a as u32);
            put32(d, 4, b as u32);
            put32(d, 8, c as u32);
        }
        // inode 1-10 สงวน
        let map = v.edit(maps.start + count as u64)?;
        (0..FIRST_FREE - 1).for_each(|i| set_bit(map, i, true));
        v.groups[0].free_inodes -= FIRST_FREE - 1;

        // journal: ไฟล์ inode 8 วางติดกันทั้งก้อน
        let mut raw = vec![0u8; inode_size];
        put16(&mut raw, 0x80, 32);
        put32(&mut raw, 0x20, FLAG_EXTENTS);
        Self::empty_tree(&mut raw[0x28..0x64]);
        v.put_inode(JOURNAL, &raw)?;
        let runs = v.allocate(journal_blocks as u32)?;
        let mut logical = 0;
        let extents: Vec<Extent> = runs.iter().map(|&(start, len)| { logical += len; Extent { logical: logical - len, len, start, blank: false } }).collect();
        let a = Attr { mode: FILE | 0o600, size: journal_blocks * bs as u64, links: 1, atime: now, mtime: now, ctime: now, ..Attr::default() };
        v.set_extents(JOURNAL, &a, &extents)?;
        // สำเนาที่อยู่ของ journal ใน superblock (e2fsck ใช้กู้ถ้า inode 8 เสีย)
        let raw = v.inode(JOURNAL)?;
        v.head[0x10C..0x10C + 60].copy_from_slice(&raw[0x28..0x64]);
        put32(&mut v.head, 0x10C + 60, 0);
        put32(&mut v.head, 0x10C + 64, a.size as u32);
        v.head[0xFD] = 1;
        let mut jhead = vec![0u8; bs];
        put32be(&mut jhead, 0, JOURNAL_MAGIC);
        put32be(&mut jhead, 4, 4);
        put32be(&mut jhead, 0xC, bs as u32);
        put32be(&mut jhead, 0x10, journal_blocks as u32);
        put32be(&mut jhead, 0x14, 1);
        put32be(&mut jhead, 0x18, 1);
        jhead[0x30..0x40].copy_from_slice(&uuid);
        put32be(&mut jhead, 0x40, 1);
        let blocks_of: Vec<u64> = runs.iter().flat_map(|&(s, l)| (0..l as u64).map(move |i| s + i)).collect();
        // ล้างหัวของ journal เก่าที่อาจค้างอยู่ตรงนี้ (ดิสก์เคยเป็น ext4 มาก่อน)
        Self::write_scattered(&v.dev, bs, &blocks_of[..blocks_of.len().min((1 << 20) / bs)], &zero)?;
        v.dev.write(blocks_of[0] * (bs / SECTOR) as u64, &jhead)?;
        v.journal = Some(Journal { blocks: blocks_of, first: 1, sequence: 1, at: 1, last: 0, head: jhead });

        // โฟลเดอร์รากและ lost+found
        let mut raw = vec![0u8; inode_size];
        put16(&mut raw, 0x80, 32);
        put32(&mut raw, 0x90, now);
        put32(&mut raw, 0x20, FLAG_EXTENTS);
        Self::empty_tree(&mut raw[0x28..0x64]);
        v.put_inode(ROOT, &raw)?;
        v.groups[0].dirs += 1;
        let a = Attr { mode: DIR | 0o755, links: 3, atime: now, mtime: now, ctime: now, ..Attr::default() };
        v.init_dir(ROOT, ROOT, &a)?;
        let a = Attr { mode: DIR | 0o700, links: 2, ..a };
        let lost = v.new_inode(ROOT, &a)?;
        v.init_dir(lost, ROOT, &a)?;
        v.add_entry(ROOT, "lost+found", lost, DIR)?;

        // ชุดแรกเขียนตรงไม่ผ่าน journal: superblock ลงท้ายสุด ดิสก์จะเป็น ext4 ก็ต่อเมื่ออย่างอื่นครบแล้ว
        v.settle_counts(now)?;
        let (sb, _) = if bs == 1024 { (1, 0) } else { (0, 1024) };
        let list: Vec<u64> = v.dirty.iter().copied().filter(|&b| b != sb).collect();
        for block in list {
            v.dev.write(v.sector(block), &v.cache[&block])?;
        }
        v.dirty.clear();
        v.write_copies(now, limit)?;
        v.dev.flush()?;
        v.dev.write(2, &v.head)?;
        v.dev.flush()?;
        Ok(v)
    }

    fn settle_counts(&mut self, now: u32) -> Result<()> {
        for g in 0..self.groups.len() {
            self.groups[g].changed = false;
            let (block, at) = self.descriptor(g);
            let (blocks, inodes, dirs) = (self.groups[g].free_blocks, self.groups[g].free_inodes, self.groups[g].dirs);
            let d = &mut self.edit(block)?[at..];
            put16(d, 12, blocks as u16);
            put16(d, 14, inodes as u16);
            put16(d, 16, dirs as u16);
        }
        let (free_blocks, free_inodes) = (self.groups.iter().map(|g| g.free_blocks).sum(), self.free_inodes());
        put32(&mut self.head, 0x0C, free_blocks);
        put32(&mut self.head, 0x10, free_inodes);
        put32(&mut self.head, 0x30, now);
        Ok(())
    }

    // สำเนา superblock และตารางกลุ่มในกลุ่ม 1, 3, 5, 7, 9, 25, ... (ไว้กู้เมื่อต้นดิสก์เสีย) เฉพาะที่อยู่ก่อน limit
    fn write_copies(&mut self, _now: u32, limit: u64) -> Result<()> {
        let old = self.old_tables();
        let mut tables = Vec::new();
        for i in 0..old {
            tables.extend_from_slice(&self.get(self.first_block + 1 + i)?.clone());
        }
        let per_block = self.bs / self.desc_size;
        for g in 1..self.groups.len() {
            let start = self.group_start(g);
            let head = self.head_blocks(g);
            if head == 0 || start + head > limit.min(self.blocks) {
                continue;
            }
            if Self::has_copy(g) {
                let mut block = vec![0u8; self.bs];
                block[..1024].copy_from_slice(&self.head);
                put16(&mut block, 0x5A, g as u16);
                self.dev.write(self.sector(start), &block)?;
            }
            if (g / per_block) as u64 >= self.first_meta {
                if g % per_block == 1 || g % per_block == per_block - 1 {
                    let table = self.get(self.own_table(g / per_block * per_block))?.clone();
                    self.dev.write(self.sector(self.own_table(g)), &table)?;
                }
            } else {
                self.dev.write(self.sector(start + 1), &tables)?;
            }
        }
        Ok(())
    }

    // ---------- ขยายดิสก์ ----------

    // ใช้พื้นที่ดิสก์ถึง sectors (ใหญ่กว่าเดิม) ทำได้ทั้งที่กำลังใช้อยู่ ไฟล์เดิมไม่ขยับ
    // ของกลุ่มใหม่เขียนลงที่ที่ยังไม่มีใครใช้ก่อน แล้วบอกว่า "ดิสก์ใหญ่ขึ้น" ใน commit เดียว: ไฟดับ = ขนาดเดิมหรือขนาดใหม่เต็ม ๆ
    pub fn grow(&mut self, sectors: u64, now: u32) -> Result<()> {
        if self.read_only {
            return Err(Error::Unsupported("read-only"));
        }
        self.commit(now)?;
        let (old_blocks, old_count) = (self.blocks, self.groups.len());
        let per_block = self.bs / self.desc_size;
        let table_blocks = (self.inodes_per_group as usize * self.inode_size).div_ceil(self.bs) as u64;
        let mut blocks = (sectors / (self.bs / SECTOR) as u64).min(u32::MAX as u64);
        blocks = blocks.min(self.first_block + (u32::MAX / self.inodes_per_group) as u64 * self.per_group as u64);
        // กลุ่มท้ายที่สั้นเกินจะใส่โครงสร้างของตัวเอง: ตัดทิ้ง
        let tail = (blocks - self.first_block) % self.per_group as u64;
        if tail > 0 && tail < table_blocks + 64 + 1 + self.old_tables() && blocks - tail >= old_blocks {
            blocks -= tail;
        }
        if blocks <= old_blocks {
            return Err(Error::Unsupported("the disk is not bigger than its file system"));
        }
        let count = (blocks - self.first_block).div_ceil(self.per_group as u64) as usize;
        // ตารางกลุ่มต้นดิสก์เต็มแล้วและขยายไม่ได้ (มีของอื่นอยู่ถัดไป): กลุ่มที่เกินใช้ตารางแบบ META_BG
        let tables = (old_count.div_ceil(per_block)) as u64;
        if count.div_ceil(per_block) as u64 > tables && self.first_meta == u64::MAX {
            self.first_meta = tables;
        }
        self.blocks = blocks;
        // ส่วนที่เพิ่มของกลุ่มท้ายเดิม
        let last = old_count - 1;
        let (from, to) = ((old_blocks - self.group_start(last)) as u32, self.group_len(last));
        if to > from {
            let map = self.edit(self.groups[last].block_map)?;
            (from..to).for_each(|i| set_bit(map, i, false));
            self.groups[last].free_blocks += to - from;
            self.groups[last].changed = true;
        }
        let zero = vec![0u8; 1 << 20];
        let mut fresh: BTreeMap<u64, Vec<u8>> = BTreeMap::new(); // ตารางกลุ่มที่อยู่ในพื้นที่ใหม่
        for g in old_count..count {
            let start = self.group_start(g);
            let len = self.group_len(g);
            // old_tables นับจากจำนวนกลุ่ม: ต้องเพิ่มกลุ่มเข้าไปก่อนถึงจะถามได้
            self.groups.push(Group { block_map: 0, inode_map: 0, inode_table: 0, free_blocks: 0, free_inodes: self.inodes_per_group, dirs: 0, flags: 0, changed: false });
            let copy = Self::has_copy(g) as u64;
            let head = if (g / per_block) as u64 >= self.first_meta { self.head_blocks(g) } else { copy * (1 + (count.div_ceil(per_block) as u64).min(self.first_meta)) };
            let (block_map, inode_map, table) = (start + head, start + head + 1, start + head + 2);
            let used = (head + 2 + table_blocks) as u32;
            let mut map = vec![0u8; self.bs];
            (0..used).chain(len..8 * self.bs as u32).for_each(|i| set_bit(&mut map, i, true));
            self.dev.write(self.sector(block_map), &map)?;
            let mut map = vec![0u8; self.bs];
            (self.inodes_per_group..8 * self.bs as u32).for_each(|i| set_bit(&mut map, i, true));
            self.dev.write(self.sector(inode_map), &map)?;
            let mut at = 0;
            while at < table_blocks {
                let n = (zero.len() / self.bs).min((table_blocks - at) as usize);
                self.dev.write(self.sector(table + at), &zero[..n * self.bs])?;
                at += n as u64;
            }
            let group = &mut self.groups[g];
            (group.block_map, group.inode_map, group.inode_table, group.free_blocks) = (block_map, inode_map, table, len - used);
            let mut d = [0u8; 32];
            put32(&mut d, 0, block_map as u32);
            put32(&mut d, 4, inode_map as u32);
            put32(&mut d, 8, table as u32);
            put16(&mut d, 12, (len - used) as u16);
            put16(&mut d, 14, self.inodes_per_group as u16);
            let (block, at) = self.descriptor(g);
            let target = if block < old_blocks { self.edit(block)? } else { fresh.entry(block).or_insert_with(|| vec![0u8; self.bs]) };
            target[at..at + 32].copy_from_slice(&d);
        }
        // ตารางใหม่เขียนตรง: อยู่นอกดิสก์ขนาดเดิม journal (ซึ่งอาจถูกเล่นซ้ำด้วยขนาดเดิม) ชี้ไปไม่ได้
        for (block, data) in fresh {
            self.dev.write(self.sector(block), &data)?;
            self.cache.insert(block, data);
        }
        self.dev.flush()?;
        put32(&mut self.head, 0x00, self.inodes_per_group * count as u32);
        put32(&mut self.head, 0x04, blocks as u32);
        if self.first_meta != u64::MAX {
            let flags = le32(&self.head, 0x60) | INCOMPAT_META_BG;
            put32(&mut self.head, 0x60, flags);
            put32(&mut self.head, 0x104, self.first_meta as u32);
        }
        self.keep_head()?;
        self.commit(now)?;
        self.write_copies(now, u64::MAX)?;
        self.dev.flush()
    }

    // แปลงดิสก์เสร็จแล้ว: ใช้พื้นที่ทั้งหมดได้ และเติมสำเนาที่ข้ามไว้
    pub fn open_up(&mut self, now: u32) -> Result<()> {
        self.limit = u64::MAX;
        // หัวดิสก์แบบเดิมอยู่ใน block 0 เดียวกับ superblock: ที่จำไว้ยังมีหัวเก่า ถ้าไม่ลืม commit ครั้งหน้าจะเขียนมันกลับลงไป
        if self.dirty.is_empty() {
            self.cache.clear();
        }
        self.write_copies(now, u64::MAX)?;
        self.dev.flush()
    }
}

// ตัวตรวจของ tools/ext4test: bitmap และตัวเลขต้องตรงกับ block ที่มีเจ้าของจริง
#[cfg(windows)]
impl<D: Device> Volume<D> {
    #[allow(dead_code)]
    pub fn journal_was_at(&self) -> u32 {
        let j = self.journal.as_ref().unwrap();
        let room = j.blocks.len() as u32 - j.first;
        j.first + (j.at - j.first + room - j.last) % room
    }

    #[allow(dead_code)]
    pub fn verify(&mut self, owned: &BTreeSet<u64>) {
        let mut inos = Vec::new();
        self.each_inode(|ino, _, _| inos.push(ino)).unwrap();
        let mut trees = BTreeSet::new();
        for ino in inos {
            let raw = self.inode(ino).unwrap();
            if le16(&raw, 0) != 0 && !Self::has_no_blocks(&raw) {
                self.tree(&raw).unwrap().1.into_iter().for_each(|b| assert!(trees.insert(b)));
            }
        }
        let table = (self.inodes_per_group as usize * self.inode_size).div_ceil(self.bs) as u64;
        let mut fixed = BTreeSet::new();
        for g in 0..self.groups.len() {
            let s = self.group_start(g);
            let head = if g == 0 { 1 + self.old_tables() } else { self.head_blocks(g) };
            fixed.extend(s..(s + head).min(self.blocks));
            fixed.extend([self.groups[g].block_map, self.groups[g].inode_map]);
            fixed.extend(self.groups[g].inode_table..self.groups[g].inode_table + table);
        }
        let waiting: BTreeSet<u64> = self.freed.iter().flat_map(|&(s, l)| s..s + l as u64).collect();
        for g in 0..self.groups.len() {
            let map = self.get(self.groups[g].block_map).unwrap().clone();
            let mut free = 0;
            for i in 0..self.group_len(g) {
                let b = self.group_start(g) + i as u64;
                let should = owned.contains(&b) || trees.contains(&b) || fixed.contains(&b) || waiting.contains(&b);
                assert_eq!(get_bit(&map, i), should, "bit of block {b} group {g} of {} len {} owned {} tree {} fixed {} waiting {}", self.groups.len(), self.group_len(g), owned.contains(&b), trees.contains(&b), fixed.contains(&b), waiting.contains(&b));
                free += !get_bit(&map, i) as u32;
            }
            assert_eq!(free, self.groups[g].free_blocks, "free blocks of group {g}");
        }
        assert!(owned.is_disjoint(&trees) && owned.is_disjoint(&fixed) && trees.is_disjoint(&fixed), "a block has two owners");
    }
}
