// ata.rs — ไดรเวอร์ฮาร์ดดิสก์แบบ ATA (IDE) โหมด PIO
//
// แนวคิด OS:
// - ฮาร์ดดิสก์แบ่งเป็น "sector" ละ 512 ไบต์ เรียกด้วยเลขลำดับ (LBA = Logical Block Address) 0, 1, 2, ...
//   อ่าน/เขียนได้ทีละ sector เท่านั้น (อยากแก้ 1 ไบต์ก็ต้องเขียนทั้ง 512 ไบต์)
// - ATA ช่องแรก (primary) คุยผ่าน I/O port 0x1F0-0x1F7 แบบเดียวกับคีย์บอร์ด:
//   บอกเลข sector + จำนวน แล้วสั่ง "อ่าน" (0x20) หรือ "เขียน" (0x30) จากนั้นรับ/ส่งข้อมูลทีละ 2 ไบต์ผ่าน 0x1F0
// - PIO (Programmed I/O) = CPU ขนข้อมูลเองทีละคำ ช้ากว่า DMA (ให้ดิสก์ขนเข้า RAM เอง) แต่เขียนง่ายที่สุด
// - ใน QEMU: -drive file=disk.img,format=raw,index=0,media=disk = ไฟล์ disk.img กลายเป็นดิสก์ช่องนี้
//   (แผ่น CD ที่บูตอยู่ช่องที่สอง 0x170 จึงไม่ชนกัน)

use crate::port::{inb, inw, outb, outw};

const DATA: u16 = 0x1F0;
const SECTOR_COUNT: u16 = 0x1F2;
const LBA_LOW: u16 = 0x1F3;
const LBA_MID: u16 = 0x1F4;
const LBA_HIGH: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const STATUS: u16 = 0x1F7; // อ่าน = สถานะ
const COMMAND: u16 = 0x1F7; // เขียน = คำสั่ง
const CONTROL: u16 = 0x3F6;

const BUSY: u8 = 1 << 7; // ดิสก์กำลังทำงาน ห้ามยุ่ง
const READY_FOR_DATA: u8 = 1 << 3; // DRQ: พร้อมรับ/ส่งข้อมูล
const ERROR: u8 = 1 << 0;
const FAULT: u8 = 1 << 5;

const CMD_READ: u8 = 0x20;
const CMD_WRITE: u8 = 0x30;
const CMD_FLUSH: u8 = 0xE7; // บอกดิสก์ให้เขียนข้อมูลที่พักไว้ใน cache ลงจานจริง
const CMD_IDENTIFY: u8 = 0xEC;

pub const SECTOR_SIZE: usize = 512;
const TIMEOUT: u32 = 1_000_000;

#[derive(Clone, Copy, Debug)]
pub enum DiskError {
    NoDisk,
    Timeout,
    DeviceError,
    OutOfRange,
}

impl DiskError {
    pub fn message(self) -> &'static str {
        match self {
            DiskError::NoDisk => "no disk",
            DiskError::Timeout => "disk did not answer",
            DiskError::DeviceError => "disk reported an error",
            DiskError::OutOfRange => "sector out of range",
        }
    }
}

pub struct AtaDisk {
    pub sectors: u32, // ขนาดดิสก์เป็นจำนวน sector
}

// หาดิสก์: ส่งคำสั่ง IDENTIFY ถ้ามีดิสก์ มันจะตอบข้อมูล 512 ไบต์ที่บอกขนาด ฯลฯ
pub fn detect() -> Option<AtaDisk> {
    outb(CONTROL, 0x02); // ปิด interrupt ของดิสก์ (เราใช้วิธีวนถามสถานะเอา)
    outb(DRIVE, 0xA0); // เลือกดิสก์ตัวหลัก (master)
    delay();
    outb(SECTOR_COUNT, 0);
    outb(LBA_LOW, 0);
    outb(LBA_MID, 0);
    outb(LBA_HIGH, 0);
    outb(COMMAND, CMD_IDENTIFY);
    if inb(STATUS) == 0 {
        return None; // สถานะ 0 = ไม่มีอุปกรณ์ต่ออยู่
    }
    wait_not_busy().ok()?;
    // ถ้า LBA_MID/HIGH ไม่เป็น 0 แปลว่าเป็นไดรฟ์แบบอื่น (เช่น CD-ROM) ไม่ใช่ฮาร์ดดิสก์
    if inb(LBA_MID) != 0 || inb(LBA_HIGH) != 0 {
        return None;
    }
    wait_data().ok()?;
    let mut info = [0u16; 256];
    for word in info.iter_mut() {
        *word = inw(DATA);
    }
    // คำที่ 60-61 = จำนวน sector ทั้งหมดที่เข้าถึงแบบ LBA 28 บิตได้
    let sectors = info[60] as u32 | (info[61] as u32) << 16;
    if sectors == 0 {
        return None;
    }
    Some(AtaDisk { sectors })
}

impl AtaDisk {
    pub fn read(&self, lba: u32, buffer: &mut [u8; SECTOR_SIZE]) -> Result<(), DiskError> {
        self.start(lba, CMD_READ)?;
        wait_data()?;
        // ข้อมูลมาทีละ 2 ไบต์ (little endian: ไบต์ต่ำมาก่อน)
        for i in 0..SECTOR_SIZE / 2 {
            let word = inw(DATA);
            buffer[i * 2] = word as u8;
            buffer[i * 2 + 1] = (word >> 8) as u8;
        }
        Ok(())
    }

    pub fn write(&self, lba: u32, buffer: &[u8; SECTOR_SIZE]) -> Result<(), DiskError> {
        self.start(lba, CMD_WRITE)?;
        wait_data()?;
        for i in 0..SECTOR_SIZE / 2 {
            outw(DATA, buffer[i * 2] as u16 | (buffer[i * 2 + 1] as u16) << 8);
        }
        wait_not_busy()?;
        Ok(())
    }

    // เขียนข้อมูลที่ดิสก์พักไว้ลงจริง (เรียกหลังเขียนชุดใหญ่เสร็จ)
    pub fn flush(&self) -> Result<(), DiskError> {
        wait_not_busy()?;
        outb(DRIVE, 0xE0);
        outb(COMMAND, CMD_FLUSH);
        wait_not_busy()
    }

    // ตั้งค่าเลข sector (LBA 28 บิต แบ่งใส่ 4 พอร์ต) แล้วส่งคำสั่ง
    fn start(&self, lba: u32, command: u8) -> Result<(), DiskError> {
        if lba >= self.sectors {
            return Err(DiskError::OutOfRange);
        }
        wait_not_busy()?;
        outb(DRIVE, 0xE0 | ((lba >> 24) & 0x0F) as u8); // 0xE0 = master + โหมด LBA, 4 บิตบนสุดของ LBA
        outb(SECTOR_COUNT, 1);
        outb(LBA_LOW, lba as u8);
        outb(LBA_MID, (lba >> 8) as u8);
        outb(LBA_HIGH, (lba >> 16) as u8);
        outb(COMMAND, command);
        Ok(())
    }
}

// อ่านพอร์ตสถานะ 4 ครั้ง = หน่วงเวลา ~400 นาโนวินาที ตามที่สเปกให้รอหลังเลือกดิสก์
fn delay() {
    for _ in 0..4 {
        inb(STATUS);
    }
}

fn wait_not_busy() -> Result<(), DiskError> {
    for _ in 0..TIMEOUT {
        let status = inb(STATUS);
        if status & BUSY == 0 {
            if status & (ERROR | FAULT) != 0 {
                return Err(DiskError::DeviceError);
            }
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(DiskError::Timeout)
}

fn wait_data() -> Result<(), DiskError> {
    for _ in 0..TIMEOUT {
        let status = inb(STATUS);
        if status & (ERROR | FAULT) != 0 {
            return Err(DiskError::DeviceError);
        }
        if status & BUSY == 0 && status & READY_FOR_DATA != 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(DiskError::Timeout)
}
