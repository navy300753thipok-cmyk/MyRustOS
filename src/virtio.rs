// virtio.rs — ภาษากลางของอุปกรณ์จำลอง (การ์ดจอ เมาส์ ฯลฯ ของ QEMU และเครื่องเสมือนอื่น)
//
// แนวคิด OS:
// - การ์ดจริงถูกออกแบบมาให้ชิปทำงานง่าย เครื่องเสมือนที่ปลอมเป็นการ์ดจริงจึงต้องดักทุกครั้งที่ OS แตะรีจิสเตอร์ ซึ่งช้า
//   virtio คืออุปกรณ์ที่ "รู้ตัวว่าเป็นของจำลอง": คุยกันผ่านวงแหวนใน RAM ที่ทั้งสองฝั่งอ่านเขียนได้ตรง ๆ
//   แล้วกดกริ่ง (เขียนรีจิสเตอร์ช่องเดียว) ครั้งเดียวต่องานหนึ่งชุด
// - วงแหวนหนึ่งชุด (virtqueue) มีสามส่วน:
//     ตารางช่อง (descriptor)  = "ข้อมูลอยู่ที่ไหน ยาวเท่าไร ให้อุปกรณ์อ่านหรือเขียน" ต่อกันเป็นโซ่ได้
//     avail (เราเติม)         = เลขหัวโซ่ที่ขอให้ทำ
//     used  (อุปกรณ์เติม)     = เลขหัวโซ่ที่ทำเสร็จแล้ว
// - รีจิสเตอร์ของอุปกรณ์อยู่ตรงไหน: PCI มีรายการ "ความสามารถ" (capability) ต่อกันเป็นลูกโซ่ ในนั้นบอก BAR และระยะ
//
// สเปก: OASIS "Virtual I/O Device (VIRTIO) Version 1.2" (เปิดให้อ่านฟรี) เราใช้เฉพาะแบบใหม่ (VERSION_1)
// เราวนถามคำตอบเอง ไม่ใช้ interrupt แบบเดียวกับไดรเวอร์อื่นใน OS นี้

use crate::ahci::zeroed_box;
use crate::pci::Device;
use alloc::boxed::Box;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

pub const VENDOR: u16 = 0x1AF4;
const VERSION_1: u64 = 1 << 32;

// ช่องในโครงสร้าง "common configuration"
const FEATURE_SELECT: usize = 0;
const FEATURES: usize = 4;
const OUR_SELECT: usize = 8;
const OUR_FEATURES: usize = 12;
const STATUS: usize = 20;
const QUEUE_SELECT: usize = 22;
const QUEUE_SIZE: usize = 24;
const QUEUE_ENABLE: usize = 28;
const QUEUE_NOTIFY: usize = 30;
const QUEUE_TABLE: usize = 32;
const QUEUE_AVAIL: usize = 40;
const QUEUE_USED: usize = 48;

// ขั้นตอนการทำความรู้จัก (เขียนลง STATUS ทีละบิต)
const SEEN: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;

pub struct Virtio {
    common: usize,
    notify: usize,
    notify_step: usize,
    config: usize, // ข้อมูลเฉพาะชนิดของอุปกรณ์ (0 = ไม่มี)
    pub features: u64,
}

impl Virtio {
    // เปิดอุปกรณ์และตกลงความสามารถ: wanted = ที่เราใช้เป็น ได้จริงเท่าที่อุปกรณ์มีด้วย (ดูใน features)
    pub fn open(device: &Device, wanted: u64) -> Option<Virtio> {
        if device.read32(0x04) >> 16 & 1 << 4 == 0 {
            return None; // ไม่มีรายการความสามารถ
        }
        let (mut common, mut notify, mut notify_step, mut config) = (0, 0, 0, 0);
        let mut at = device.read32(0x34) as u8 & 0xFC;
        // จำกัดจำนวนรอบ: รายการที่ชี้วนกลับมาที่เดิมต้องไม่ทำให้ค้าง
        for _ in 0..48 {
            if at < 0x40 {
                break;
            }
            let head = device.read32(at);
            if head & 0xFF == 0x09 {
                let bar = device.read32(at + 4) as u8;
                let offset = device.read32(at + 8) as usize;
                if bar < 6 && offset < 1 << 20 { // mmio_base ทำให้ใช้ได้ 1 MiB แรกของ BAR
                    if let Some(base) = device.mmio_base(bar) {
                        let place = base as usize + offset;
                        // ชนิดเดียวกันมีได้หลายที่ ให้ใช้อันแรก
                        match head >> 24 {
                            1 if common == 0 => common = place,
                            2 if notify == 0 => {
                                notify = place;
                                notify_step = device.read32(at + 16) as usize;
                            }
                            4 if config == 0 => config = place,
                            _ => {}
                        }
                    }
                }
            }
            at = (head >> 8) as u8 & 0xFC;
        }
        if common == 0 || notify == 0 {
            return None;
        }
        device.enable_io_and_dma();
        // บิต 10 = ห้ามส่ง interrupt ทางสายเดิม (เราวนถามเอง)
        device.write32(0x04, device.read32(0x04) & 0xFFFF | 1 << 10);

        let mut v = Virtio { common, notify, notify_step, config, features: 0 };
        if !v.reset() {
            return None;
        }
        v.set_status(SEEN);
        v.set_status(SEEN | DRIVER);
        let mut offered = 0u64;
        for half in 0..2 {
            v.write32(FEATURE_SELECT, half);
            offered |= (v.read32(FEATURES) as u64) << (32 * half);
        }
        v.features = offered & (wanted | VERSION_1);
        for half in 0..2 {
            v.write32(OUR_SELECT, half);
            v.write32(OUR_FEATURES, (v.features >> (32 * half)) as u32);
        }
        v.set_status(SEEN | DRIVER | FEATURES_OK);
        if v.features & VERSION_1 == 0 || v.status() & FEATURES_OK == 0 {
            v.reset();
            return None;
        }
        Some(v)
    }

    // SAFETY ของสี่ตัวล่าง: common มาจากความสามารถของ PCI และ map ไว้แล้ว ระยะทั้งหมดเป็นค่าคงที่ในโครงสร้างนั้น
    fn read32(&self, at: usize) -> u32 {
        unsafe { read_volatile((self.common + at) as *const u32) }
    }

    fn write32(&self, at: usize, value: u32) {
        unsafe { write_volatile((self.common + at) as *mut u32, value) }
    }

    fn read16(&self, at: usize) -> u16 {
        unsafe { read_volatile((self.common + at) as *const u16) }
    }

    fn write16(&self, at: usize, value: u16) {
        unsafe { write_volatile((self.common + at) as *mut u16, value) }
    }

    fn status(&self) -> u8 {
        unsafe { read_volatile((self.common + STATUS) as *const u8) }
    }

    fn set_status(&self, value: u8) {
        unsafe { write_volatile((self.common + STATUS) as *mut u8, value) }
    }

    // ที่อยู่ของช่องสถานะ: ให้ทางฉุกเฉิน (panic, ส่งเครื่องต่อ) รีเซ็ตได้โดยไม่ต้องใช้กุญแจ
    pub fn status_address(&self) -> usize {
        self.common + STATUS
    }

    // รีเซ็ต = อุปกรณ์ลืมทุกอย่างและเลิกแตะ RAM ของเรา (หลังจากนี้จึงคืนหน่วยความจำของคิวได้)
    pub fn reset(&self) -> bool {
        reset_at(self.common + STATUS)
    }

    // อ่าน/เขียนข้อมูลเฉพาะชนิดของอุปกรณ์
    pub fn config32(&self, at: usize) -> u32 {
        if self.config == 0 { 0 } else { unsafe { read_volatile((self.config + at) as *const u32) } }
    }

    pub fn set_config32(&self, at: usize, value: u32) {
        if self.config != 0 {
            unsafe { write_volatile((self.config + at) as *mut u32, value) }
        }
    }

    pub fn config8(&self, at: usize) -> u8 {
        if self.config == 0 { 0 } else { unsafe { read_volatile((self.config + at) as *const u8) } }
    }

    pub fn set_config8(&self, at: usize, value: u8) {
        if self.config != 0 {
            unsafe { write_volatile((self.config + at) as *mut u8, value) }
        }
    }

    pub fn queue(&self, index: u16) -> Option<Queue> {
        self.write16(QUEUE_SELECT, index);
        let size = (self.read16(QUEUE_SIZE) as usize).min(MOST);
        if size == 0 || !size.is_power_of_two() {
            return None;
        }
        self.write16(QUEUE_SIZE, size as u16);
        let ring: Box<Ring> = zeroed_box();
        for (at, address) in [(QUEUE_TABLE, &raw const ring.table as u64), (QUEUE_AVAIL, &raw const ring.avail as u64), (QUEUE_USED, &raw const ring.used as u64)] {
            self.write32(at, address as u32);
            self.write32(at + 4, (address >> 32) as u32);
        }
        let bell = self.notify + self.read16(QUEUE_NOTIFY) as usize * self.notify_step;
        self.write16(QUEUE_ENABLE, 1);
        let mut queue = Queue { index, size, bell, ring, free: [0; MOST], free_count: size, made: 0, seen: 0 };
        for (i, slot) in queue.free.iter_mut().enumerate() {
            *slot = i as u16;
        }
        queue.ring.avail.flags = 1; // ไม่ต้องส่ง interrupt ตอนเสร็จ
        Some(queue)
    }

    // ตั้งคิวครบแล้ว เริ่มทำงานได้
    pub fn start(&self) {
        self.set_status(SEEN | DRIVER | FEATURES_OK | DRIVER_OK);
    }
}

pub fn reset_at(status: usize) -> bool {
    // SAFETY: ที่อยู่มาจาก status_address ของอุปกรณ์ที่เปิดไว้แล้ว
    unsafe {
        write_volatile(status as *mut u8, 0);
        (0..1_000_000).any(|_| read_volatile(status as *const u8) == 0)
    }
}

const MOST: usize = 64; // ช่องต่อคิว (ต้องเป็นสองยกกำลัง)

#[repr(C)]
#[derive(Clone, Copy)]
struct Slot {
    address: u64,
    length: u32,
    flags: u16, // 1 = มีช่องต่อไป, 2 = อุปกรณ์เป็นคนเขียน
    next: u16,
}

#[repr(C)]
struct Avail {
    flags: u16,
    count: u16,
    ring: [u16; MOST],
    event: u16,
}

#[repr(C, align(4))]
struct Used {
    flags: u16,
    count: u16,
    ring: [[u32; 2]; MOST], // (หัวโซ่, เขียนกี่ไบต์)
    event: u16,
}

#[repr(C, align(4096))]
struct Ring {
    table: [Slot; MOST],
    avail: Avail,
    used: Used,
}

// ก้อนข้อมูลหนึ่งชิ้นในโซ่
#[derive(Clone, Copy)]
pub struct Piece {
    pub address: u64,
    pub length: u32,
    pub reply: bool, // true = อุปกรณ์เขียนลงก้อนนี้
}

pub struct Queue {
    index: u16,
    size: usize,
    bell: usize,
    ring: Box<Ring>,
    free: [u16; MOST], // ช่องว่าง (ใช้แบบกองซ้อน)
    free_count: usize,
    made: u16, // ส่งไปแล้วกี่งาน (วนที่ 65536 ตามสเปก)
    seen: u16, // รับคำตอบแล้วกี่งาน
}

impl Queue {
    pub fn size(&self) -> usize {
        self.size
    }

    // คิวที่ทำตามลำดับ: ที่วางวน places ที่ อันไหนว่างให้งานถัดไป (places ต้องเป็นสองยกกำลัง) None = ยังค้างเต็ม
    pub fn next_place(&self, places: usize) -> Option<usize> {
        let waiting = self.made.wrapping_sub(self.seen) as usize;
        (waiting < places && self.free_count > 0).then_some(self.made as usize % places)
    }

    // วางงานหนึ่งชิ้น (ยังไม่กดกริ่ง) คืนเลขหัวโซ่ None = ช่องไม่พอ รอของเก่าเสร็จก่อน
    // คนเรียกต้องรับรองว่าทุกก้อนอยู่ที่เดิมจนกว่า take จะคืนเลขนี้ (หรือรีเซ็ตอุปกรณ์แล้ว)
    pub fn put(&mut self, pieces: &[Piece]) -> Option<u16> {
        if pieces.is_empty() || pieces.len() > self.free_count {
            return None;
        }
        let mut next = 0;
        // ต่อจากท้ายมาหัว: ตอนวางแต่ละช่องจึงรู้แล้วว่าช่องถัดไปเลขอะไร
        for (i, piece) in pieces.iter().enumerate().rev() {
            self.free_count -= 1;
            let slot = self.free[self.free_count];
            let more = i + 1 < pieces.len();
            self.ring.table[slot as usize] =
                Slot { address: piece.address, length: piece.length, flags: more as u16 | (piece.reply as u16) << 1, next };
            next = slot;
        }
        let place = self.made as usize & (self.size - 1);
        self.ring.avail.ring[place] = next;
        // อุปกรณ์ต้องเห็นเนื้องานก่อนเห็นว่ามีงานใหม่
        fence(Ordering::SeqCst);
        self.made = self.made.wrapping_add(1);
        unsafe { write_volatile(&raw mut self.ring.avail.count, self.made) };
        Some(next)
    }

    // กดกริ่งบอกว่ามีงานใหม่ (ครั้งเดียวต่อหลายงานได้)
    pub fn ring(&self) {
        fence(Ordering::SeqCst);
        // SAFETY: bell อยู่ในช่วง notify ของอุปกรณ์ที่ map ไว้แล้ว
        unsafe { write_volatile(self.bell as *mut u16, self.index) };
    }

    // รับงานที่เสร็จหนึ่งชิ้น: (เลขหัวโซ่, อุปกรณ์เขียนกี่ไบต์)
    pub fn take(&mut self) -> Option<(u16, u32)> {
        if unsafe { read_volatile(&raw const self.ring.used.count) } == self.seen {
            return None;
        }
        fence(Ordering::SeqCst);
        let place = self.seen as usize & (self.size - 1);
        let [head, written] = unsafe { read_volatile(&raw const self.ring.used.ring[place]) };
        self.seen = self.seen.wrapping_add(1);
        // คืนทุกช่องในโซ่ (เลขมาจากอุปกรณ์ ไม่เชื่อ: จำกัดทั้งค่าและจำนวน)
        let head = (head as usize % self.size) as u16;
        let mut slot = head;
        while self.free_count < self.size {
            self.free[self.free_count] = slot;
            self.free_count += 1;
            let Slot { flags, next, .. } = self.ring.table[slot as usize];
            if flags & 1 == 0 {
                break;
            }
            slot = next;
        }
        Some((head, written))
    }
}
