// ahci.rs — ไดรเวอร์ดิสก์ SATA แบบ AHCI (ดิสก์ในเครื่องจริงสมัยนี้คุยด้วยวิธีนี้)
//
// แนวคิด OS:
// - ATA แบบเก่า (ata.rs) CPU ต้องขนข้อมูลเองทีละ 2 ไบต์ผ่าน I/O port ส่วน AHCI ใช้ DMA:
//   OS เขียน "ใบสั่งงาน" ลง RAM (คำสั่ง + ที่อยู่ buffer) แล้วเคาะบอกตัวควบคุม มันไปอ่าน/เขียน RAM เองจนเสร็จ
// - ตัวควบคุม AHCI (HBA) เป็นอุปกรณ์ PCI ประเภท 01/06/01 รีจิสเตอร์อยู่ในหน่วยความจำ (MMIO) ที่ BAR5 เรียกว่า ABAR
//   มีได้ 32 ช่อง (port) แต่ละช่องต่อดิสก์ได้ 1 ลูก
// - แต่ละช่องต้องมีโครงสร้างใน RAM สามอย่าง:
//   1) Command List = ช่องใบสั่งงาน 32 ช่อง (ช่องละ 32 ไบต์) บอกว่าใบไหนชี้ไปที่ Command Table ไหน
//   2) Received FIS = ที่ให้ดิสก์เขียนคำตอบกลับ (FIS = Frame Information Structure = "แพ็กเก็ต" ของ SATA)
//   3) Command Table = ตัวคำสั่ง ATA จริง (FIS แบบ Host→Device) + รายการ buffer (PRDT)
// - สั่งงาน: เขียนใบที่ช่อง 0 แล้วตั้งบิต 0 ของรีจิสเตอร์ CI (Command Issue) ดิสก์ทำเสร็จจะล้างบิตนั้นเอง
//   เราวนรอ (polling) แทน interrupt เพื่อให้เรียบง่าย
// - ดิสก์ใหญ่กว่า 128 GB ต้องใช้คำสั่งแบบ 48 บิต (READ DMA EXT 0x25, WRITE DMA EXT 0x35)

use crate::ata::{DiskError, SECTOR_SIZE};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

// รีจิสเตอร์ของตัวควบคุมทั้งตัว (นับจาก ABAR)
const CAP: usize = 0x00; // ความสามารถ
const GHC: usize = 0x04; // Global Host Control: บิต 31 = เปิดโหมด AHCI
const PI: usize = 0x0C; // Ports Implemented: บิตละช่อง
const CAP2: usize = 0x24;
const BOHC: usize = 0x28; // BIOS/OS handoff: ขอสิทธิ์คุมตัวควบคุมจาก BIOS

// รีจิสเตอร์ของแต่ละช่อง: ช่อง n อยู่ที่ 0x100 + n * 0x80
const PX_CLB: usize = 0x00; // ที่อยู่ Command List
const PX_FB: usize = 0x08; // ที่อยู่ Received FIS
const PX_IS: usize = 0x10; // Interrupt Status (บิต 30 = TFES ดิสก์แจ้งผิดพลาด)
const PX_IE: usize = 0x14;
const PX_CMD: usize = 0x18; // บิต 0 ST (เริ่มรับคำสั่ง), 4 FRE (รับ FIS), 14 FR, 15 CR (กำลังทำงาน)
const PX_TFD: usize = 0x20; // Task File: สถานะแบบ ATA (บิต 7 BSY, 3 DRQ, 0 ERR)
const PX_SIG: usize = 0x24; // ลายเซ็นอุปกรณ์: 0x00000101 = ดิสก์ SATA, 0xEB140101 = CD (ATAPI)
const PX_SSTS: usize = 0x28; // บิต 0-3 DET = 3 แปลว่ามีอุปกรณ์และคุยกันได้แล้ว
const PX_SERR: usize = 0x30;
const PX_CI: usize = 0x38; // Command Issue

const CMD_ST: u32 = 1 << 0;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;

const ATA_IDENTIFY: u8 = 0xEC;
const ATA_READ_DMA_EXT: u8 = 0x25;
const ATA_WRITE_DMA_EXT: u8 = 0x35;
const ATA_FLUSH_EXT: u8 = 0xEA;

// อ่าน/เขียนได้ครั้งละไม่เกิน 64 KiB (128 sector) ผ่าน buffer ของเราเอง
const CHUNK: usize = 64 * 1024;
const TIMEOUT: u32 = 20_000_000;

// หน่วยความจำที่ตัวควบคุมอ่าน/เขียนเอง: ต้องวางตรงตำแหน่งที่หารลงตัวตามสเปก (align)
// #[repr(C, align(1024))] = จัดเรียงแบบภาษา C และให้ทั้งก้อนเริ่มที่ที่อยู่หาร 1024 ลงตัว
#[repr(C, align(1024))]
struct PortMemory {
    command_list: [u8; 1024], // 32 ใบ x 32 ไบต์ (ต้อง align 1024)
    received_fis: [u8; 256],  // (ต้อง align 256: 1024 + 0 ลงตัว)
    _pad: [u8; 768],
    command_table: [u8; 256], // หัว 0x80 + PRDT 8 รายการ x 16 ไบต์ (ต้อง align 128)
}

// buffer DMA แยก (64 KiB, align 4096 กันข้ามขอบหน้า)
#[repr(C, align(4096))]
struct DmaBuffer([u8; CHUNK]);

pub struct AhciDisk {
    base: usize, // ที่อยู่รีจิสเตอร์ของช่องนี้ (ABAR + 0x100 + n*0x80)
    port: u32,
    sectors: u64,
    memory: Box<PortMemory>,
    buffer: crate::spin::SpinLock<Box<DmaBuffer>>,
}

fn reg(base: usize, offset: usize) -> u32 {
    // read_volatile = อ่านจริงทุกครั้ง ห้ามคอมไพเลอร์จำค่าไว้ (ค่าเปลี่ยนเองได้ เพราะเป็นรีจิสเตอร์ฮาร์ดแวร์)
    unsafe { read_volatile((base + offset) as *const u32) }
}

fn set_reg(base: usize, offset: usize, value: u32) {
    unsafe { write_volatile((base + offset) as *mut u32, value) }
}

// วนรอจนเงื่อนไขเป็นจริง (หมดเวลา = false)
fn wait(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..TIMEOUT {
        if done() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

// จองก้อนหน่วยความจำศูนย์ล้วนบน heap ตรง ๆ (Box::new(ก้อน 64 KiB) จะสร้างบน stack ก่อน ซึ่ง stack ตอนบูตมีแค่ 64 KiB)
// <T> = ใช้ได้กับทุกชนิด, Layout::new::<T>() = ขนาด + align ของชนิดนั้น
pub fn zeroed_box<T>() -> Box<T> {
    let layout = core::alloc::Layout::new::<T>();
    unsafe {
        let ptr = alloc::alloc::alloc_zeroed(layout) as *mut T;
        if ptr.is_null() {
            alloc::alloc::handle_alloc_error(layout);
        }
        Box::from_raw(ptr) // ให้ Box เป็นเจ้าของ (คืนหน่วยความจำเองตอนทิ้ง)
    }
}

// หาตัวควบคุม AHCI ทุกตัว แล้วคืนดิสก์ SATA ทุกลูกที่เจอ
pub fn detect() -> Vec<AhciDisk> {
    let mut disks = Vec::new();
    for device in crate::pci::find_class(0x01, 0x06, 0x01) {
        device.enable_io_and_dma();
        let Some(abar) = device.mmio_base(5) else { continue };
        let abar = abar as usize;
        take_from_bios(abar);
        set_reg(abar, GHC, reg(abar, GHC) | 1 << 31); // เปิดโหมด AHCI
        let ports = reg(abar, PI);
        for n in 0..32 {
            if ports & (1 << n) == 0 {
                continue;
            }
            let base = abar + 0x100 + n * 0x80;
            let det = reg(base, PX_SSTS) & 0xF;
            if det != 3 || reg(base, PX_SIG) != 0x0000_0101 {
                continue; // ไม่มีอะไรต่อ หรือเป็น CD/อย่างอื่น
            }
            if let Some(disk) = AhciDisk::open(base, n as u32) {
                disks.push(disk);
            }
        }
    }
    disks
}

// บางเครื่อง BIOS ยังถือตัวควบคุมอยู่: ขอคืน (ตั้งบิต OOS แล้วรอ BIOS ปล่อยบิต BOS)
fn take_from_bios(abar: usize) {
    if reg(abar, CAP2) & 1 == 0 {
        return; // ไม่รองรับการขอคืน = ไม่ต้องขอ
    }
    set_reg(abar, BOHC, reg(abar, BOHC) | 1 << 1);
    wait(|| reg(abar, BOHC) & 1 == 0);
    let _ = reg(abar, CAP);
}

impl AhciDisk {
    fn open(base: usize, port: u32) -> Option<AhciDisk> {
        // หยุดช่องก่อนเปลี่ยนที่อยู่โครงสร้าง (ห้ามเปลี่ยนตอนกำลังวิ่ง)
        set_reg(base, PX_CMD, reg(base, PX_CMD) & !CMD_ST);
        if !wait(|| reg(base, PX_CMD) & CMD_CR == 0) {
            return None;
        }
        set_reg(base, PX_CMD, reg(base, PX_CMD) & !CMD_FRE);
        if !wait(|| reg(base, PX_CMD) & CMD_FR == 0) {
            return None;
        }
        // Box::new(...) วางก้อนนี้บน heap ตาม align ที่ประกาศไว้ ที่อยู่ใน RAM = ที่อยู่จริง (identity map)
        let memory: Box<PortMemory> = zeroed_box();
        let buffer: Box<DmaBuffer> = zeroed_box();
        let clb = memory.command_list.as_ptr() as u64;
        let fb = memory.received_fis.as_ptr() as u64;
        set_reg(base, PX_CLB, clb as u32);
        set_reg(base, PX_CLB + 4, (clb >> 32) as u32);
        set_reg(base, PX_FB, fb as u32);
        set_reg(base, PX_FB + 4, (fb >> 32) as u32);
        set_reg(base, PX_SERR, 0xFFFF_FFFF); // ล้างข้อผิดพลาดเก่า (เขียน 1 = ล้าง)
        set_reg(base, PX_IS, 0xFFFF_FFFF);
        set_reg(base, PX_IE, 0); // ไม่ใช้ interrupt
        // เริ่มรับ FIS แล้วเริ่มรับคำสั่ง (ต้องรอดิสก์ไม่ BSY ก่อนตั้ง ST)
        set_reg(base, PX_CMD, reg(base, PX_CMD) | CMD_FRE);
        wait(|| reg(base, PX_TFD) & 0x88 == 0);
        set_reg(base, PX_CMD, reg(base, PX_CMD) | CMD_ST);

        let mut disk = AhciDisk { base, port, sectors: 0, memory, buffer: crate::spin::SpinLock::new(buffer) };
        // IDENTIFY: ดิสก์ตอบข้อมูล 512 ไบต์ คำที่ 100-103 = จำนวน sector แบบ 48 บิต
        let mut info = [0u8; SECTOR_SIZE];
        disk.command(ATA_IDENTIFY, 0, 0, Some((&mut info, false))).ok()?;
        let word = |i: usize| u16::from_le_bytes([info[i * 2], info[i * 2 + 1]]) as u64;
        let mut sectors = word(100) | word(101) << 16 | word(102) << 32 | word(103) << 48;
        if sectors == 0 {
            sectors = word(60) | word(61) << 16; // ดิสก์ไม่รองรับ 48 บิต
        }
        if sectors == 0 {
            return None;
        }
        disk.sectors = sectors;
        Some(disk)
    }

    pub fn sectors(&self) -> u32 {
        self.sectors.min(u32::MAX as u64) as u32
    }

    pub fn port(&self) -> u32 {
        self.port
    }

    pub fn read(&self, lba: u64, out: &mut [u8]) -> Result<(), DiskError> {
        let mut buffer = self.buffer.lock();
        for (i, chunk) in out.chunks_mut(CHUNK).enumerate() {
            let at = lba + (i * CHUNK / SECTOR_SIZE) as u64;
            let count = (chunk.len() / SECTOR_SIZE) as u16;
            self.command(ATA_READ_DMA_EXT, at, count, Some((&mut buffer.0[..chunk.len()], false)))?;
            chunk.copy_from_slice(&buffer.0[..chunk.len()]);
        }
        Ok(())
    }

    pub fn write(&self, lba: u64, data: &[u8]) -> Result<(), DiskError> {
        let mut buffer = self.buffer.lock();
        for (i, chunk) in data.chunks(CHUNK).enumerate() {
            let at = lba + (i * CHUNK / SECTOR_SIZE) as u64;
            let count = (chunk.len() / SECTOR_SIZE) as u16;
            buffer.0[..chunk.len()].copy_from_slice(chunk);
            self.command(ATA_WRITE_DMA_EXT, at, count, Some((&mut buffer.0[..chunk.len()], true)))?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), DiskError> {
        self.command(ATA_FLUSH_EXT, 0, 0, None)
    }

    // ส่งคำสั่ง ATA หนึ่งคำสั่งผ่านช่องใบสั่งงานที่ 0 แล้วรอจนเสร็จ
    // data = (buffer, true ถ้าเป็นการเขียนลงดิสก์)
    fn command(&self, ata: u8, lba: u64, count: u16, data: Option<(&mut [u8], bool)>) -> Result<(), DiskError> {
        let base = self.base;
        if !wait(|| reg(base, PX_TFD) & 0x88 == 0) {
            return Err(DiskError::Timeout);
        }
        // memory เป็น Box ที่เรายืมแบบอ่านอย่างเดียว (&self) แต่ต้องเขียนใบสั่งงาน: เขียนผ่าน pointer ตรง ๆ
        // ปลอดภัยเพราะ storage ใช้ดิสก์ทีละคำสั่ง (อยู่ใต้ SpinLock ของ STORAGE)
        let table = self.memory.command_table.as_ptr() as *mut u8;
        let header = self.memory.command_list.as_ptr() as *mut u8;
        unsafe {
            core::ptr::write_bytes(table, 0, 256);
            // --- FIS แบบ Host → Device (20 ไบต์) ---
            let fis = table;
            *fis.add(0) = 0x27; // ชนิด FIS: Register H2D
            *fis.add(1) = 1 << 7; // บิต 7 = นี่คือคำสั่ง (ไม่ใช่ control)
            *fis.add(2) = ata;
            *fis.add(4) = lba as u8;
            *fis.add(5) = (lba >> 8) as u8;
            *fis.add(6) = (lba >> 16) as u8;
            *fis.add(7) = 1 << 6; // device: โหมด LBA
            *fis.add(8) = (lba >> 24) as u8;
            *fis.add(9) = (lba >> 32) as u8;
            *fis.add(10) = (lba >> 40) as u8;
            *fis.add(12) = count as u8;
            *fis.add(13) = (count >> 8) as u8;
            // --- PRDT: บอกที่อยู่ buffer (รายการเดียวพอ เพราะ buffer ต่อกันใน RAM) ---
            let mut prdt_count = 0u32;
            let mut write = false;
            if let Some((buffer, is_write)) = &data {
                let address = buffer.as_ptr() as u64;
                let prd = table.add(0x80);
                write_volatile(prd as *mut u32, address as u32);
                write_volatile(prd.add(4) as *mut u32, (address >> 32) as u32);
                write_volatile(prd.add(12) as *mut u32, (buffer.len() as u32 - 1) & 0x3F_FFFF); // จำนวนไบต์ - 1
                prdt_count = 1;
                write = *is_write;
            }
            // --- ใบสั่งงานช่อง 0 ---
            // dword 0: บิต 0-4 = ความยาว FIS เป็น dword (5), บิต 6 = เขียน, บิต 16-31 = จำนวนรายการ PRDT
            let flags = 5 | if write { 1 << 6 } else { 0 } | prdt_count << 16;
            write_volatile(header as *mut u32, flags);
            write_volatile(header.add(4) as *mut u32, 0); // ดิสก์จะบอกว่าขนไปกี่ไบต์
            let table_address = table as u64;
            write_volatile(header.add(8) as *mut u32, table_address as u32);
            write_volatile(header.add(12) as *mut u32, (table_address >> 32) as u32);
        }
        // ให้แน่ใจว่าเขียนทุกอย่างลง RAM ก่อนเคาะบอกฮาร์ดแวร์
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        set_reg(base, PX_IS, 0xFFFF_FFFF);
        set_reg(base, PX_CI, 1);
        let mut failed = false;
        let finished = wait(|| {
            if reg(base, PX_IS) & (1 << 30) != 0 {
                failed = true; // TFES: ดิสก์แจ้งผิดพลาด
                return true;
            }
            reg(base, PX_CI) & 1 == 0
        });
        if !finished {
            return Err(DiskError::Timeout);
        }
        if failed || reg(base, PX_TFD) & 1 != 0 {
            return Err(DiskError::DeviceError);
        }
        Ok(())
    }
}
