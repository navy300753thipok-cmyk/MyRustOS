// storage.rs — เก็บระบบไฟล์ลงดิสก์ ให้ไฟล์อยู่รอดหลังปิดเครื่อง
//
// แนวคิด (ระบบไฟล์แบบ "เก็บทั้งก้อน" หรือ snapshot):
// - ทุกครั้งที่ไฟล์เปลี่ยน แปลงไฟล์ทั้งหมดเป็นข้อมูลก้อนเดียว (serialize) แล้วเขียนลงดิสก์ทั้งก้อน
//   ตอนบูตอ่านก้อนนั้นกลับมาแปลงเป็นไฟล์ (deserialize) ง่ายกว่าระบบไฟล์จริงอย่าง ext4 มาก
//   แลกกับการที่ไฟล์ใหญ่มาก ๆ จะบันทึกช้า (เหมาะกับไฟล์ข้อความเล็ก ๆ ที่เรามี)
// - กันไฟล์พังถ้าไฟดับกลางคัน: แบ่งดิสก์เป็นสองฝั่ง (A, B) เขียนก้อนใหม่ลงฝั่งที่ "ไม่ได้ใช้" ก่อน
//   เขียนเสร็จค่อยแก้ส่วนหัว (sector 0) ให้ชี้ฝั่งใหม่ ถ้าไฟดับก่อนแก้หัว ข้อมูลเก่ายังอยู่ครบในอีกฝั่ง
// - ส่วนหัวมีเลขตรวจสอบ (checksum) ของข้อมูลทั้งสองฝั่ง ถ้าฝั่งล่าสุดอ่านแล้วไม่ตรง (ข้อมูลเสีย)
//   ยังถอยไปใช้ฝั่งก่อนหน้าได้ (ได้ไฟล์ของการบันทึกครั้งก่อน ดีกว่าหายหมด)
//
// โครงสร้างดิสก์:
//   sector 0             ส่วนหัว: "MYRUSTFS", เวอร์ชัน, ฝั่งที่ใช้, รุ่น (นับเพิ่มทุกครั้งที่บันทึก),
//                        แล้ว (ความยาว, checksum) ของฝั่ง A และฝั่ง B
//   sector 1 ..          ฝั่ง A
//   sector 1 + ครึ่ง ..   ฝั่ง B
//
// "ที่เก็บ" (volume) เป็นได้สองแบบ:
//   - ดิสก์ทั้งลูกที่ว่างเปล่า (แบบเดิม ใช้ใน QEMU กับ disk.img)
//   - พาร์ทิชันของเราบนดิสก์ที่มีตารางพาร์ทิชัน: MBR ประเภท 0x7F หรือ GPT ชนิด PART_GUID ด้านล่าง
//     (แผ่น USB ที่สร้างจาก build.ps1 มีพาร์ทิชันนี้ ส่วนพาร์ทิชันอื่นบนดิสก์นั้น เช่น Windows ไม่ถูกแตะ)
//   ทุกเลข sector ในไฟล์นี้นับจากต้นที่เก็บ (start) ไม่ใช่ต้นดิสก์

use crate::disk::{self, Disk, DiskError, SECTOR_SIZE};
use crate::spin::SpinLock;
use alloc::vec::Vec;

const MAGIC: &[u8; 8] = b"MYRUSTFS";
const VERSION: u32 = 2;

pub struct Storage {
    disk: alloc::sync::Arc<Disk>,
    start: u32,          // sector แรกของที่เก็บบนดิสก์
    sectors: u32,        // ขนาดที่เก็บ
    pub place: alloc::string::String, // บอกผู้ใช้ เช่น "SATA disk (port 0), partition 2"
    region_sectors: u32, // ขนาดแต่ละฝั่ง
    active: u32,         // ฝั่งที่ข้อมูลล่าสุดอยู่ (0 = A, 1 = B)
    generation: u32,     // บันทึกไปแล้วกี่ครั้ง
    copies: [(usize, u32); 2], // (ความยาว, checksum) ของข้อมูลในแต่ละฝั่ง
}

// ข้อมูลสรุปสำหรับคำสั่ง df
pub struct Info {
    pub disk_bytes: u64,
    pub place: alloc::string::String,
    pub capacity: usize,
    pub used: usize,
    pub generation: u32,
}

pub static STORAGE: SpinLock<Option<Storage>> = SpinLock::new(None);

// ผลของการเปิดดิสก์ตอนบูต
pub enum Mounted {
    NoDisk,         // ไม่มีดิสก์: ไฟล์อยู่ใน RAM อย่างเดียว
    Fresh,          // ดิสก์ใหม่ (ยังไม่เคยใช้): ต้องสร้างไฟล์ตัวอย่างแล้วบันทึก
    Loaded(Vec<u8>), // อ่านข้อมูลเดิมได้
    Recovered(Vec<u8>), // ข้อมูลล่าสุดเสีย ใช้ของการบันทึกครั้งก่อนแทน
    Damaged,        // เสียทั้งสองฝั่ง
    Foreign,        // ดิสก์มีข้อมูลของระบบอื่น (เช่น Windows) ไม่แตะเด็ดขาด ไฟล์อยู่ใน RAM
}

// ดิสก์ที่เจอเป็นของระบบอื่นไหม (ให้คำสั่ง df บอกผู้ใช้)
static FOREIGN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn foreign_disk() -> bool {
    FOREIGN.load(core::sync::atomic::Ordering::Relaxed)
}

// FNV-1a: สูตร checksum แบบง่าย ไล่ทุกไบต์ XOR แล้วคูณด้วยเลขเฉพาะ ข้อมูลเปลี่ยนนิดเดียวผลก็เปลี่ยน
fn checksum(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811C_9DC5;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193); // wrapping_mul = คูณแล้วล้นได้ (ไม่ panic)
    }
    hash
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

// ไล่ดิสก์ทุกลูก ใช้ลูกแรกที่เป็นของเรา (มีหัวของเรา, ว่างเปล่า หรือมีพาร์ทิชันของเรา)
pub fn mount() -> Mounted {
    let disks = disk::detect_all();
    if disks.is_empty() {
        return Mounted::NoDisk;
    }
    for disk in disks {
        let name = disk.name();
        let (start, sectors, place) = match find_partition(&disk) {
            Some((start, sectors, n)) => (start, sectors, alloc::format!("{}, partition {}", name, n)),
            None => (0, disk.sectors(), name),
        };
        if start as u64 + sectors as u64 > disk.sectors() as u64 {
            continue; // ตารางพาร์ทิชันเพี้ยน
        }
        let region_sectors = sectors.saturating_sub(1) / 2;
        if region_sectors < 8 {
            continue; // เล็กเกินไป
        }
        let storage = Storage { disk, start, sectors, place, region_sectors, active: 0, generation: 0, copies: [(0, 0); 2] };
        if let Some(result) = storage.mount_volume() {
            return result;
        }
    }
    FOREIGN.store(true, core::sync::atomic::Ordering::Relaxed);
    Mounted::Foreign // ไม่มีลูกไหนเป็นของเรา: ไม่แตะเลยสักลูก
}

impl Storage {
    // ใช้ที่เก็บนี้ได้ไหม (None = ของระบบอื่น)
    fn mount_volume(mut self) -> Option<Mounted> {
    let storage = &mut self;
    let result = match storage.read_header() {
        Some((active, generation, copies)) if active < 2 => {
            storage.active = active;
            storage.generation = generation;
            storage.copies = copies;
            if let Some(data) = storage.read_copy(active) {
                Mounted::Loaded(data)
            } else if let Some(data) = storage.read_copy(1 - active) {
                storage.active = 1 - active; // ใช้ฝั่งเก่าต่อไป
                Mounted::Recovered(data)
            } else {
                Mounted::Damaged
            }
        }
        _ => {
            // ไม่มีส่วนหัวของเรา: ใช้ได้ก็ต่อเมื่อดิสก์ "ว่างเปล่าจริง" เท่านั้น
            // บนเครื่องจริงดิสก์อาจเป็นของ Windows/Linux ถ้าเขียนทับ sector 0 = ตารางพาร์ทิชันหาย ข้อมูลหายทั้งลูก
            if storage.is_blank() {
                Mounted::Fresh
            } else {
                return None; // ไม่เก็บ storage ไว้ = save() จะไม่มีทางเขียนลงดิสก์นี้
            }
        }
    };
    serial_println!("disk: using {}", self.place);
    *STORAGE.lock() = Some(self);
    Some(result)
    }
}

// บันทึกข้อมูลก้อนใหม่ (ถ้าไม่มีดิสก์ ไม่ทำอะไร)
pub fn save(data: &[u8]) -> Result<(), DiskError> {
    let mut guard = STORAGE.lock();
    let Some(storage) = guard.as_mut() else {
        return Err(DiskError::NoDisk);
    };
    if data.len() > storage.capacity() {
        return Err(DiskError::OutOfRange);
    }
    let target = 1 - storage.active; // ฝั่งที่ไม่ได้ใช้
    storage.write_region(target, data)?;
    storage.disk.flush()?; // ให้แน่ใจว่าข้อมูลลงดิสก์จริงก่อนเปลี่ยนหัว
    let mut copies = storage.copies;
    copies[target as usize] = (data.len(), checksum(data));
    let generation = storage.generation.wrapping_add(1);
    storage.write_header(target, generation, copies)?;
    storage.disk.flush()?;
    storage.active = target;
    storage.generation = generation;
    storage.copies = copies;
    Ok(())
}

pub fn info() -> Option<Info> {
    let guard = STORAGE.lock();
    // as_ref().map(...) = ถ้ามีค่า ยืมมาแปลงเป็นอย่างอื่น ถ้าไม่มีก็ได้ None
    guard.as_ref().map(|s| Info {
        disk_bytes: s.sectors as u64 * SECTOR_SIZE as u64,
        place: s.place.clone(),
        capacity: s.capacity(),
        used: s.copies[s.active as usize].0,
        generation: s.generation,
    })
}

impl Storage {
    fn capacity(&self) -> usize {
        self.region_sectors as usize * SECTOR_SIZE
    }

    fn region_start(&self, region: u32) -> u32 {
        1 + region * self.region_sectors
    }

    // ดิสก์ว่างไหม: 34 sector แรกต้องเป็นศูนย์ทั้งหมด (MBR, ตาราง GPT, boot sector ของระบบไฟล์ทุกแบบอยู่ในช่วงนี้)
    // อ่านไม่ได้ก็ถือว่าไม่ว่าง (ไม่แน่ใจ = ไม่แตะ)
    fn read(&self, lba: u32, sector: &mut [u8]) -> Result<(), DiskError> {
        if lba as u64 + (sector.len() / SECTOR_SIZE) as u64 > self.sectors as u64 {
            return Err(DiskError::OutOfRange); // ห้ามล้นออกนอกที่เก็บ (เข้าพาร์ทิชันอื่น)
        }
        self.disk.read_sectors(self.start + lba, sector)
    }

    fn write(&self, lba: u32, sector: &[u8]) -> Result<(), DiskError> {
        if lba as u64 + (sector.len() / SECTOR_SIZE) as u64 > self.sectors as u64 {
            return Err(DiskError::OutOfRange);
        }
        self.disk.write_sectors(self.start + lba, sector)
    }

    fn is_blank(&self) -> bool {
        let mut sector = [0u8; SECTOR_SIZE];
        for lba in 0..34.min(self.sectors) {
            if self.read(lba, &mut sector).is_err() || sector.iter().any(|&b| b != 0) {
                // ดิสก์ของเราเวอร์ชันเก่า (ขึ้นต้นด้วย MAGIC) ยังถือเป็นของเรา เขียนทับได้
                return lba == 0 && sector.starts_with(MAGIC);
            }
        }
        true
    }

    // คืน (ฝั่งที่ใช้, รุ่น, [(ความยาว, checksum) ของสองฝั่ง])
    fn read_header(&self) -> Option<(u32, u32, [(usize, u32); 2])> {
        let mut sector = [0u8; SECTOR_SIZE];
        self.read(0, &mut sector).ok()?;
        if &sector[0..8] != MAGIC || u32_at(&sector, 8) != VERSION {
            return None;
        }
        let copies = [
            (u32_at(&sector, 20) as usize, u32_at(&sector, 24)),
            (u32_at(&sector, 28) as usize, u32_at(&sector, 32)),
        ];
        Some((u32_at(&sector, 12), u32_at(&sector, 16), copies))
    }

    fn write_header(&self, active: u32, generation: u32, copies: [(usize, u32); 2]) -> Result<(), DiskError> {
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0..8].copy_from_slice(MAGIC);
        // to_le_bytes = แปลงตัวเลขเป็นไบต์ 4 ตัว (little endian: ไบต์ต่ำก่อน)
        sector[8..12].copy_from_slice(&VERSION.to_le_bytes());
        sector[12..16].copy_from_slice(&active.to_le_bytes());
        sector[16..20].copy_from_slice(&generation.to_le_bytes());
        for (i, (length, sum)) in copies.iter().enumerate() {
            let at = 20 + i * 8;
            sector[at..at + 4].copy_from_slice(&(*length as u32).to_le_bytes());
            sector[at + 4..at + 8].copy_from_slice(&sum.to_le_bytes());
        }
        self.write(0, &sector)
    }

    // อ่านข้อมูลฝั่งหนึ่งแล้วตรวจ checksum ไม่ผ่าน (หรือยังไม่เคยเขียน) คืน None
    fn read_copy(&self, region: u32) -> Option<Vec<u8>> {
        let (length, sum) = self.copies[region as usize];
        if length == 0 || length > self.capacity() {
            return None;
        }
        let data = self.read_region(region, length).ok()?;
        if checksum(&data) == sum { Some(data) } else { None }
    }

    fn read_region(&self, region: u32, length: usize) -> Result<Vec<u8>, DiskError> {
        // อ่านทีเดียวทั้งก้อน (ปัดขึ้นเป็นเต็ม sector) แล้วตัดส่วนเกินท้ายทิ้ง
        let mut data = alloc::vec![0u8; length.div_ceil(SECTOR_SIZE) * SECTOR_SIZE];
        self.read(self.region_start(region), &mut data)?;
        data.truncate(length);
        Ok(data)
    }

    fn write_region(&self, region: u32, data: &[u8]) -> Result<(), DiskError> {
        let whole = data.len() / SECTOR_SIZE * SECTOR_SIZE;
        let start = self.region_start(region);
        if whole > 0 {
            self.write(start, &data[..whole])?; // ส่วนที่เต็ม sector เขียนทีเดียว
        }
        if whole < data.len() {
            // เศษท้ายเติม 0 ให้เต็ม sector
            let mut sector = [0u8; SECTOR_SIZE];
            sector[..data.len() - whole].copy_from_slice(&data[whole..]);
            self.write(start + (whole / SECTOR_SIZE) as u32, &sector)?;
        }
        Ok(())
    }
}
