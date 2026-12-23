// nvme.rs — ไดรเวอร์ SSD แบบ NVMe (แผ่น M.2 ในเครื่องสมัยนี้)
//
// แนวคิด OS:
// - SATA ออกแบบมาตั้งแต่ยุคจานหมุน สั่งได้ทีละไม่กี่งาน NVMe ต่อตรงกับ PCI Express และคุยกันผ่าน "คิว" ใน RAM:
//   Submission Queue (SQ) = วงแหวนของใบสั่งงาน ใบละ 64 ไบต์ OS เป็นคนเติม
//   Completion Queue (CQ) = วงแหวนของคำตอบ ใบละ 16 ไบต์ SSD เป็นคนเติม
// - เติมใบสั่งแล้ว "กดกริ่ง" (doorbell = รีจิสเตอร์หนึ่งช่องต่อคิว) SSD มาหยิบงานเองหลายใบพร้อมกัน เสร็จใบไหนก่อนก็ตอบใบนั้น
// - รู้ได้ไงว่าคำตอบในวงแหวนใหม่หรือเก่า: ทุกใบมีบิต phase ที่ SSD สลับค่าทุกครั้งที่วนครบรอบ
// - คิวที่ 0 (admin) ใช้ตั้งค่าอย่างเดียว: ถามข้อมูล สร้างคิว ส่วนอ่าน/เขียนใช้คิวที่ 1
// - ข้อมูลไปกลับด้วย DMA: ใบสั่งบอกที่อยู่ RAM เป็นหน้า ๆ (PRP) SSD เขียนลง RAM ปลายทางตรง ๆ ไม่ต้องก๊อปผ่านที่พัก
// - SSD หนึ่งตัวแบ่งเป็นหลาย "namespace" ได้ (เหมือนหลายดิสก์ในตัวเดียว) ของทั่วไปมีอันเดียว
//
// สเปก: NVM Express Base Specification (เปิดให้อ่านฟรี) เราวนถามคำตอบเอง ไม่ใช้ interrupt แบบเดียวกับ ahci.rs

use crate::ahci::zeroed_box;
use crate::ata::{DiskError, SECTOR_SIZE};
use crate::pci::Device;
use crate::spin::SpinLock;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

// รีจิสเตอร์ (นับจาก BAR0)
const CAP: usize = 0x00; // ความสามารถ (64 บิต)
const INTMS: usize = 0x0C; // ปิด interrupt
const CC: usize = 0x14; // ตั้งค่า: บิต 0 = เปิด, 14-15 = บอกว่าจะปิดเครื่อง
const CSTS: usize = 0x1C; // สถานะ: บิต 0 = พร้อม, 1 = พังถาวร, 2-3 = ปิดตัวถึงไหนแล้ว
const AQA: usize = 0x24; // ขนาดคิว admin
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;
const DOORBELLS: usize = 0x1000;

// คำสั่ง
const CREATE_SQ: u32 = 0x01;
const CREATE_CQ: u32 = 0x05;
const IDENTIFY: u32 = 0x06;
const SET_FEATURES: u32 = 0x09;
const FLUSH: u32 = 0x00;
const WRITE: u32 = 0x01;
const READ: u32 = 0x02;

const PAGE: usize = 4096;
const ENTRIES: usize = 64; // ใบสั่งงานต่อคิว (64 x 64 ไบต์ = หนึ่งหน้าพอดี)
const AT_ONCE: usize = 32; // สั่งค้างพร้อมกันได้กี่ใบ
const MOST: usize = 1 << 20; // ใบหนึ่งไม่เกิน 1 MB (รายการ PRP หนึ่งหน้าชี้ได้ 512 หน้า = 2 MB)
const BOUNCE: usize = 64 << 10;

#[repr(C, align(4096))]
struct Page([u8; PAGE]);

#[repr(C, align(4096))]
struct Bounce([u8; BOUNCE]);

struct Ring {
    number: usize, // 0 = admin, 1 = อ่าน/เขียน
    sq: Box<Page>,
    cq: Box<Page>,
    tail: usize,
    head: usize,
    phase: u32,
}

struct Inner {
    admin: Ring,
    io: Ring,
    lists: Vec<Box<Page>>, // รายการ PRP ของแต่ละใบที่ค้างอยู่
    bounce: Box<Bounce>,   // ที่พักสำหรับ buffer ที่ DMA ตรง ๆ ไม่ได้
    data: Box<Page>,       // คำตอบของ IDENTIFY
    awake: bool,
}

struct Controller {
    device: Device,
    base: usize,
    stride: usize,    // กริ่งห่างกันกี่ไบต์
    most: usize,      // ใบหนึ่งขนได้ไม่เกินกี่ไบต์
    cached: bool,     // มี cache ในตัว SSD: ต้องสั่ง flush จึงลงจริง
    model: String,
    inner: SpinLock<Inner>,
}

pub struct NvmeDisk {
    controller: Arc<Controller>,
    space: u32, // เลข namespace
    sectors: u64,
}

static CONTROLLERS: SpinLock<Vec<Arc<Controller>>> = SpinLock::new(Vec::new());

fn reg(base: usize, offset: usize) -> u32 {
    unsafe { read_volatile((base + offset) as *const u32) }
}

fn set_reg(base: usize, offset: usize, value: u32) {
    unsafe { write_volatile((base + offset) as *mut u32, value) }
}

// 64 บิตเขียนเป็นสองครึ่ง (ตัวควบคุมบางรุ่นไม่รับทีเดียว)
fn set_reg64(base: usize, offset: usize, value: u64) {
    set_reg(base, offset, value as u32);
    set_reg(base, offset + 4, (value >> 32) as u32);
}

// รอจนได้คำตอบ: ปกติ SSD ตอบในไม่กี่สิบไมโครวินาที จึงวนดูก่อน นานกว่านั้นยกเวลาให้งานอื่น None = เกิน 30 วินาที
fn wait<T>(mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let start = crate::pic::ticks();
    for i in 0u64.. {
        if let Some(found) = look() {
            return Some(found);
        }
        if i > 2000 {
            crate::tasks::relax();
        } else {
            core::hint::spin_loop();
        }
        let passed = crate::pic::ticks() - start;
        // ตอนบูตนาฬิกายังไม่เดิน: นับรอบแทน (ราว 10 วินาที)
        if passed > 30 * crate::pic::TIMER_HZ || passed == 0 && i > 200_000_000 {
            return None;
        }
    }
    None
}

// หาตัวควบคุม NVMe ทุกตัว (PCI ประเภท 01/08/02) แล้วคืนทุก namespace ที่ใช้ได้
pub fn detect() -> Vec<NvmeDisk> {
    let mut disks = Vec::new();
    for device in crate::pci::find_class(0x01, 0x08, 0x02) {
        match Controller::open(device) {
            Some((controller, spaces)) => {
                let controller = Arc::new(controller);
                for (space, sectors) in spaces {
                    disks.push(NvmeDisk { controller: controller.clone(), space, sectors });
                }
                CONTROLLERS.lock().push(controller);
            }
            None => serial_println!("nvme: a controller did not start"),
        }
    }
    disks
}

// ก่อนตัดไฟ: บอก SSD ให้เก็บของในตัวให้เรียบร้อย ถ้าเครื่องไม่ดับจริง คำสั่งถัดไปปลุกมันขึ้นมาใหม่เอง
pub fn sleep() {
    let list = CONTROLLERS.lock().clone();
    for c in list {
        let mut inner = c.inner.lock();
        if core::mem::replace(&mut inner.awake, false) {
            set_reg(c.base, CC, reg(c.base, CC) & !(3 << 14) | 1 << 14);
            wait(|| (reg(c.base, CSTS) >> 2 & 3 == 2).then_some(()));
        }
    }
}

impl Ring {
    fn new(number: usize) -> Ring {
        Ring { number, sq: zeroed_box(), cq: zeroed_box(), tail: 0, head: 0, phase: 1 }
    }

    fn clear(&mut self) {
        self.sq.0.fill(0);
        self.cq.0.fill(0);
        (self.tail, self.head, self.phase) = (0, 0, 1);
    }

    fn submit(&mut self, base: usize, stride: usize, command: &[u32; 16]) {
        let slot = unsafe { (self.sq.0.as_mut_ptr() as *mut u32).add(self.tail * 16) };
        for (i, word) in command.iter().enumerate() {
            unsafe { write_volatile(slot.add(i), *word) };
        }
        self.tail = (self.tail + 1) % ENTRIES;
        fence(Ordering::SeqCst); // ใบสั่งต้องลง RAM ก่อนกดกริ่ง
        set_reg(base, DOORBELLS + 2 * self.number * stride, self.tail as u32);
    }

    // คำตอบใบถัดไป (เลขใบสั่ง, สถานะ 0 = สำเร็จ)
    fn answer(&mut self, base: usize, stride: usize) -> Option<(usize, u32)> {
        let last = unsafe { read_volatile((self.cq.0.as_ptr() as *const u32).add(self.head * 4 + 3)) };
        if last >> 16 & 1 != self.phase {
            return None;
        }
        fence(Ordering::SeqCst); // ข้อมูลที่ SSD เขียนก่อนคำตอบ ต้องอ่านหลังเห็นคำตอบ
        self.head += 1;
        if self.head == ENTRIES {
            self.head = 0;
            self.phase ^= 1;
        }
        set_reg(base, DOORBELLS + (2 * self.number + 1) * stride, self.head as u32);
        Some(((last & 0xFFFF) as usize, last >> 17 & 0x7FF)) // ตัดบิต "ลองใหม่ได้" และ "มีรายละเอียด" ออก
    }
}

impl Controller {
    fn open(device: Device) -> Option<(Controller, Vec<(u32, u64)>)> {
        device.enable_io_and_dma();
        let base = device.mmio_base(0)? as usize;
        let (low, high) = (reg(base, CAP), reg(base, CAP + 4));
        if low == u32::MAX || (low & 0xFFFF) + 1 < ENTRIES as u32 || high >> 5 & 1 == 0 || high >> 16 & 0xF != 0 {
            return None; // ไม่ตอบ คิวสั้นไป ไม่มีชุดคำสั่งมาตรฐาน หรือไม่รองรับหน้า 4 KB
        }
        let inner = Inner { admin: Ring::new(0), io: Ring::new(1), lists: (0..AT_ONCE).map(|_| zeroed_box()).collect(), bounce: zeroed_box(), data: zeroed_box(), awake: false };
        let mut c = Controller { device, base, stride: 4 << (high & 0xF), most: BOUNCE, cached: true, model: String::new(), inner: SpinLock::new(inner) };
        let mut spaces = Vec::new();
        {
            let mut inner = c.inner.lock();
            c.start(&mut inner)?;
            // ข้อมูลตัว SSD
            c.identify(&mut inner, 0, 1)?;
            let info = &inner.data.0;
            let model = String::from(core::str::from_utf8(&info[24..64]).unwrap_or("").trim());
            let most = if info[77] == 0 { MOST } else { (PAGE << info[77].min(8)).min(MOST) };
            let cached = info[525] & 1 != 0;
            let count = u32::from_le_bytes([info[516], info[517], info[518], info[519]]);
            for space in 1..=count.min(16) {
                if c.identify(&mut inner, space, 0).is_none() {
                    continue;
                }
                let info = &inner.data.0;
                let size = info[..8].iter().rev().fold(0u64, |n, &b| n << 8 | b as u64);
                let format = 128 + (info[26] & 0xF) as usize * 4;
                let (extra, shift) = (u16::from_le_bytes([info[format], info[format + 1]]), info[format + 2]);
                if size == 0 {
                    continue; // ไม่มี namespace เลขนี้
                }
                if shift != 9 || extra != 0 {
                    // ชั้นบนทั้งหมด (ตารางพาร์ทิชัน ระบบไฟล์) คิดเป็น sector ละ 512 อ่านผิดขนาด = เข้าใจดิสก์ผิดทั้งลูก
                    serial_println!("nvme: {} uses blocks of {} + {} bytes, only 512 is supported: left alone", model, 1u64 << shift.min(63), extra);
                    continue;
                }
                spaces.push((space, size));
            }
            drop(inner);
            (c.model, c.most, c.cached) = (model, most, cached);
        }
        for (space, sectors) in &spaces {
            serial_println!("nvme: {} namespace {}, {} MB, {} KB at once", c.model, space, sectors >> 11, c.most >> 10);
        }
        Some((c, spaces))
    }

    // รีเซ็ตแล้วตั้งคิวใหม่ทั้งหมด (ตอนบูต หลัง sleep และเมื่อมันไม่ตอบ)
    fn start(&self, inner: &mut Inner) -> Option<()> {
        inner.awake = false;
        self.stop()?;
        inner.admin.clear();
        inner.io.clear();
        let base = self.base;
        set_reg(base, INTMS, u32::MAX);
        set_reg(base, AQA, (ENTRIES as u32 - 1) << 16 | (ENTRIES as u32 - 1));
        set_reg64(base, ASQ, inner.admin.sq.0.as_ptr() as u64);
        set_reg64(base, ACQ, inner.admin.cq.0.as_ptr() as u64);
        fence(Ordering::SeqCst);
        // หน้า 4 KB, ใบสั่ง 2^6 = 64 ไบต์, คำตอบ 2^4 = 16 ไบต์
        set_reg(base, CC, 4 << 20 | 6 << 16 | 1);
        let status = wait(|| Some(reg(base, CSTS)).filter(|s| s & 0b11 != 0))?;
        if status & 0b10 != 0 {
            return None;
        }
        self.admin(inner, [SET_FEATURES, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x07, 0, 0, 0, 0, 0])?; // ขอคิวอ่าน/เขียนหนึ่งคู่
        let size = (ENTRIES as u32 - 1) << 16 | 1;
        let (cq, sq) = (inner.io.cq.0.as_ptr() as u64, inner.io.sq.0.as_ptr() as u64);
        self.admin(inner, [CREATE_CQ, 0, 0, 0, 0, 0, cq as u32, (cq >> 32) as u32, 0, 0, size, 1, 0, 0, 0, 0])?;
        self.admin(inner, [CREATE_SQ, 0, 0, 0, 0, 0, sq as u32, (sq >> 32) as u32, 0, 0, size, 1 << 16 | 1, 0, 0, 0, 0])?;
        inner.awake = true;
        Some(())
    }

    // ปิดตัวควบคุม: หลังจากนี้มันต้องไม่แตะ RAM อีก (buffer ที่ค้างอยู่จะถูกคืนให้คนอื่นใช้)
    fn stop(&self) -> Option<()> {
        set_reg(self.base, CC, 0);
        let stopped = wait(|| (reg(self.base, CSTS) & 1 == 0).then_some(()));
        if stopped.is_none() {
            // ไม่ยอมหยุด: ตัดสิทธิ์ DMA ที่บัสเลย
            let command = self.device.read32(0x04) & 0xFFFF;
            self.device.write32(0x04, command & !0b100);
        }
        stopped
    }

    fn admin(&self, inner: &mut Inner, command: [u32; 16]) -> Option<()> {
        inner.admin.submit(self.base, self.stride, &command);
        let (_, status) = wait(|| inner.admin.answer(self.base, self.stride))?;
        (status == 0).then_some(())
    }

    // ผลอยู่ใน inner.data  what: 0 = namespace, 1 = ตัว SSD
    fn identify(&self, inner: &mut Inner, space: u32, what: u32) -> Option<()> {
        inner.data.0.fill(0);
        let at = inner.data.0.as_ptr() as u64;
        self.admin(inner, [IDENTIFY, space, 0, 0, 0, 0, at as u32, (at >> 32) as u32, 0, 0, what, 0, 0, 0, 0, 0])
    }

    // ทำงานหนึ่งอย่าง ไม่ตอบเลย = รีเซ็ตแล้วลองอีกครั้งเดียว (อ่าน/เขียนที่เดิมซ้ำได้ผลเหมือนเดิม)
    fn run(&self, work: impl Fn(&Controller, &mut Inner) -> Result<(), DiskError>) -> Result<(), DiskError> {
        let mut inner = self.inner.lock();
        for again in [false, true] {
            if !inner.awake && self.start(&mut inner).is_none() {
                return Err(DiskError::Timeout);
            }
            match work(self, &mut inner) {
                Err(DiskError::Timeout) => {
                    serial_println!("nvme: {} does not answer, resetting it", self.model);
                    inner.awake = false;
                    let _ = self.stop(); // ก่อนคืน buffer ให้ผู้เรียกเสมอ
                    if again {
                        return Err(DiskError::Timeout);
                    }
                }
                done => return done,
            }
        }
        Err(DiskError::Timeout)
    }

    // ขน length ไบต์ที่ address (ที่อยู่จริงใน RAM ติดกัน หาร 4 ลงตัว) แบ่งเป็นหลายใบ สั่งพร้อมกัน
    fn transfer(&self, inner: &mut Inner, space: u32, write: bool, lba: u64, address: u64, length: usize) -> Result<(), DiskError> {
        let mut free: u32 = u32::MAX; // บิตละใบ (AT_ONCE = 32)
        let (mut sent, mut failed) = (0, false);
        loop {
            while sent < length && free != 0 && !failed {
                let id = free.trailing_zeros() as usize;
                let n = (length - sent).min(self.most);
                let (first, second) = pages(address + sent as u64, n, &mut inner.lists[id]);
                let at = lba + (sent / SECTOR_SIZE) as u64;
                let command = [
                    if write { WRITE } else { READ } | (id as u32) << 16,
                    space, 0, 0, 0, 0,
                    first as u32, (first >> 32) as u32, second as u32, (second >> 32) as u32,
                    at as u32, (at >> 32) as u32,
                    (n / SECTOR_SIZE) as u32 - 1,
                    0, 0, 0,
                ];
                inner.io.submit(self.base, self.stride, &command);
                free &= !(1 << id);
                sent += n;
            }
            if free == u32::MAX {
                break; // ไม่มีใบค้างแล้ว
            }
            let (id, status) = wait(|| inner.io.answer(self.base, self.stride)).ok_or(DiskError::Timeout)?;
            if status != 0 {
                serial_println!("nvme: {} at sector {} failed, status {:#x}", if write { "write" } else { "read" }, lba, status);
                failed = true; // เก็บใบที่ค้างให้หมดก่อนค่อยกลับ: มันยังแตะ buffer อยู่
            }
            free |= 1 << (id % AT_ONCE);
        }
        if failed { Err(DiskError::DeviceError) } else { Ok(()) }
    }
}

// ที่อยู่ข้อมูลแบบ PRP: หน้าแรก (เริ่มกลางหน้าได้) แล้วหน้าที่สอง หรือที่อยู่ของรายการถ้ามีมากกว่าสองหน้า
fn pages(address: u64, length: usize, list: &mut Page) -> (u64, u64) {
    let first = PAGE - address as usize % PAGE;
    if length <= first {
        return (address, 0);
    }
    let next = address + first as u64;
    let count = (length - first).div_ceil(PAGE);
    if count == 1 {
        return (address, next);
    }
    for (i, entry) in list.0.chunks_exact_mut(8).take(count).enumerate() {
        entry.copy_from_slice(&(next + (i * PAGE) as u64).to_le_bytes());
    }
    (address, list.0.as_ptr() as u64)
}

// SSD อ่าน/เขียน RAM ตรงนี้เองได้ไหม: หน่วยความจำของเคอร์เนลที่อยู่ = ที่อยู่จริง ของโปรแกรมไม่ใช่ (และอาจถูกย้ายลง swap)
fn direct(address: u64) -> bool {
    address % 4 == 0 && address < crate::vm::USER_BASE
}

impl NvmeDisk {
    pub fn sectors(&self) -> u32 {
        self.sectors.min(u32::MAX as u64) as u32
    }

    pub fn name(&self) -> String {
        if self.controller.model.is_empty() { String::from("NVMe disk") } else { alloc::format!("NVMe disk ({})", self.controller.model) }
    }

    pub fn read(&self, lba: u64, out: &mut [u8]) -> Result<(), DiskError> {
        let c = &self.controller;
        let (address, length) = (out.as_mut_ptr() as u64, out.len());
        if direct(address) {
            return c.run(|c, inner| c.transfer(inner, self.space, false, lba, address, length));
        }
        for (i, part) in out.chunks_mut(BOUNCE).enumerate() {
            let mut copy = alloc::vec![0u8; part.len().next_multiple_of(4)];
            let at = lba + (i * BOUNCE / SECTOR_SIZE) as u64;
            let copy_at = copy.as_mut_ptr() as u64;
            c.run(|c, inner| {
                let place = inner.bounce.0.as_ptr() as u64;
                c.transfer(inner, self.space, false, at, place, part.len())?;
                // SAFETY: copy ยาวพอ และยังอยู่จนจบ run
                unsafe { core::ptr::copy_nonoverlapping(place as *const u8, copy_at as *mut u8, part.len()) };
                Ok(())
            })?;
            part.copy_from_slice(&copy[..part.len()]);
        }
        Ok(())
    }

    pub fn write(&self, lba: u64, data: &[u8]) -> Result<(), DiskError> {
        let c = &self.controller;
        let (address, length) = (data.as_ptr() as u64, data.len());
        if direct(address) {
            return c.run(|c, inner| c.transfer(inner, self.space, true, lba, address, length));
        }
        for (i, part) in data.chunks(BOUNCE).enumerate() {
            // ก๊อปก่อนหยิบกุญแจ: แตะหน่วยความจำของโปรแกรมอาจเกิด page fault
            let copy = part.to_vec();
            let at = lba + (i * BOUNCE / SECTOR_SIZE) as u64;
            c.run(|c, inner| {
                inner.bounce.0[..copy.len()].copy_from_slice(&copy);
                let place = inner.bounce.0.as_ptr() as u64;
                c.transfer(inner, self.space, true, at, place, copy.len())
            })?;
        }
        Ok(())
    }

    // ให้ของที่ค้างใน cache ของ SSD ลงชิปจริง
    pub fn flush(&self) -> Result<(), DiskError> {
        if !self.controller.cached {
            return Ok(());
        }
        self.controller.run(|c, inner| {
            let mut command = [0u32; 16];
            (command[0], command[1]) = (FLUSH, self.space);
            inner.io.submit(c.base, c.stride, &command);
            let (_, status) = wait(|| inner.io.answer(c.base, c.stride)).ok_or(DiskError::Timeout)?;
            if status == 0 { Ok(()) } else { Err(DiskError::DeviceError) }
        })
    }
}
